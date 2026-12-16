//! Stable worktree/repository identity (`WorktreeId` + `PathRevision`), sync status models,
//! and centralized `git-common-dir` / linked-worktree resolution.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::platform::{normalize_path_for_git, strip_verbatim_prefix};

/// Stable database identifier for a registered repository or linked worktree.
///
/// Remains invariant even when a repository folder is moved or repaired on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WorktreeId(pub i64);

impl fmt::Display for WorktreeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "wt#{}", self.0)
    }
}

/// Monotonic path revision counter associated with a [`WorktreeId`].
///
/// Incremented whenever a worktree's on-disk path is updated/repaired so background jobs still
/// targeting the old path can be reliably distinguished and discarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PathRevision(pub u64);

impl PathRevision {
    pub const INITIAL: Self = Self(1);

    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// Immutable target descriptor passed into background runtime tasks.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorktreeTarget {
    pub id: WorktreeId,
    pub path: PathBuf,
    pub path_revision: PathRevision,
    pub common_dir: Option<PathBuf>,
}

impl WorktreeTarget {
    pub fn new(
        id: WorktreeId,
        path: impl Into<PathBuf>,
        path_revision: PathRevision,
        common_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            id,
            path: normalize_path_for_git(&path.into()),
            path_revision,
            common_dir: common_dir.map(|d| normalize_path_for_git(&d)),
        }
    }

    /// Returns the lock key used to serialize mutating Git operations across linked worktrees
    /// sharing the same repository (`common_dir`), falling back to `path` if unresolved.
    pub fn repo_lock_key(&self) -> PathBuf {
        self.common_dir.clone().unwrap_or_else(|| self.path.clone())
    }
}

/// Ahead/behind commit counts relative to upstream.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SyncCounts {
    pub ahead: u32,
    pub behind: u32,
}

/// Upstream tracking branch state.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpstreamStatus {
    /// Upstream tracking branch is configured and present.
    Configured {
        remote: String,
        branch: String,
        full_ref: String,
    },
    /// Upstream was configured, but the remote tracking ref is gone (e.g., pruned after merge).
    Gone { full_ref: String },
    /// Current branch has no upstream configured.
    #[default]
    None,
}

/// High-level synchronization badge state shown in sidebar rows and top chrome bar.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncStatus {
    UpToDate,
    Ahead(u32),
    Behind(u32),
    Diverged {
        ahead: u32,
        behind: u32,
    },
    #[default]
    NoUpstream,
    DetachedHead,
    Missing,
    Error(String),
}

impl SyncStatus {
    /// Derives [`SyncStatus`] from upstream presence and ahead/behind counts.
    pub fn from_counts(has_upstream: bool, counts: SyncCounts) -> Self {
        if !has_upstream {
            return Self::NoUpstream;
        }
        match (counts.ahead, counts.behind) {
            (0, 0) => Self::UpToDate,
            (a, 0) => Self::Ahead(a),
            (0, b) => Self::Behind(b),
            (ahead, behind) => Self::Diverged { ahead, behind },
        }
    }
}

/// Complete lightweight status snapshot for a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSnapshot {
    pub branch: Option<String>,
    pub head_oid: Option<String>,
    pub upstream: UpstreamStatus,
    pub counts: SyncCounts,
    pub status: SyncStatus,
    pub dirty_count: Option<u32>,
    pub captured_at_unix: i64,
}

/// Resolved Git directory layout for a repository or linked worktree.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedGitDirs {
    /// Working tree root directory.
    pub worktree_root: PathBuf,
    /// Worktree-specific Git metadata directory (`.git` or `<common>/worktrees/<name>`).
    pub git_dir: PathBuf,
    /// Shared repository common directory (`.git` of the main worktree).
    pub common_dir: PathBuf,
    /// `true` when this path is a linked worktree (`git worktree add`).
    pub is_linked_worktree: bool,
}

impl ResolvedGitDirs {
    /// Builds a [`GitCommand`] anchored to this repository's worktree root and `git_dir`.
    pub(crate) fn git_command(&self) -> GitCommand {
        GitCommand::in_repo(&self.worktree_root).anchored_git_dir(&self.git_dir)
    }
}

