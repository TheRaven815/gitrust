//! Lightweight filesystem fingerprint (`RepoStateStamp`) for `.git` metadata.
//!
//! Allows the runtime to skip spawning `git` subprocesses completely when `HEAD`, `packed-refs`,
//! `config`, `config.worktree`, active branch ref, and tracking upstream ref have not changed.
//! Automatically detects `reftable` repositories and signals callers to fall back to native Git.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::error::CoreResult;
use crate::worktree::ResolvedGitDirs;

/// Maximum bytes hashed linearly for a single metadata file; larger files (e.g., huge
/// `packed-refs`) hash head + tail windows so probing always stays sub-millisecond.
const MAX_LINEAR_HASH_BYTES: u64 = 128 * 1024;
const WINDOW_BYTES: usize = 32 * 1024;

/// Compact fingerprint of a single Git metadata file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileFingerprint {
    pub exists: bool,
    pub len: u64,
    pub mtime_nanos: u128,
    pub content_hash: u64,
}

impl FileFingerprint {
    const MISSING: Self = Self {
        exists: false,
        len: 0,
        mtime_nanos: 0,
        content_hash: 0,
    };

    fn from_path(path: &Path) -> Self {
        let Ok(meta) = std::fs::metadata(path) else {
            return Self::MISSING;
        };
        if !meta.is_file() && !meta.is_dir() {
            return Self::MISSING;
        }
        let len = meta.len();
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());

        let content_hash = if meta.is_file() {
            hash_file_bounded(path, len).unwrap_or(0)
        } else {
            0
        };
        Self {
            exists: true,
            len,
            mtime_nanos,
            content_hash,
        }
    }
}

/// Outcome of probing a repository's `.git` metadata state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StampProbe {
    /// Standard files-backend repository with a valid comparable fingerprint.
    Ready(Box<RepoStateStamp>),
    /// Repository uses Git's `reftable` backend; caller must fall back to running `git`.
    UnsupportedReftable,
    UnsupportedWsl,
    ComplexConfig,
}

/// Fingerprint of the core Git metadata files that govern branch, HEAD, and upstream sync state.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoStateStamp {
    pub head: FileFingerprint,
    pub packed_refs: FileFingerprint,
    pub config: FileFingerprint,
    pub config_worktree: FileFingerprint,
    pub worktrees_dir: FileFingerprint,
    pub active_branch_ref: Option<(String, FileFingerprint)>,
    pub tracking_ref: Option<(String, FileFingerprint)>,
}

