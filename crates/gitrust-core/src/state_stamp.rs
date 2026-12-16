//! Lightweight filesystem fingerprint (`RepoStateStamp`) for `.git` metadata.
//!
//! Allows the runtime to skip spawning `git` subprocesses completely when `HEAD`, `index`,
//! `packed-refs`, `refs/stash`, `config`, `config.worktree`, in-progress operation markers,
//! active branch ref, and tracking upstream ref have not changed.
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

    /// Opens `path` once, reads its contents into memory, and computes the identical bounded
    /// fingerprint hash without opening or reading the file a second time.
    fn read_with_text(path: &Path) -> (Self, Option<String>) {
        let Ok(mut file) = File::open(path) else {
            return (Self::MISSING, None);
        };
        let Ok(meta) = file.metadata() else {
            return (Self::MISSING, None);
        };
        if !meta.is_file() {
            if meta.is_dir() {
                let mtime_nanos = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                return (
                    Self {
                        exists: true,
                        len: meta.len(),
                        mtime_nanos,
                        content_hash: 0,
                    },
                    None,
                );
            }
            return (Self::MISSING, None);
        }
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0).min(64 * 1024));
        if file.read_to_end(&mut bytes).is_err() {
            return (
                Self {
                    exists: true,
                    len: meta.len(),
                    mtime_nanos,
                    content_hash: 0,
                },
                None,
            );
        }
        let len = bytes.len() as u64;
        let content_hash = hash_bytes_bounded(&bytes);
        let text = String::from_utf8(bytes).ok();
        (
            Self {
                exists: true,
                len,
                mtime_nanos,
                content_hash,
            },
            text,
        )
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

/// Fingerprint of the core Git metadata files that govern branch, HEAD, index, stash,
/// in-progress operations, and upstream sync state.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoStateStamp {
    pub head: FileFingerprint,
    pub index: FileFingerprint,
    pub packed_refs: FileFingerprint,
    pub stash_ref: FileFingerprint,
    pub stash_log: FileFingerprint,
    pub config: FileFingerprint,
    pub config_worktree: FileFingerprint,
    pub worktrees_dir: FileFingerprint,
    pub merge_head: FileFingerprint,
    pub cherry_pick_head: FileFingerprint,
    pub revert_head: FileFingerprint,
    pub squash_msg: FileFingerprint,
    pub rebase_merge: FileFingerprint,
    pub rebase_merge_msgnum: FileFingerprint,
    pub rebase_apply: FileFingerprint,
    pub rebase_apply_next: FileFingerprint,
    pub sequencer_todo: FileFingerprint,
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

        let (config, config_text_opt) = FileFingerprint::read_with_text(&config_path);
        let config_text = config_text_opt.unwrap_or_default();
        let (config_worktree, config_worktree_text) =
            FileFingerprint::read_with_text(&config_worktree_path);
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
        let index_path = dirs.git_dir.join("index");
        let packed_refs_path = dirs.common_dir.join("packed-refs");
        let stash_ref_path = dirs.common_dir.join("refs").join("stash");
        let stash_log_path = dirs.common_dir.join("logs").join("refs").join("stash");
        let rebase_merge_dir = dirs.git_dir.join("rebase-merge");
        let rebase_apply_dir = dirs.git_dir.join("rebase-apply");

        let (head, head_text_opt) = FileFingerprint::read_with_text(&head_path);
        let index = FileFingerprint::from_path(&index_path);
        let packed_refs = FileFingerprint::from_path(&packed_refs_path);
        let stash_ref = FileFingerprint::from_path(&stash_ref_path);
        let stash_log = FileFingerprint::from_path(&stash_log_path);
        let merge_head = FileFingerprint::from_path(&dirs.git_dir.join("MERGE_HEAD"));
        let cherry_pick_head = FileFingerprint::from_path(&dirs.git_dir.join("CHERRY_PICK_HEAD"));
        let revert_head = FileFingerprint::from_path(&dirs.git_dir.join("REVERT_HEAD"));
        let squash_msg = FileFingerprint::from_path(&dirs.git_dir.join("SQUASH_MSG"));
        let rebase_merge = FileFingerprint::from_path(&rebase_merge_dir);
        let rebase_merge_msgnum = if rebase_merge.exists {
            FileFingerprint::from_path(&rebase_merge_dir.join("msgnum"))
        } else {
            FileFingerprint::MISSING
        };
        let rebase_apply = FileFingerprint::from_path(&rebase_apply_dir);
        let rebase_apply_next = if rebase_apply.exists {
            FileFingerprint::from_path(&rebase_apply_dir.join("next"))
        } else {
            FileFingerprint::MISSING
        };
        let sequencer_todo =
            FileFingerprint::from_path(&dirs.git_dir.join("sequencer").join("todo"));

        let head_text = head_text_opt.unwrap_or_default();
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
            index,
            packed_refs,
            stash_ref,
            stash_log,
            config,
            config_worktree,
            worktrees_dir: FileFingerprint::from_path(&dirs.common_dir.join("worktrees")),
            merge_head,
            cherry_pick_head,
            revert_head,
            squash_msg,
            rebase_merge,
            rebase_merge_msgnum,
            rebase_apply,
            rebase_apply_next,
            sequencer_todo,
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

