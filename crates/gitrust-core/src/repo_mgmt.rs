//! Repository administration: Remote management (separate fetch/push URLs), Git LFS detection
//! & operations (`pull`/`fetch`/`prune`), and Git Submodules (`status`/`init`/`update`/`sync`).

use std::collections::BTreeMap;
use std::path::Path;

use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::runtime::repo_write_lock;
use crate::security::redact_url_secrets;
use crate::worktree::resolve_git_dirs;

/// Configured Git remote with independent fetch and push URLs.
///
/// URLs loaded by [`list_remotes`] are automatically scrubbed via [`redact_url_secrets`] so
/// embedded credentials or query tokens are never exposed in UI panels or logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteInfo {
    pub name: String,
    pub fetch_url: String,
    pub push_url: String,
}

impl RemoteInfo {
    /// Returns the credential-free fetch URL safe for display and logging.
    pub fn display_fetch_url(&self) -> String {
        redact_url_secrets(&self.fetch_url)
    }

    /// Returns the credential-free push URL safe for display and logging.
    pub fn display_push_url(&self) -> String {
        redact_url_secrets(&self.push_url)
    }
}

/// Detected Git LFS availability and repository tracking state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LfsStatus {
    pub installed: bool,
    pub version: Option<String>,
    pub tracked_patterns: Vec<String>,
    pub tracked_files_count: usize,
}

/// Synchronization state of an individual Git submodule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmoduleState {
    UpToDate,
    Uninitialized,
    ModifiedCommit,
    MergeConflict,
}

/// Status record parsed from `git submodule status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleInfo {
    pub path: String,
    pub sha: String,
    pub short_sha: String,
    pub describe: Option<String>,
    pub state: SubmoduleState,
}

// ---------------------------------------------------------------------------
// Remote Management
// ---------------------------------------------------------------------------

/// Lists all configured remotes along with their separate fetch and push URLs.
pub fn list_remotes(repo_root: &Path) -> CoreResult<Vec<RemoteInfo>> {
    let stdout = GitCommand::in_repo(repo_root)
        .args(["remote", "-v"])
        .run_stdout_string()?;

    let mut map: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
    for line in stdout.lines() {
        let Some((name, rest)) = line.split_once('\t') else {
            continue;
        };
        let name = name.trim().to_string();
        let rest = rest.trim();
        let entry = map.entry(name).or_insert((None, None));
        if let Some(url) = rest.strip_suffix("(fetch)") {
            entry.0 = Some(url.trim().to_string());
        } else if let Some(url) = rest.strip_suffix("(push)") {
            entry.1 = Some(url.trim().to_string());
        }
    }

    let remotes = map
        .into_iter()
        .map(|(name, (fetch, push))| {
            let fetch_url = redact_url_secrets(&fetch.unwrap_or_default());
            let push_url = push.map_or_else(|| fetch_url.clone(), |p| redact_url_secrets(&p));
            RemoteInfo {
                name,
                fetch_url,
                push_url,
            }
        })
        .collect();
    Ok(remotes)
}

/// Adds a new remote with `fetch_url` and optional separate `push_url`.
pub fn add_remote(
    repo_root: &Path,
    name: &str,
    fetch_url: &str,
    push_url: Option<&str>,
) -> CoreResult<()> {
    let name = name.trim();
    let fetch_url = fetch_url.trim();
    if name.is_empty()
        || fetch_url.is_empty()
        || name.starts_with('-')
        || fetch_url.starts_with('-')
    {
        return Err(CoreError::invalid_input(
            "remote name and fetch URL cannot be empty or start with '-'",
        ));
    }

    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["remote", "add", "--", name, fetch_url])
        .run_checked()?;

    if let Some(push) = push_url
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != fetch_url)
    {
        if push.starts_with('-') {
            return Err(CoreError::invalid_input("push URL cannot start with '-'"));
        }
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args(["remote", "set-url", "--push", "--", name, push])
            .run_checked()?;
    }
    Ok(())
}

/// Updates an existing remote's fetch URL and optional separate push URL.
pub fn set_remote_urls(
    repo_root: &Path,
    name: &str,
    fetch_url: &str,
    push_url: Option<&str>,
) -> CoreResult<()> {
    let name = name.trim();
    let fetch_url = fetch_url.trim();
    if name.is_empty()
        || fetch_url.is_empty()
        || name.starts_with('-')
        || fetch_url.starts_with('-')
    {
        return Err(CoreError::invalid_input(
            "remote name and fetch URL cannot be empty or start with '-'",
        ));
    }

    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["remote", "set-url", "--", name, fetch_url])
        .run_checked()?;

    let effective_push = push_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fetch_url);
    if effective_push.starts_with('-') {
        return Err(CoreError::invalid_input("push URL cannot start with '-'"));
    }
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["remote", "set-url", "--push", "--", name, effective_push])
        .run_checked()?;
    Ok(())
}