impl RepoStateStamp {
    /// Captures a lightweight filesystem stamp without spawning any `git` process.
    pub fn probe(dirs: &ResolvedGitDirs) -> CoreResult<StampProbe> {
        if crate::wsl::for_repo(&dirs.worktree_root).is_some() {
            return Ok(StampProbe::UnsupportedWsl);
        }
        let config_path = dirs.common_dir.join("config");
        let config_worktree_path = dirs.git_dir.join("config.worktree");

        // Fast detection of Git's `reftable` backend: either `<common_dir>/reftable` exists or
        // `extensions.refStorage = reftable` is declared in `config`.
        if dirs.common_dir.join("reftable").is_dir() {
            return Ok(StampProbe::UnsupportedReftable);
        }

        let config_text = std::fs::read_to_string(&config_path).unwrap_or_default();
        let config_worktree_text = std::fs::read_to_string(&config_worktree_path).ok();
        if config_declares_reftable(&config_text) {
            return Ok(StampProbe::UnsupportedReftable);
        }
        if std::iter::once(config_text.as_str())
            .chain(config_worktree_text.as_deref())
            .any(|text| {
                text.lines().any(|line| {
                    let line = strip_config_comment(line).trim().to_ascii_lowercase();
                    line.starts_with("[include")
                        || (line.starts_with("fetch")
                            && line.split_once('=').is_some_and(|(_, value)| {
                                let value = value.trim();
                                !value.starts_with("+refs/heads/*:refs/remotes/")
                                    || !value.ends_with("/*")
                            }))
                })
            })
        {
            return Ok(StampProbe::ComplexConfig);
        }

        let head_path = dirs.git_dir.join("HEAD");
        let packed_refs_path = dirs.common_dir.join("packed-refs");

        let head = FileFingerprint::from_path(&head_path);
        let packed_refs = FileFingerprint::from_path(&packed_refs_path);
        let config = FileFingerprint::from_path(&config_path);
        let config_worktree = FileFingerprint::from_path(&config_worktree_path);

        let head_text = std::fs::read_to_string(&head_path).unwrap_or_default();
        let active_ref_name = parse_symbolic_head(&head_text).filter(|name| safe_ref_path(name));

        let active_branch_ref = active_ref_name.as_ref().map(|ref_name| {
            let ref_path = resolve_loose_ref_path(dirs, ref_name);
            (ref_name.clone(), FileFingerprint::from_path(&ref_path))
        });

        let tracking_ref = active_ref_name
            .as_deref()
            .and_then(|r| r.strip_prefix("refs/heads/"))
            .and_then(|branch_name| {
                resolve_tracking_ref_from_configs(
                    branch_name,
                    &config_text,
                    config_worktree_text.as_deref(),
                )
            })
            .filter(|name| safe_ref_path(name))
            .map(|tracking_ref_name| {
                let ref_path = resolve_loose_ref_path(dirs, &tracking_ref_name);
                (tracking_ref_name, FileFingerprint::from_path(&ref_path))
            });

        Ok(StampProbe::Ready(Box::new(Self {
            head,
            packed_refs,
            config,
            config_worktree,
            worktrees_dir: FileFingerprint::from_path(&dirs.common_dir.join("worktrees")),
            active_branch_ref,
            tracking_ref,
        })))
    }

    /// Returns `true` when `other` represents an identical ref/config state.
    pub fn is_unchanged_since(&self, previous: &Self) -> bool {
        self == previous
    }
}

fn safe_ref_path(name: &str) -> bool {
    name.starts_with("refs/")
        && !name.contains(['\\', ':', '\0'])
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn resolve_loose_ref_path(dirs: &ResolvedGitDirs, ref_name: &str) -> std::path::PathBuf {
    // Worktree-private pseudo-refs live in git_dir; normal refs/heads/* & refs/remotes/* live in common_dir.
    if ref_name.starts_with("refs/") {
        dirs.common_dir.join(ref_name)
    } else {
        dirs.git_dir.join(ref_name)
    }
}

fn parse_symbolic_head(head_content: &str) -> Option<String> {
    let first = head_content.lines().next()?.trim();
    first
        .strip_prefix("ref:")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn config_declares_reftable(config_text: &str) -> bool {
    let mut in_extensions = false;
    for raw_line in config_text.lines() {
        let line = strip_config_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = &line[1..line.len() - 1].trim().to_ascii_lowercase();
            in_extensions = header == "extensions";
            continue;
        }
        if in_extensions
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("refstorage")
            && value.trim().eq_ignore_ascii_case("reftable")
        {
            return true;
        }
    }
    false
}

/// Parses `[branch "<name>"]` `remote` and `merge` keys from Git config text(s) to determine the
/// expected `refs/remotes/<remote>/<branch>` tracking ref path.
fn resolve_tracking_ref_from_configs(
    branch_name: &str,
    main_config: &str,
    worktree_config: Option<&str>,
) -> Option<String> {
    let mut remote: Option<String> = None;
    let mut merge: Option<String> = None;

    for text in std::iter::once(main_config).chain(worktree_config) {
        parse_branch_tracking_section(text, branch_name, &mut remote, &mut merge);
    }

    let remote_name = remote?;
    let merge_ref = merge?;
    if remote_name == "." {
        // Local branch tracking another local branch
        return Some(merge_ref);
    }
    let short_branch = merge_ref.strip_prefix("refs/heads/").unwrap_or(&merge_ref);
    Some(format!("refs/remotes/{remote_name}/{short_branch}"))
}

fn parse_branch_tracking_section(
    config_text: &str,
    target_branch: &str,
    remote: &mut Option<String>,
    merge: &mut Option<String>,
) {
    let expected_header = format!("[branch \"{target_branch}\"]");
    let mut in_target = false;

    for raw_line in config_text.lines() {
        let line = strip_config_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_target = line == expected_header;
            continue;
        }
        if in_target && let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"');
            if key.eq_ignore_ascii_case("remote") && !val.is_empty() {
                *remote = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("merge") && !val.is_empty() {
                *merge = Some(val.to_string());
            }
        }
    }
}