/// Resolves `worktree_root`, `git_dir`, and shared `common_dir` directly from the filesystem
/// without spawning a `git` subprocess.
///
/// Supports both standard repositories (`.git/` directory) and linked worktrees (`.git` pointer
/// file with `gitdir: ...` and `<git_dir>/commondir`).
pub fn resolve_git_dirs_fast(start_path: &Path) -> CoreResult<ResolvedGitDirs> {
    let clean_start = strip_verbatim_prefix(start_path);
    if crate::wsl::for_repo(&clean_start).is_some() {
        return resolve_git_dirs_via_git(&clean_start);
    }
    if !clean_start.exists() {
        return Err(CoreError::PathNotFound { path: clean_start });
    }

    let canonical_start = std::fs::canonicalize(&clean_start)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or(clean_start);

    let search_dir = if canonical_start.is_dir() {
        canonical_start
    } else {
        canonical_start
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| CoreError::NotAGitRepository {
                path: start_path.to_path_buf(),
            })?
    };

    let mut cursor = search_dir.as_path();
    loop {
        let dot_git = cursor.join(".git");
        if dot_git.is_dir() {
            let root = strip_verbatim_prefix(cursor);
            let git_dir = canonicalize_clean(&dot_git);
            return Ok(ResolvedGitDirs {
                worktree_root: root,
                git_dir: git_dir.clone(),
                common_dir: git_dir,
                is_linked_worktree: false,
            });
        }
        if dot_git.is_file() {
            let root = strip_verbatim_prefix(cursor);
            let git_dir = parse_gitdir_file(&dot_git, &root)?;
            let common_dir = resolve_commondir_from_git_dir(&git_dir)?;
            let is_linked_worktree = common_dir != git_dir;
            return Ok(ResolvedGitDirs {
                worktree_root: root,
                git_dir,
                common_dir,
                is_linked_worktree,
            });
        }

        match cursor.parent() {
            Some(parent) if parent != cursor => cursor = parent,
            _ => {
                return Err(CoreError::NotAGitRepository {
                    path: start_path.to_path_buf(),
                });
            }
        }
    }
}

/// Authoritative Git directory resolution using `git rev-parse`, useful as a fallback for
/// non-standard layouts or verification during repo import.
pub fn resolve_git_dirs_via_git(path: &Path) -> CoreResult<ResolvedGitDirs> {
    let clean = strip_verbatim_prefix(path);
    let wsl = crate::wsl::for_repo(&clean);
    if wsl.is_none() && !clean.exists() {
        return Err(CoreError::PathNotFound { path: clean });
    }

    let out = GitCommand::in_repo(&clean)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ])
        .run_stdout_string()
        .map_err(|err| match err {
            CoreError::GitCommandFailed { ref stderr, .. }
                if stderr.to_ascii_lowercase().contains("not a git repository") =>
            {
                CoreError::NotAGitRepository {
                    path: clean.clone(),
                }
            }
            other => other,
        })?;

    let lines: Vec<&str> = out.lines().collect();
    if lines.len() < 3 {
        return Err(CoreError::NotAGitRepository { path: clean });
    }

    let convert = |path| {
        wsl.as_ref().map_or_else(
            || canonicalize_clean(Path::new(path)),
            |wsl| wsl.repository_path(path),
        )
    };
    let worktree_root = convert(lines[0]);
    let git_dir = convert(lines[1]);
    let common_dir = convert(lines[2]);
    let is_linked_worktree = git_dir != common_dir;

    Ok(ResolvedGitDirs {
        worktree_root,
        git_dir,
        common_dir,
        is_linked_worktree,
    })
}

/// Resolves Git directories using the zero-subprocess fast path first, falling back to `git`
/// if needed.
pub fn resolve_git_dirs(path: &Path) -> CoreResult<ResolvedGitDirs> {
    if crate::wsl::for_repo(path).is_some() {
        return resolve_git_dirs_via_git(path);
    }
    resolve_git_dirs_fast(path).or_else(|_| resolve_git_dirs_via_git(path))
}