/// Renames an existing remote (`git remote rename <old> <new>`).
pub fn rename_remote(repo_root: &Path, old_name: &str, new_name: &str) -> CoreResult<()> {
    let old = old_name.trim();
    let new = new_name.trim();
    if old.is_empty() || new.is_empty() || old.starts_with('-') || new.starts_with('-') {
        return Err(CoreError::invalid_input(
            "remote names cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["remote", "rename", "--", old, new])
        .run_checked()?;
    Ok(())
}

/// Removes a remote (`git remote remove <name>`).
pub fn remove_remote(repo_root: &Path, name: &str) -> CoreResult<()> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('-') {
        return Err(CoreError::invalid_input(
            "remote name cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["remote", "remove", "--", name])
        .run_checked()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Git LFS
// ---------------------------------------------------------------------------

/// Detects whether `git-lfs` is installed and inspects tracked LFS patterns and file count.
pub fn inspect_lfs_status(repo_root: &Path) -> LfsStatus {
    let version = GitCommand::in_repo(repo_root)
        .args(["lfs", "version"])
        .output()
        .ok()
        .filter(crate::git_cli::GitOutput::success)
        .map(|o| o.stdout_lossy().trim().to_string())
        .filter(|s| !s.is_empty());

    let Some(version) = version else {
        return LfsStatus::default();
    };

    let tracked_patterns = GitCommand::in_repo(repo_root)
        .args(["lfs", "track"])
        .output()
        .ok()
        .filter(crate::git_cli::GitOutput::success)
        .map_or_else(Vec::new, |o| {
            o.stdout_lossy()
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with("Listing tracked patterns"))
                .map(ToString::to_string)
                .collect()
        });

    let tracked_files_count = GitCommand::in_repo(repo_root)
        .args(["lfs", "ls-files", "-n"])
        .output()
        .ok()
        .filter(crate::git_cli::GitOutput::success)
        .map_or(0, |o| {
            o.stdout_lossy()
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count()
        });

    LfsStatus {
        installed: true,
        version: Some(version),
        tracked_patterns,
        tracked_files_count,
    }
}

/// Executes `git lfs pull`.
pub fn lfs_pull(repo_root: &Path) -> CoreResult<String> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .network_timeouts()
        .args(["lfs", "pull"])
        .run_stdout_string()
}

/// Executes `git lfs fetch`.
pub fn lfs_fetch(repo_root: &Path) -> CoreResult<String> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .network_timeouts()
        .args(["lfs", "fetch"])
        .run_stdout_string()
}

/// Executes `git lfs prune`.
pub fn lfs_prune(repo_root: &Path) -> CoreResult<String> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["lfs", "prune"])
        .run_stdout_string()
}

// ---------------------------------------------------------------------------
// Git Submodules
// ---------------------------------------------------------------------------

/// Lists submodules and their sync states from `git submodule status`.
pub fn list_submodules(repo_root: &Path) -> CoreResult<Vec<SubmoduleInfo>> {
    let out = GitCommand::in_repo(repo_root)
        .args(["submodule", "status"])
        .output()?;
    if !out.success() {
        return Ok(Vec::new());
    }
    Ok(parse_submodule_status(&out.stdout_lossy()))
}

/// Parses `git submodule status` output into [`SubmoduleInfo`] entries.
pub fn parse_submodule_status(stdout: &str) -> Vec<SubmoduleInfo> {
    let mut items = Vec::new();
    for line in stdout.lines() {
        if line.len() < 2 {
            continue;
        }
        let prefix = line.chars().next().unwrap_or(' ');
        let state = match prefix {
            '-' => SubmoduleState::Uninitialized,
            '+' => SubmoduleState::ModifiedCommit,
            'U' => SubmoduleState::MergeConflict,
            _ => SubmoduleState::UpToDate,
        };
        let rest = line[prefix.len_utf8()..].trim();
        let mut parts = rest.splitn(3, ' ');
        let Some(sha) = parts.next() else { continue };
        let Some(path) = parts.next() else { continue };
        let describe = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        items.push(SubmoduleInfo {
            path: path.to_string(),
            sha: sha.to_string(),
            short_sha: sha.chars().take(7).collect(),
            describe,
            state,
        });
    }
    items
}

/// Executes `git submodule init`.
pub fn submodule_init(repo_root: &Path) -> CoreResult<String> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["submodule", "init"])
        .run_stdout_string()
}

/// Executes `git submodule update --init --recursive`.
pub fn submodule_update_recursive(repo_root: &Path) -> CoreResult<String> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .network_timeouts()
        .args(["submodule", "update", "--init", "--recursive"])
        .run_stdout_string()
}

/// Executes `git submodule sync --recursive`.
pub fn submodule_sync(repo_root: &Path) -> CoreResult<String> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["submodule", "sync", "--recursive"])
        .run_stdout_string()
}