fn strip_config_comment(line: &str) -> &str {
    // Respect quoted values so `#` or `;` inside branch names are preserved.
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            '#' | ';' if !in_quotes => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn hash_file_bounded(path: &Path, len: u64) -> std::io::Result<u64> {
    let mut file = File::open(path)?;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325; // FNV-1a 64-bit offset basis
    fnv1a_update(&mut hash, &len.to_le_bytes());

    if len <= MAX_LINEAR_HASH_BYTES {
        let mut buf = [0u8; 8192];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            fnv1a_update(&mut hash, &buf[..n]);
        }
    } else {
        let mut buf = vec![0u8; WINDOW_BYTES];
        let n_head = file.read(&mut buf)?;
        fnv1a_update(&mut hash, &buf[..n_head]);

        file.seek(SeekFrom::End(-(WINDOW_BYTES as i64)))?;
        let n_tail = file.read(&mut buf)?;
        fnv1a_update(&mut hash, &buf[..n_tail]);
    }
    Ok(hash)
}

fn fnv1a_update(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_cli::GitCommand;
    use crate::worktree::resolve_git_dirs_fast;

    #[test]
    fn stamp_detects_new_commit_and_stays_equal_when_idle() {
        let dir = std::env::temp_dir().join(format!("gitrust_stamp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create repo dir");

        GitCommand::in_repo(&dir)
            .args(["init", "-b", "main"])
            .run_checked()
            .expect("init");
        GitCommand::in_repo(&dir)
            .args(["config", "user.email", "test@gitrust.dev"])
            .run_checked()
            .expect("email");
        GitCommand::in_repo(&dir)
            .args(["config", "user.name", "GitRust Test"])
            .run_checked()
            .expect("name");
        std::fs::write(dir.join("a.txt"), "v1\n").expect("write a.txt");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "first"])
            .run_checked()
            .expect("commit 1");

        let dirs = resolve_git_dirs_fast(&dir).expect("resolve dirs");
        let StampProbe::Ready(stamp1) = RepoStateStamp::probe(&dirs).expect("probe 1") else {
            panic!("expected files backend stamp");
        };
        let StampProbe::Ready(stamp2) = RepoStateStamp::probe(&dirs).expect("probe 2") else {
            panic!("expected files backend stamp");
        };
        assert!(stamp1.is_unchanged_since(&stamp2));

        // Create a second commit — active branch ref content hash must change.
        std::fs::write(dir.join("a.txt"), "v2\n").expect("write a.txt v2");
        GitCommand::in_repo(&dir)
            .args(["commit", "-am", "second"])
            .run_checked()
            .expect("commit 2");

        let StampProbe::Ready(stamp3) = RepoStateStamp::probe(&dirs).expect("probe 3") else {
            panic!("expected files backend stamp");
        };
        assert!(!stamp3.is_unchanged_since(&stamp1));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_reftable_backend_and_falls_back() {
        let dir = std::env::temp_dir().join(format!("gitrust_reftable_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git").join("reftable")).expect("create fake reftable");
        std::fs::write(
            dir.join(".git").join("config"),
            "[extensions]\n\trefStorage = reftable\n",
        )
        .expect("write config");

        let dirs = resolve_git_dirs_fast(&dir).expect("resolve dirs");
        let probe = RepoStateStamp::probe(&dirs).expect("probe");
        assert_eq!(probe, StampProbe::UnsupportedReftable);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