/// Counts registered linked-worktree metadata without spawning Git or following WSL paths.
pub fn count_linked_worktrees_fast(dirs: &ResolvedGitDirs) -> Option<usize> {
    if crate::wsl::for_repo(&dirs.worktree_root).is_some() {
        return None;
    }
    match std::fs::read_dir(dirs.common_dir.join("worktrees")) {
        Ok(entries) => Some(
            entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .count(),
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(0),
        Err(_) => None,
    }
}

/// Reads a direct loose ref; packed refs, symbolic tracking refs and reftable fall back to Git.
pub(crate) fn read_loose_oid(dirs: &ResolvedGitDirs, name: &str) -> Option<String> {
    use std::io::Read;
    if crate::wsl::is_wsl_repository_path(&dirs.worktree_root)
        || dirs.common_dir.join("reftable").is_dir()
    {
        return None;
    }
    let path = if name == "HEAD" {
        dirs.git_dir.join(name)
    } else {
        if !name.starts_with("refs/")
            || name.contains(['\\', ':', '\0'])
            || name.split('/').any(|part| matches!(part, "" | "." | ".."))
        {
            return None;
        }
        dirs.common_dir.join(name)
    };
    let mut output = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(160)
        .read_to_string(&mut output)
        .ok()?;
    let value = output.trim();
    if name == "HEAD"
        && let Some(reference) = value.strip_prefix("ref: ").map(str::trim)
        && reference.starts_with("refs/")
    {
        return read_loose_oid(dirs, reference);
    }
    (matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| value.to_owned())
}

fn parse_gitdir_file(dot_git_file: &Path, worktree_root: &Path) -> CoreResult<PathBuf> {
    let content = std::fs::read_to_string(dot_git_file)
        .map_err(|e| CoreError::io("reading .git pointer file", e))?;
    let first_line = content.lines().next().unwrap_or("").trim();
    let target = first_line
        .strip_prefix("gitdir:")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CoreError::NotAGitRepository {
            path: worktree_root.to_path_buf(),
        })?;

    let target_path = Path::new(target);
    let resolved = if target_path.is_absolute() {
        target_path.to_path_buf()
    } else {
        worktree_root.join(target_path)
    };
    Ok(canonicalize_clean(&resolved))
}

fn resolve_commondir_from_git_dir(git_dir: &Path) -> CoreResult<PathBuf> {
    let commondir_file = git_dir.join("commondir");
    if !commondir_file.is_file() {
        return Ok(git_dir.to_path_buf());
    }

    let raw = std::fs::read_to_string(&commondir_file)
        .map_err(|e| CoreError::io("reading .git commondir file", e))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(git_dir.to_path_buf());
    }

    let candidate = Path::new(trimmed);
    let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        git_dir.join(candidate)
    };
    Ok(canonicalize_clean(&resolved))
}

fn canonicalize_clean(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).map_or_else(
        |_| strip_verbatim_prefix(path),
        |p| strip_verbatim_prefix(&p),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_temp_repo(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gitrust_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create repo dir");

        GitCommand::in_repo(&dir)
            .args(["init", "-b", "main"])
            .run_checked()
            .expect("git init");
        GitCommand::in_repo(&dir)
            .args(["config", "user.email", "test@gitrust.dev"])
            .run_checked()
            .expect("config email");
        GitCommand::in_repo(&dir)
            .args(["config", "user.name", "GitRust Test"])
            .run_checked()
            .expect("config name");
        std::fs::write(dir.join("README.md"), "# test\n").expect("write readme");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("git add");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "initial commit"])
            .run_checked()
            .expect("git commit");
        dir
    }

    #[test]
    fn resolves_main_and_linked_worktree_common_dir() {
        let main_repo = create_temp_repo("wt_main");
        let linked_wt =
            std::env::temp_dir().join(format!("gitrust_wt_linked_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&linked_wt);

        GitCommand::in_repo(&main_repo)
            .args(["worktree", "add", "-b", "feature/test"])
            .arg(&linked_wt)
            .run_checked()
            .expect("git worktree add");

        let main_dirs = resolve_git_dirs_fast(&main_repo).expect("resolve main");
        let linked_dirs = resolve_git_dirs_fast(&linked_wt).expect("resolve linked");
        let linked_via_git = resolve_git_dirs_via_git(&linked_wt).expect("resolve linked via git");

        assert!(!main_dirs.is_linked_worktree);
        assert!(linked_dirs.is_linked_worktree);
        assert_eq!(main_dirs.common_dir, linked_dirs.common_dir);
        assert_eq!(linked_dirs, linked_via_git);

        let _ = std::fs::remove_dir_all(&linked_wt);
        let _ = std::fs::remove_dir_all(&main_repo);
    }

    #[test]
    fn read_loose_oid_guards_against_self_referential_head() {
        let repo = create_temp_repo("loose_oid_cycle");
        let dirs = resolve_git_dirs_fast(&repo).expect("resolve dirs");

        // Normal `ref: refs/heads/main` resolves to a 40-char hex OID.
        let valid_oid = read_loose_oid(&dirs, "HEAD");
        assert!(
            valid_oid
                .as_deref()
                .is_some_and(|oid| matches!(oid.len(), 40 | 64)),
            "expected valid HEAD oid, got {valid_oid:?}"
        );

        // Corrupt self-referential `HEAD` must return `None` instead of overflowing the stack.
        std::fs::write(dirs.git_dir.join("HEAD"), "ref: HEAD\n").expect("write corrupt HEAD");
        assert_eq!(read_loose_oid(&dirs, "HEAD"), None);

        let _ = std::fs::remove_dir_all(&repo);
    }
}