fn hash_bytes_bounded(bytes: &[u8]) -> u64 {
    let len = bytes.len() as u64;
    let mut hash =
        crate::git_cli::fnv1a_update(crate::git_cli::FNV1A_OFFSET_BASIS, &len.to_le_bytes());
    if len <= MAX_LINEAR_HASH_BYTES {
        hash = crate::git_cli::fnv1a_update(hash, bytes);
    } else {
        hash = crate::git_cli::fnv1a_update(hash, &bytes[..WINDOW_BYTES]);
        hash = crate::git_cli::fnv1a_update(hash, &bytes[bytes.len() - WINDOW_BYTES..]);
    }
    hash
}

fn hash_file_bounded(path: &Path, len: u64) -> std::io::Result<u64> {
    let mut file = File::open(path)?;
    let mut hash =
        crate::git_cli::fnv1a_update(crate::git_cli::FNV1A_OFFSET_BASIS, &len.to_le_bytes());

    if len <= MAX_LINEAR_HASH_BYTES {
        let mut buf = [0u8; 8192];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash = crate::git_cli::fnv1a_update(hash, &buf[..n]);
        }
    } else {
        let mut buf = vec![0u8; WINDOW_BYTES];
        let n_head = file.read(&mut buf)?;
        hash = crate::git_cli::fnv1a_update(hash, &buf[..n_head]);

        file.seek(SeekFrom::End(-(WINDOW_BYTES as i64)))?;
        let n_tail = file.read(&mut buf)?;
        hash = crate::git_cli::fnv1a_update(hash, &buf[..n_tail]);
    }
    Ok(hash)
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

    #[test]
    #[allow(clippy::too_many_lines)]
    fn stamp_detects_index_stash_and_in_progress_op_markers() {
        let dir = std::env::temp_dir().join(format!("gitrust_stamp_ops_{}", std::process::id()));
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
        let probe = || match RepoStateStamp::probe(&dirs).expect("probe") {
            StampProbe::Ready(s) => *s,
            other => panic!("expected Ready stamp, got {other:?}"),
        };

        let s_initial = probe();

        // 1. `git add` modifies `.git/index` without touching HEAD/refs.
        std::fs::write(dir.join("a.txt"), "v2-staged\n").expect("modify a.txt");
        GitCommand::in_repo(&dir)
            .args(["add", "a.txt"])
            .run_checked()
            .expect("git add");
        let s_staged = probe();
        assert!(
            !s_staged.is_unchanged_since(&s_initial),
            "stamp must change on git add (.git/index)"
        );

        // 2. `git reset` restores `.git/index`.
        GitCommand::in_repo(&dir)
            .args(["reset", "HEAD", "a.txt"])
            .run_checked()
            .expect("git reset");
        let s_reset = probe();
        assert!(
            !s_reset.is_unchanged_since(&s_staged),
            "stamp must change on git reset (.git/index)"
        );

        // 3. `git stash push` updates `refs/stash` + `logs/refs/stash`.
        GitCommand::in_repo(&dir)
            .args(["stash", "push", "-m", "s1"])
            .run_checked()
            .expect("stash 1");
        let s_stash1 = probe();
        assert!(
            !s_stash1.is_unchanged_since(&s_reset),
            "stamp must change on git stash push"
        );
        assert!(s_stash1.stash_ref.exists);

        // Second stash then dropping older stash@{1} keeps `refs/stash` OID equal but changes `logs/refs/stash`.
        std::fs::write(dir.join("a.txt"), "v3-stash\n").expect("modify for stash 2");
        GitCommand::in_repo(&dir)
            .args(["stash", "push", "-m", "s2"])
            .run_checked()
            .expect("stash 2");
        let s_stash2 = probe();
        assert!(!s_stash2.is_unchanged_since(&s_stash1));

        GitCommand::in_repo(&dir)
            .args(["stash", "drop", "stash@{1}"])
            .run_checked()
            .expect("drop older stash");
        let s_stash_dropped = probe();
        assert!(
            !s_stash_dropped.is_unchanged_since(&s_stash2),
            "stamp must change when non-top stash is dropped"
        );

        // 4. In-progress operation markers (`MERGE_HEAD`, `CHERRY_PICK_HEAD`, `REVERT_HEAD`,
        //    `SQUASH_MSG`, `rebase-merge/msgnum`, `rebase-apply/next`, `sequencer/todo`).
        let mut prev = s_stash_dropped;
        for marker in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "SQUASH_MSG",
        ] {
            let p = dirs.git_dir.join(marker);
            std::fs::write(&p, "0123456789abcdef0123456789abcdef01234567\n").expect("write marker");
            let next = probe();
            assert!(
                !next.is_unchanged_since(&prev),
                "stamp must change when {marker} appears"
            );
            std::fs::remove_file(&p).expect("remove marker");
            let cleared = probe();
            assert!(
                !cleared.is_unchanged_since(&next),
                "stamp must change when {marker} is removed"
            );
            prev = cleared;
        }

        let rm_dir = dirs.git_dir.join("rebase-merge");
        std::fs::create_dir_all(&rm_dir).expect("mkdir rebase-merge");
        std::fs::write(rm_dir.join("msgnum"), "1\n").expect("write msgnum 1");
        let s_rb1 = probe();
        assert!(!s_rb1.is_unchanged_since(&prev));
        std::fs::write(rm_dir.join("msgnum"), "2\n").expect("write msgnum 2");
        let s_rb2 = probe();
        assert!(
            !s_rb2.is_unchanged_since(&s_rb1),
            "stamp must detect rebase-merge step progression"
        );
        std::fs::remove_dir_all(&rm_dir).expect("rm rebase-merge");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
