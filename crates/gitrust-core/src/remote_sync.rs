//! Branch & Tag lifecycle, `git fetch --prune --porcelain`, Pull Strategy (`--ff-only` / `Merge`
//! / `Rebase --autostash`), and Smart Push planning & execution with fork `pushRemote` detection
//! and OID-locked `--force-with-lease`.

use std::{collections::HashMap, path::Path, sync::Arc};

use crate::conflicts::detect_in_progress_op_with_dirs;
use crate::error::{CoreError, CoreResult};
use crate::git_cli::{CancellationToken, GitCommand, GitProgress};
use crate::runtime::repo_write_lock;
use crate::status::read_working_tree_status;
use crate::worktree::{ResolvedGitDirs, resolve_git_dirs};

/// Local or remote branch reference metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRef {
    pub name: String,
    pub is_head: bool,
    pub is_remote: bool,
    pub upstream: Option<String>,
    pub upstream_gone: bool,
    pub worktree_path: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub tip_oid: String,
}

pub fn read_upstream_comparison(
    repo: &Path,
    branch: &str,
    counts: crate::worktree::SyncCounts,
    captured_at: i64,
) -> CoreResult<Option<crate::registry::UpstreamComparison>> {
    let branch_ref = format!("refs/heads/{branch}");
    let config = GitCommand::in_repo(repo)
        .read_only()
        .args([
            "for-each-ref",
            "--format=%(refname)%00%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream)",
            "--",
            &branch_ref,
        ])
        .run_stdout_string()?;
    for line in config.lines() {
        let cols: Vec<_> = line.split('\0').collect();
        let [local, remote, merge_ref, tracking] = cols.as_slice() else {
            continue;
        };
        if *local == branch_ref
            && !remote.is_empty()
            && !merge_ref.is_empty()
            && !tracking.is_empty()
        {
            return Ok(Some(crate::registry::UpstreamComparison {
                branch_ref,
                remote: (*remote).into(),
                merge_ref: (*merge_ref).into(),
                tracking_ref: (*tracking).into(),
                counts,
                captured_at,
            }));
        }
    }
    Ok(None)
}

/// Lightweight or annotated tag metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRef {
    pub name: String,
    pub target_oid: String,
    pub is_annotated: bool,
    pub subject: String,
}

/// Complete branch & tag snapshot for the Branches & Tags drawer and Branch Picker.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RefsSnapshot {
    pub local_branches: Vec<BranchRef>,
    pub remote_branches: Vec<BranchRef>,
    pub tags: Vec<TagRef>,
}

/// Strategy when switching branches while the working tree has uncommitted changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutDirtyStrategy {
    /// Abort and report dirty working tree so the UI can prompt the user.
    FailIfDirty,
    /// Carry local modifications across to the target branch (`git checkout <branch>`).
    CarryChanges,
    /// Stash working tree changes (including untracked) before switching branches.
    StashAndSwitch,
}

/// Outcome of a branch checkout operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutOutcome {
    pub branch: String,
    pub stashed: bool,
}

/// Parsed summary of `git fetch --prune --porcelain`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FetchSummary {
    pub new_branches: usize,
    pub updated_branches: usize,
    pub pruned_branches: usize,
    pub new_tags: usize,
    pub updated_tags: usize,
    pub pruned_tags: usize,
    pub changed_refs: Vec<String>,
    pub warnings: Vec<String>,
    pub remotes_attempted: usize,
}

/// Pull policy for one-click updates and explicit strategy choices.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PullStrategy {
    /// One-click pull that never prompts: fast-forwards (carrying local edits and auto-stashing
    /// them only when the incoming commits touch the same files) and integrates a diverged
    /// history with a merge, or a rebase when `branch.<name>.rebase` / `pull.rebase` asks for it.
    Automatic,
    /// Bulk-safe pull: fast-forwards like [`PullStrategy::Automatic`] but never creates merge or
    /// rebase commits; a diverged branch is left untouched and reported as
    /// [`PullOutcome::NeedsStrategy`].
    FastForwardOrSkip,
    /// Safe default: fail rather than create an unintended merge commit.
    #[default]
    FastForwardOnly,
    /// Standard 3-way merge pull (`git pull --no-rebase`).
    Merge,
    /// Rebase local commits onto upstream while safely auto-stashing dirty edits.
    RebaseAutostash,
}

/// Outcome of executing a pull.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullOutcome {
    NeedsStrategy { branch: String, behind: u32 },
    UpToDate,
    Updated { summary: String },
    Conflicts { conflicted_files: Vec<String> },
}

/// Preview line for an outgoing commit inside the Smart Push Confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushCommitPreview {
    pub short_sha: String,
    pub summary: String,
}

/// Pre-flight Smart Push plan revealing the true `pushRemote` target vs pull upstream,
/// outgoing commits, and exact tracking OID for safe `--force-with-lease`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushPlan {
    pub local_branch: String,
    pub push_remote: String,
    pub target_branch: String,
    pub pull_upstream: Option<String>,
    pub push_remote_differs_from_pull: bool,
    /// Exact local `HEAD` commit OID captured when the plan was prepared (for stale-preview checks).
    pub expected_head_oid: Option<String>,
    pub push_tip_oid: String,
    pub tracking_ref: String,
    pub expected_remote_oid: Option<String>,
    pub outgoing_commits: Vec<PushCommitPreview>,
    pub is_new_remote_branch: bool,
    pub behind_remote: u32,
}

/// Lists all local branches (with ahead/behind counts, `[gone]`, and linked worktree path),
/// remote tracking branches, and tags (with peeled target OIDs).
#[allow(clippy::too_many_lines)]
pub fn list_branches_and_tags(repo_root: &Path) -> CoreResult<RefsSnapshot> {
    let dirs = resolve_git_dirs(repo_root)?;
    let mut snapshot = RefsSnapshot::default();
    let configured = configured_remotes(&dirs.worktree_root);

    let branch_out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args([
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%00%(symref)%00%(HEAD)%00%(upstream:short)%00%(upstream:track)%00%(objectname:short)%00%(worktreepath)",
            "refs/heads",
            "refs/remotes",
        ])
        .run_stdout_string()?;

    for line in branch_out.lines() {
        let mut cols = line.split('\0');
        let full_ref = cols.next().unwrap_or("").trim();
        let symref = cols.next().unwrap_or("").trim();
        let head_mark = cols.next().unwrap_or("").trim();
        let upstream = cols
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let track = cols.next().unwrap_or("");
        let tip_oid = cols.next().unwrap_or("").trim().to_string();
        let worktree_path = cols
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|path| {
                crate::wsl::for_repo(&dirs.worktree_root).map_or_else(
                    || path.to_owned(),
                    |wsl| wsl.repository_path(path).to_string_lossy().into_owned(),
                )
            });

        // Skip symbolic refs (such as `refs/remotes/origin/HEAD`).
        if full_ref.is_empty() || !symref.is_empty() {
            continue;
        }

        let (name, is_remote) = if let Some(local) = full_ref.strip_prefix("refs/heads/") {
            if local.is_empty() {
                continue;
            }
            (local, false)
        } else if let Some(remote) = full_ref.strip_prefix("refs/remotes/") {
            if remote.is_empty() || !remote.contains('/') {
                continue;
            }
            // Skip `<remote>/HEAD` symbolic pointer while keeping branches like `origin/feature/HEAD`.
            let is_remote_head = split_remote_ref_with_remotes(remote, &configured)
                .is_some_and(|(_, branch)| branch == "HEAD");
            if is_remote_head {
                continue;
            }
            (remote, true)
        } else {
            continue;
        };

        let (ahead, behind) = parse_track_counts(track);
        let upstream_gone = track.contains("gone");
        let entry = BranchRef {
            name: name.to_string(),
            is_head: !is_remote && head_mark == "*",
            is_remote,
            upstream,
            upstream_gone,
            worktree_path: if is_remote { None } else { worktree_path },
            ahead,
            behind,
            tip_oid,
        };
        if is_remote {
            snapshot.remote_branches.push(entry);
        } else {
            snapshot.local_branches.push(entry);
        }
    }

    let tag_out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args([
            "for-each-ref",
            "--sort=-creatordate",
            "--format=%(refname:short)%00%(objecttype)%00%(objectname:short)%00%(*objectname:short)%00%(contents:subject)",
            "refs/tags",
        ])
        .run_stdout_string()?;

    for line in tag_out.lines() {
        let mut cols = line.split('\0');
        let name = cols.next().unwrap_or("").trim();
        let obj_type = cols.next().unwrap_or("").trim();
        let obj_oid = cols.next().unwrap_or("").trim();
        let peeled_oid = cols.next().unwrap_or("").trim();
        let subject = cols.next().unwrap_or("").trim().to_string();
        let target_oid = if peeled_oid.is_empty() {
            obj_oid.to_string()
        } else {
            peeled_oid.to_string()
        };
        if !name.is_empty() {
            snapshot.tags.push(TagRef {
                name: name.to_string(),
                target_oid,
                is_annotated: obj_type == "tag",
                subject,
            });
        }
    }

    Ok(snapshot)
}

/// Creates a new branch from `HEAD` or an explicit commit/remote ref, optionally checking it out.
pub fn create_branch(
    repo_root: &Path,
    name: &str,
    start_point: Option<&str>,
    checkout: bool,
) -> CoreResult<()> {
    let branch = name.trim();
    if branch.is_empty() || branch.starts_with('-') {
        return Err(CoreError::invalid_input(
            "branch name cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut cmd = if checkout {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args(["checkout", "-b", branch])
    } else {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args(["branch", "--", branch])
    };
    if let Some(start) = start_point.map(str::trim).filter(|s| !s.is_empty()) {
        if start.starts_with('-') {
            return Err(CoreError::invalid_input(
                "start point cannot start with '-'",
            ));
        }
        cmd = cmd.arg(start);
    }
    cmd.run_checked()?;
    Ok(())
}

fn apply_checkout_dirty_strategy(
    dirs: &crate::worktree::ResolvedGitDirs,
    target_label: &str,
    strategy: CheckoutDirtyStrategy,
) -> CoreResult<bool> {
    let status = read_working_tree_status(&dirs.worktree_root)?;
    if status.entries.is_empty() {
        return Ok(false);
    }
    match strategy {
        CheckoutDirtyStrategy::FailIfDirty => Err(CoreError::invalid_input(format!(
            "working tree has {} uncommitted change(s); stash or carry changes before switching to `{target_label}`",
            status.entries.len()
        ))),
        CheckoutDirtyStrategy::StashAndSwitch => {
            GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .allow_magic_pathspecs()
                .args([
                    "stash",
                    "push",
                    "--include-untracked",
                    "-m",
                    &format!("GitRust auto-stash before switching to {target_label}"),
                ])
                .run_checked()?;
            Ok(true)
        }
        CheckoutDirtyStrategy::CarryChanges => Ok(false),
    }
}

/// Switches to an **existing** local `branch_name` with explicit dirty-worktree handling
/// (Fail, Carry, or Stash & Switch). Never auto-creates missing branches (`--no-guess`).
pub fn checkout_branch(
    repo_root: &Path,
    branch_name: &str,
    strategy: CheckoutDirtyStrategy,
) -> CoreResult<CheckoutOutcome> {
    let target = branch_name.trim();
    if target.is_empty() || target.starts_with('-') {
        return Err(CoreError::invalid_input(
            "target branch name cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // Ensure the target is an existing local branch so Git never silently creates a new
    // branch via DWIM guessing or detaches HEAD on a remote ref/tag.
    let local_ref = format!("refs/heads/{target}");
    let exists = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["show-ref", "--verify", "--quiet", &local_ref])
        .run_checked()
        .is_ok();
    if !exists {
        return Err(CoreError::invalid_input(format!(
            "local branch `{target}` does not exist; create it explicitly before switching"
        )));
    }

    // Prevent checking out a branch already checked out in a different linked worktree.
    if let Some(other_wt) = branch_checked_out_elsewhere(&dirs.worktree_root, &dirs.git_dir, target)
    {
        return Err(CoreError::invalid_input(format!(
            "branch `{target}` is already checked out in another worktree: {other_wt}"
        )));
    }

    let stashed = apply_checkout_dirty_strategy(&dirs, target, strategy)?;

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["checkout", "--no-guess", target])
        .run_checked()?;

    Ok(CheckoutOutcome {
        branch: target.to_string(),
        stashed,
    })
}

/// Checks out a remote tracking branch (e.g., `origin/feature/x` or `team/origin/feature/x`)
/// into a tracking local branch with explicit dirty-worktree handling (`FailIfDirty`,
/// `CarryChanges`, or `StashAndSwitch`).
pub fn checkout_remote_branch_with_strategy(
    repo_root: &Path,
    remote_ref: &str,
    local_name: Option<&str>,
    strategy: CheckoutDirtyStrategy,
) -> CoreResult<CheckoutOutcome> {
    let remote_ref = remote_ref.trim();
    if remote_ref.is_empty() || remote_ref.starts_with('-') || !remote_ref.contains('/') {
        return Err(CoreError::invalid_input(format!(
            "invalid remote branch reference `{remote_ref}`"
        )));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let remotes = configured_remotes(&dirs.worktree_root);
    let Some((remote_name, remote_branch)) = split_remote_ref_with_remotes(remote_ref, &remotes)
    else {
        return Err(CoreError::invalid_input(format!(
            "invalid remote branch reference `{remote_ref}`"
        )));
    };
    if remote_name.starts_with('-') || remote_branch == "HEAD" {
        return Err(CoreError::invalid_input(format!(
            "invalid remote branch reference `{remote_ref}`"
        )));
    }

    let derived_local = local_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| remote_branch.to_string(), str::to_string);
    if derived_local.is_empty() || derived_local.starts_with('-') {
        return Err(CoreError::invalid_input(
            "local branch name cannot be empty or start with '-'",
        ));
    }

    let full_remote_ref = format!("refs/remotes/{remote_name}/{remote_branch}");
    let remote_exists = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["show-ref", "--verify", "--quiet", &full_remote_ref])
        .run_checked()
        .is_ok();
    if !remote_exists {
        return Err(CoreError::invalid_input(format!(
            "remote branch `{remote_ref}` does not exist"
        )));
    }

    let local_ref = format!("refs/heads/{derived_local}");
    let local_exists = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["show-ref", "--verify", "--quiet", &local_ref])
        .run_checked()
        .is_ok();
    if local_exists {
        return Err(CoreError::invalid_input(format!(
            "local branch `{derived_local}` already exists"
        )));
    }

    if let Some(other_wt) =
        branch_checked_out_elsewhere(&dirs.worktree_root, &dirs.git_dir, &derived_local)
    {
        return Err(CoreError::invalid_input(format!(
            "branch `{derived_local}` is already checked out in another worktree: {other_wt}"
        )));
    }

    let stashed = apply_checkout_dirty_strategy(&dirs, &derived_local, strategy)?;

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args([
            "checkout",
            "--track",
            "-b",
            &derived_local,
            &full_remote_ref,
        ])
        .run_checked()?;
    Ok(CheckoutOutcome {
        branch: derived_local,
        stashed,
    })
}

/// Checks out a remote tracking branch (e.g., `origin/feature/x` or `team/origin/feature/x`)
/// into a tracking local branch.
pub fn checkout_remote_branch(
    repo_root: &Path,
    remote_ref: &str,
    local_name: Option<&str>,
) -> CoreResult<String> {
    checkout_remote_branch_with_strategy(
        repo_root,
        remote_ref,
        local_name,
        CheckoutDirtyStrategy::CarryChanges,
    )
    .map(|outcome| outcome.branch)
}

/// Renames a local branch (`git branch -m -- <old> <new>`).
pub fn rename_branch(repo_root: &Path, old_name: &str, new_name: &str) -> CoreResult<()> {
    let old_trimmed = old_name.trim();
    let new_trimmed = new_name.trim();
    if old_trimmed.is_empty()
        || new_trimmed.is_empty()
        || old_trimmed.starts_with('-')
        || new_trimmed.starts_with('-')
    {
        return Err(CoreError::invalid_input(
            "branch names cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["branch", "-m", "--", old_trimmed, new_trimmed])
        .run_checked()?;
    Ok(())
}

/// Deletes a local branch (`-d` or `-D`) and optionally deletes the matching branch on `remote`.
pub fn delete_branch(
    repo_root: &Path,
    branch_name: &str,
    force: bool,
    delete_on_remote: Option<&str>,
) -> CoreResult<()> {
    let branch = branch_name.trim();
    if branch.is_empty() || branch.starts_with('-') {
        return Err(CoreError::invalid_input(
            "branch name cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    if let Some(other_wt) = branch_checked_out_elsewhere(&dirs.worktree_root, &dirs.git_dir, branch)
    {
        return Err(CoreError::invalid_input(format!(
            "cannot delete branch `{branch}` while it is checked out in worktree: {other_wt}"
        )));
    }

    let flag = if force { "-D" } else { "-d" };
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["branch", flag, "--", branch])
        .run_checked()?;

    if let Some(remote) = delete_on_remote.map(str::trim).filter(|s| !s.is_empty()) {
        if remote.starts_with('-') {
            return Err(CoreError::invalid_input(
                "remote name cannot start with '-'",
            ));
        }
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .network_timeouts()
            .args(["push", "--delete", "--", remote, branch])
            .run_checked()?;
    }
    Ok(())
}

/// Returns all configured remote names sorted longest-first (for safe longest-prefix matching
/// of remote names that contain `/`, such as `team/origin`).
pub fn configured_remotes(repo_root: &Path) -> Vec<String> {
    let Ok(out) = GitCommand::in_repo(repo_root)
        .read_only()
        .args(["remote"])
        .run_stdout_string()
    else {
        return Vec::new();
    };
    let mut names: Vec<String> = out
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    names
}

/// Splits a remote tracking ref (`<remote>/<branch>`) using longest-prefix matching against
/// `configured_remotes`, falling back to `split_once('/')`.
pub fn split_remote_ref_with_remotes<'a>(
    remote_ref: &'a str,
    remotes_longest_first: &[String],
) -> Option<(&'a str, &'a str)> {
    let trimmed = remote_ref.trim().trim_start_matches("refs/remotes/");
    for remote in remotes_longest_first {
        if let Some(rest) = trimmed.strip_prefix(remote.as_str())
            && let Some(branch) = rest.strip_prefix('/')
            && !branch.is_empty()
        {
            return Some((&trimmed[..remote.len()], branch));
        }
    }
    trimmed
        .split_once('/')
        .filter(|(r, b)| !r.is_empty() && !b.is_empty())
}

fn normalize_linux_worktree_path(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() { "/" } else { trimmed }
}

fn worktree_holder_if_elsewhere_wsl(
    wsl: &crate::wsl::WslPath,
    worktree_root: &Path,
    wt_path: &str,
) -> Option<String> {
    if normalize_linux_worktree_path(&wsl.linux_path) == normalize_linux_worktree_path(wt_path) {
        return None;
    }
    let holder_unc = wsl.repository_path(wt_path);
    if let (Ok(current), Ok(holder)) = (
        std::fs::canonicalize(worktree_root),
        std::fs::canonicalize(&holder_unc),
    ) && current == holder
    {
        return None;
    }
    Some(holder_unc.to_string_lossy().into_owned())
}

fn worktree_holder_if_elsewhere(worktree_root: &Path, wt_path: &str) -> Option<String> {
    if wt_path.is_empty() {
        return None;
    }
    if let Some(wsl) = crate::wsl::for_repo(worktree_root) {
        return worktree_holder_if_elsewhere_wsl(&wsl, worktree_root, wt_path);
    }
    let current =
        std::fs::canonicalize(worktree_root).unwrap_or_else(|_| worktree_root.to_path_buf());
    let holder = std::fs::canonicalize(Path::new(wt_path))
        .unwrap_or_else(|_| Path::new(wt_path).to_path_buf());
    if current == holder {
        None
    } else {
        Some(wt_path.to_string())
    }
}

fn branch_checked_out_elsewhere(
    worktree_root: &Path,
    git_dir: &Path,
    branch: &str,
) -> Option<String> {
    let local_ref = format!("refs/heads/{branch}");
    let out = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(["for-each-ref", "--format=%(worktreepath)", &local_ref])
        .run_stdout_string()
        .ok()?;
    let wt_path = out.lines().next().map_or("", str::trim);
    worktree_holder_if_elsewhere(worktree_root, wt_path)
}

/// Sets or unsets the upstream tracking branch for a local branch (`--set-upstream-to` / `--unset-upstream`).
pub fn set_branch_upstream(
    repo_root: &Path,
    branch: &str,
    upstream: Option<&str>,
) -> CoreResult<()> {
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        return Err(CoreError::invalid_input(
            "branch name cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    match upstream.map(str::trim).filter(|s| !s.is_empty()) {
        Some(target) => {
            if target.starts_with('-') {
                return Err(CoreError::invalid_input(
                    "upstream ref cannot start with '-'",
                ));
            }
            GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .args([
                    "branch",
                    &format!("--set-upstream-to={target}"),
                    "--",
                    branch,
                ])
                .run_checked()?;
        }
        None => {
            GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .args(["branch", "--unset-upstream", "--", branch])
                .run_checked()?;
        }
    }
    Ok(())
}

/// Fast-forwards a local branch to its tracking upstream **without checking it out** using
/// `git update-ref --no-deref` (or `git merge --ff-only` if it is the current HEAD).
pub fn fast_forward_branch_in_place(repo_root: &Path, branch: &str) -> CoreResult<String> {
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        return Err(CoreError::invalid_input(
            "branch name cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    if let Some(other_wt) = branch_checked_out_elsewhere(&dirs.worktree_root, &dirs.git_dir, branch)
    {
        return Err(CoreError::invalid_input(format!(
            "branch `{branch}` is checked out in another worktree: {other_wt}"
        )));
    }

    let head_branch = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["symbolic-ref", "--short", "--quiet", "HEAD"])
        .output()
        .ok()
        .filter(crate::git_cli::GitOutput::success)
        .map(|o| o.stdout_lossy().trim().to_string());

    let local_ref = format!("refs/heads/{branch}");
    let upstream_spec = format!("{branch}@{{upstream}}");
    let upstream_oid = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["rev-parse", "--verify", &upstream_spec])
        .run_stdout_string()
        .map(|s| s.trim().to_string())
        .map_err(|_| {
            CoreError::invalid_input(format!("branch `{branch}` has no configured upstream"))
        })?;
    let local_oid = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["rev-parse", "--verify", &local_ref])
        .run_stdout_string()?
        .trim()
        .to_string();

    if local_oid == upstream_oid {
        return Ok(format!("`{branch}` is already up to date"));
    }

    let is_ancestor = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["merge-base", "--is-ancestor", &local_oid, &upstream_oid])
        .output()?
        .success();
    if !is_ancestor {
        return Err(CoreError::invalid_input(format!(
            "cannot fast-forward `{branch}`: local branch has diverged from upstream"
        )));
    }

    if head_branch.as_deref() == Some(branch) {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args(["merge", "--ff-only", &upstream_oid])
            .run_checked()?;
    } else {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args([
                "update-ref",
                "--no-deref",
                "-m",
                "GitRust: fast-forward branch in place",
                &local_ref,
                &upstream_oid,
                &local_oid,
            ])
            .run_checked()?;
    }
    let short = &upstream_oid[..7.min(upstream_oid.len())];
    Ok(format!("Fast-forwarded `{branch}` → {short}"))
}

/// Pushes a local branch (active or inactive) without checking it out.
pub fn push_branch_in_place<F>(
    repo_root: &Path,
    branch: &str,
    remote_override: Option<&str>,
    cancel: Option<&CancellationToken>,
    on_progress: F,
) -> CoreResult<String>
where
    F: Fn(GitProgress) + Send + 'static,
{
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        return Err(CoreError::invalid_input(
            "branch name cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let git = GitCommand::in_repo(&dirs.worktree_root).anchored_git_dir(&dirs.git_dir);
    let config = GitConfigSnapshot::load(&git)?;
    let remote = remote_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| configured_push_remote_from_config(&config, branch).ok())
        .ok_or_else(|| {
            CoreError::invalid_input("no Git remote is configured for this repository")
        })?;
    if remote.starts_with('-') {
        return Err(CoreError::invalid_input(
            "remote name cannot start with '-'",
        ));
    }

    let target_branch = config.get(&format!("branch.{branch}.merge")).map_or_else(
        || branch.to_string(),
        |m| m.strip_prefix("refs/heads/").unwrap_or(&m).to_string(),
    );
    let refspec = format!("refs/heads/{branch}:refs/heads/{target_branch}");
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .network_timeouts()
        .args(["push", "--progress", "--", &remote, &refspec])
        .run_with_progress(cancel, on_progress)?;
    Ok(format!("Pushed `{branch}` → {remote}/{target_branch}"))
}

/// Deletes a remote tracking branch on its remote (`git push -- <remote> :refs/heads/<branch>`).
pub fn delete_remote_branch(repo_root: &Path, remote_ref: &str) -> CoreResult<String> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let remotes = configured_remotes(&dirs.worktree_root);
    let (remote, branch) =
        split_remote_ref_with_remotes(remote_ref, &remotes).ok_or_else(|| {
            CoreError::invalid_input(format!("invalid remote branch reference `{remote_ref}`"))
        })?;
    if remote.starts_with('-') || branch.starts_with('-') {
        return Err(CoreError::invalid_input(
            "remote or branch name cannot start with '-'",
        ));
    }
    let delete_spec = format!(":refs/heads/{branch}");
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .network_timeouts()
        .args(["push", "--", remote, &delete_spec])
        .run_checked()?;
    Ok(format!("Deleted remote branch {remote}/{branch}"))
}

/// Runs `git fetch --prune --porcelain --progress` and returns exact counts of new, updated, and
/// pruned branches & tags.
pub fn fetch_remote<F>(
    repo_root: &Path,
    remote: Option<&str>,
    cancel: Option<&CancellationToken>,
    on_progress: F,
) -> CoreResult<FetchSummary>
where
    F: Fn(GitProgress) + Send + Sync + 'static,
{
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    fetch_locked(&dirs, remote, false, cancel, on_progress)
}

pub(crate) fn auto_fetch(dirs: &ResolvedGitDirs) -> Option<CoreResult<FetchSummary>> {
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = match lock.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(err)) => err.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    Some(fetch_locked(dirs, None, true, None, |_| {}))
}

fn fetch_locked<F>(
    dirs: &ResolvedGitDirs,
    remote: Option<&str>,
    quiet: bool,
    cancel: Option<&CancellationToken>,
    on_progress: F,
) -> CoreResult<FetchSummary>
where
    F: Fn(GitProgress) + Send + Sync + 'static,
{
    let command = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .network_timeouts()
        .args(["fetch", "--atomic", "--prune"]);
    let command = if quiet {
        command.args([
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--no-write-commit-graph",
        ])
    } else {
        command.arg("--progress")
    };
    let remotes = if let Some(remote) = remote.map(str::trim).filter(|r| !r.is_empty()) {
        vec![remote.to_owned()]
    } else {
        let list = GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .read_only()
            .arg("remote")
            .run_stdout_string()?;
        list.lines()
            .filter(|remote| !remote.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let on_progress = Arc::new(on_progress);
    let mut summary = FetchSummary::default();
    let mut failures = Vec::new();
    let mut successes = 0;
    let multiple = remotes.len() > 1;
    for (index, remote) in remotes.into_iter().enumerate() {
        summary.remotes_attempted += 1;
        if remote.starts_with('-') {
            return Err(CoreError::invalid_input(
                "remote name cannot start with '-'",
            ));
        }
        let mut command = command.clone();
        if !quiet && multiple && index != 0 {
            command = command.arg("--append");
        }
        let cb = on_progress.clone();
        let git = command.clone().args(["--porcelain", "--", &remote]);
        let result = git.run_with_progress(cancel, move |update| cb(update)).or_else(|err| {
            // `--porcelain` was introduced after the minimum supported Git version.
            if matches!(&err, CoreError::GitCommandFailed { stderr, .. } if stderr.contains("unknown option `porcelain'")) {
                let cb = on_progress.clone();
                return command.args(["--", &remote]).run_with_progress(cancel, move |update| cb(update));
            }
            Err(err)
        });
        match result {
            Ok(output) => {
                successes += 1;
                let delta = parse_fetch_porcelain(&output.stdout_lossy());
                summary.new_branches += delta.new_branches;
                summary.updated_branches += delta.updated_branches;
                summary.pruned_branches += delta.pruned_branches;
                summary.new_tags += delta.new_tags;
                summary.updated_tags += delta.updated_tags;
                summary.pruned_tags += delta.pruned_tags;
                summary.changed_refs.extend(delta.changed_refs);
            }
            Err(err @ CoreError::Cancelled { .. }) => return Err(err),
            Err(err) => failures.push((remote, err)),
        }
    }
    if successes == 0 && !failures.is_empty() {
        return Err(failures.remove(0).1);
    }
    summary.warnings = failures
        .into_iter()
        .map(|(remote, err)| format!("{remote}: {err}"))
        .collect();
    Ok(summary)
}

/// Parses stdout emitted by `git fetch --prune --porcelain`.
pub fn parse_fetch_porcelain(stdout: &str) -> FetchSummary {
    let mut summary = FetchSummary::default();
    for line in stdout.lines() {
        let mut chars = line.chars();
        let Some(flag) = chars.next() else {
            continue;
        };
        // Format: `<flag> <old-oid> <new-oid> <local-ref>`
        let Some(local_ref) = chars.as_str().split_whitespace().nth(2) else {
            continue;
        };
        let is_tag = local_ref.starts_with("refs/tags/");
        match flag {
            '*' => {
                if is_tag {
                    summary.new_tags += 1;
                } else {
                    summary.new_branches += 1;
                }
                summary.changed_refs.push(local_ref.to_string());
            }
            '-' => {
                if is_tag {
                    summary.pruned_tags += 1;
                } else {
                    summary.pruned_branches += 1;
                }
                summary.changed_refs.push(local_ref.to_string());
            }
            ' ' | '+' | 't' => {
                if is_tag {
                    summary.updated_tags += 1;
                } else {
                    summary.updated_branches += 1;
                }
                summary.changed_refs.push(local_ref.to_string());
            }
            _ => {}
        }
    }
    summary
}

/// Executes `git pull` using the user's chosen [`PullStrategy`] (`--ff-only`, `Merge`, or
/// `Rebase --autostash`), detecting merge/rebase conflicts cleanly for handoff to conflict UI.
pub fn pull_with_strategy<F>(
    repo_root: &Path,
    strategy: PullStrategy,
    cancel: Option<&CancellationToken>,
    on_progress: F,
) -> CoreResult<PullOutcome>
where
    F: Fn(GitProgress) + Send + 'static,
{
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .network_timeouts()
        .args(["-c", "submodule.recurse=false"]);
    if detect_in_progress_op_with_dirs(&dirs)?.is_some() {
        return Err(CoreError::invalid_input(
            "finish the current Git operation before pulling",
        ));
    }
    if let Ok(branch) = cmd
        .clone()
        .args(["symbolic-ref", "--short", "HEAD"])
        .run_stdout_string()
    {
        cmd = cmd
            .arg("-c")
            .arg(format!("branch.{}.mergeoptions=", branch.trim()));
    }
    let flags: &[&str] = match strategy {
        PullStrategy::Automatic
        | PullStrategy::FastForwardOrSkip
        | PullStrategy::FastForwardOnly => {
            let report_divergence = strategy != PullStrategy::FastForwardOnly;
            let outcome = pull_fast_forward(&cmd, report_divergence, cancel, on_progress)?;
            if strategy == PullStrategy::Automatic
                && matches!(outcome, PullOutcome::NeedsStrategy { .. })
            {
                if cancel.is_some_and(CancellationToken::is_cancelled) {
                    return Err(CoreError::invalid_input("pull cancelled"));
                }
                return integrate_diverged_upstream(&cmd, &dirs);
            }
            return Ok(outcome);
        }
        PullStrategy::Merge => &["--no-rebase"],
        PullStrategy::RebaseAutostash => &["--rebase", "--autostash"],
    };
    cmd = cmd
        .args(["pull", "--progress", "--no-recurse-submodules"])
        .args(flags);

    match cmd.run_with_progress(cancel, on_progress) {
        Ok(out) => {
            let text = out.stdout_lossy();
            if text.contains("Already up to date") {
                Ok(PullOutcome::UpToDate)
            } else {
                Ok(PullOutcome::Updated {
                    summary: text.trim().to_string(),
                })
            }
        }
        Err(err) => {
            // Check whether failure produced working-tree conflict markers so UI can jump
            // straight to the conflict resolution screen.
            if let Ok(st) = read_working_tree_status(&dirs.worktree_root)
                && st.has_conflicts
            {
                let conflicted_files = st
                    .entries
                    .into_iter()
                    .filter(|e| e.is_conflicted)
                    .map(|e| e.path)
                    .collect();
                return Ok(PullOutcome::Conflicts { conflicted_files });
            }
            Err(err)
        }
    }
}

#[allow(clippy::too_many_lines)]
fn pull_fast_forward<F>(
    git: &GitCommand,
    automatic: bool,
    cancel: Option<&CancellationToken>,
    on_progress: F,
) -> CoreResult<PullOutcome>
where
    F: Fn(GitProgress) + Send + 'static,
{
    let old = rev_parse_commit(git, "HEAD")?;
    let branch = git
        .clone()
        .args(["symbolic-ref", "HEAD"])
        .run_stdout_string()?;
    git.clone()
        .args(["fetch", "--atomic", "--progress", "--no-recurse-submodules"])
        .run_with_progress(cancel, on_progress)?;
    let incoming = rev_parse_commit(git, "@{upstream}")?;
    if git
        .clone()
        .args(["merge-base", "--is-ancestor", &incoming, &old])
        .output()?
        .success()
    {
        return Ok(PullOutcome::UpToDate);
    }
    // Only a negative ancestry check signals divergence. Propagate actual Git failures.
    match git
        .clone()
        .args(["merge-base", "--is-ancestor", &old, &incoming])
        .run_checked()
    {
        Err(CoreError::GitCommandFailed {
            exit_code: Some(1), ..
        }) if automatic => {
            let behind = git
                .clone()
                .args(["rev-list", "--count", &format!("{old}..{incoming}")])
                .run_stdout_string()?;
            return Ok(PullOutcome::NeedsStrategy {
                branch: branch.trim().trim_start_matches("refs/heads/").to_owned(),
                behind: behind.trim().parse().unwrap_or_default(),
            });
        }
        result => {
            result?;
        }
    }
    let before = local_change_fingerprints(git, &old)?;
    let still_on_original_head = || -> CoreResult<bool> {
        Ok(rev_parse_commit(git, "HEAD")? == old
            && git
                .clone()
                .args(["symbolic-ref", "HEAD"])
                .run_stdout_string()?
                == branch)
    };
    if !still_on_original_head()? || cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(CoreError::invalid_input(
            "pull stopped before merging because HEAD changed or the operation was cancelled",
        ));
    }
    let result = git
        .clone()
        .args([
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--",
            &incoming,
        ])
        .run_checked();
    match result {
        Ok(out) => Ok(PullOutcome::Updated {
            summary: out.stdout_lossy().trim().to_string(),
        }),
        Err(original) => {
            let recovery = (|| {
                if !still_on_original_head()? || local_change_fingerprints(git, &old)? == before {
                    return Ok(());
                }
                // An unsuccessful ref transaction can leave the index and files at the new tip.
                // Only reverse the checkout when it contains exactly the user's original edits.
                if local_change_fingerprints(git, &incoming)? != before
                    || !still_on_original_head()?
                {
                    return Err(CoreError::invalid_input(
                        "local changes do not match a completed fast-forward checkout",
                    ));
                }
                git.clone()
                    .args(["read-tree", "-m", "-u", &incoming, &old])
                    .run_checked()?;
                if !still_on_original_head()? || local_change_fingerprints(git, &old)? != before {
                    return Err(CoreError::invalid_input(
                        "the original local state could not be verified after recovery",
                    ));
                }
                Ok(())
            })();
            match recovery {
                Ok(()) if automatic && has_tracked_local_changes(git)? => {
                    // Local edits overlap the incoming commits: stash them around the
                    // fast-forward exactly like `git pull --autostash` would.
                    let out = git
                        .clone()
                        .args([
                            "merge",
                            "--ff-only",
                            "--autostash",
                            "--no-overwrite-ignore",
                            "--",
                            &incoming,
                        ])
                        .run_checked()
                        .map_err(|_| original)?;
                    autostash_outcome(git, &out.stdout_lossy())
                }
                Ok(()) => Err(original),
                Err(err) => Err(CoreError::invalid_input(format!(
                    "{original}; could not safely restore the checkout from {incoming} to {old}: {err}"
                ))),
            }
        }
    }
}

/// Returns `true` when tracked files carry staged or unstaged edits (untracked files ignored).
fn has_tracked_local_changes(git: &GitCommand) -> CoreResult<bool> {
    Ok(!git
        .clone()
        .read_only()
        .args(["status", "--porcelain", "--untracked-files=no"])
        .run_stdout_string()?
        .trim()
        .is_empty())
}

/// Maps a successful auto-stashing merge or rebase to an outcome, surfacing conflicts left
/// behind while re-applying the stashed edits.
fn autostash_outcome(git: &GitCommand, stdout: &str) -> CoreResult<PullOutcome> {
    let conflicted_files: Vec<String> = git
        .clone()
        .read_only()
        .args(["diff", "--name-only", "--diff-filter=U", "-z"])
        .run_stdout_string()?
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();
    if conflicted_files.is_empty() {
        Ok(PullOutcome::Updated {
            summary: stdout.trim().to_string(),
        })
    } else {
        Ok(PullOutcome::Conflicts { conflicted_files })
    }
}

/// Integrates a diverged upstream without prompting: merges by default (like GitHub Desktop),
/// or rebases when `branch.<name>.rebase` / `pull.rebase` request it. Local edits are
/// auto-stashed around the operation.
fn integrate_diverged_upstream(
    git: &GitCommand,
    dirs: &ResolvedGitDirs,
) -> CoreResult<PullOutcome> {
    let branch = git
        .clone()
        .read_only()
        .args(["symbolic-ref", "--short", "HEAD"])
        .run_stdout_string()?
        .trim()
        .to_owned();
    let upstream = git
        .clone()
        .read_only()
        .args([
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ])
        .run_stdout_string()?
        .trim()
        .to_owned();
    let config_value = |key: &str| -> Option<String> {
        git.clone()
            .read_only()
            .args(["config", "--get", key])
            .run_stdout_string()
            .ok()
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty())
    };
    let rebase = config_value(&format!("branch.{branch}.rebase"))
        .or_else(|| config_value("pull.rebase"))
        .is_some_and(|v| {
            matches!(
                v.as_str(),
                "true" | "yes" | "on" | "1" | "merges" | "m" | "interactive" | "i"
            )
        });
    let cmd = if rebase {
        git.clone().args(["rebase", "--autostash", &upstream])
    } else {
        git.clone().args([
            "merge",
            "--no-edit",
            "--no-ff",
            "--autostash",
            "--no-overwrite-ignore",
            &upstream,
        ])
    };
    match cmd.run_checked() {
        Ok(out) => autostash_outcome(git, &out.stdout_lossy()),
        Err(err) => {
            if let Ok(st) = read_working_tree_status(&dirs.worktree_root)
                && st.has_conflicts
            {
                return Ok(PullOutcome::Conflicts {
                    conflicted_files: st
                        .entries
                        .into_iter()
                        .filter(|e| e.is_conflicted)
                        .map(|e| e.path)
                        .collect(),
                });
            }
            Err(err)
        }
    }
}

fn local_change_fingerprints(git: &GitCommand, base: &str) -> CoreResult<[(u64, u64); 2]> {
    let diff = git.clone().read_only().args([
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--ignore-submodules=none",
    ]);
    let staged = diff
        .clone()
        .args(["--cached", "--raw", "--no-abbrev", "-z", base, "--"])
        .run_stdout_capped(0)?;
    let unstaged = diff
        .args(["--binary", "--full-index", base, "--"])
        .run_stdout_capped(0)?;
    Ok([
        (staged.stdout_fingerprint, staged.stdout_total_bytes),
        (unstaged.stdout_fingerprint, unstaged.stdout_total_bytes),
    ])
}

fn rev_parse_commit(git: &GitCommand, revision: &str) -> CoreResult<String> {
    Ok(git
        .clone()
        .read_only()
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ])
        .run_stdout_string()?
        .trim()
        .to_string())
}

fn checked_push_tip(git: &GitCommand, revision: Option<&str>, head: &str) -> CoreResult<String> {
    let Some(revision) = revision.filter(|value| !value.trim().is_empty()) else {
        return Ok(head.to_owned());
    };
    let oid = rev_parse_commit(git, revision.trim())?;
    if !git
        .clone()
        .args(["merge-base", "--is-ancestor", &oid, head])
        .output()?
        .success()
    {
        return Err(CoreError::invalid_input(
            "push target must be an ancestor of the active branch",
        ));
    }
    Ok(oid)
}

/// Inspects Git config (`branch.<name>.pushRemote`, `remote.pushDefault`, `branch.<name>.remote`),
/// pull upstream, outgoing commits, and remote tracking OID to build a Smart Push Confirmation plan.
#[allow(clippy::too_many_lines)]
pub fn prepare_push_plan(repo_root: &Path, up_to_commit: Option<&str>) -> CoreResult<PushPlan> {
    let dirs = resolve_git_dirs(repo_root)?;
    let status = read_working_tree_status(&dirs.worktree_root)?;
    let local_branch = status.branch.ok_or_else(|| {
        CoreError::invalid_input("cannot push from detached HEAD; checkout a branch first")
    })?;

    let git = GitCommand::in_repo(&dirs.worktree_root).anchored_git_dir(&dirs.git_dir);
    let config = GitConfigSnapshot::load(&git)?;

    // Resolve true push remote following Git's exact precedence:
    // 1. branch.<name>.pushRemote
    // 2. remote.pushDefault
    // 3. branch.<name>.remote
    // 4. first configured remote (preferring `origin`)
    let push_remote = configured_push_remote_from_config(&config, &local_branch)?;

    let pull_upstream = status.upstream.clone();
    let pull_remote = config.get(&format!("branch.{local_branch}.remote"));
    let push_remote_differs_from_pull = pull_remote
        .as_deref()
        .is_some_and(|pr| pr != push_remote.as_str());

    let target_branch = smart_push_target_from_config(
        &config,
        &local_branch,
        &push_remote,
        push_remote_differs_from_pull,
    )?;
    git.clone()
        .read_only()
        .args(["check-ref-format", &format!("refs/heads/{target_branch}")])
        .run_checked()?;
    let tracking_ref = local_tracking_ref_from_config(&config, &push_remote, &target_branch);
    let expected_remote_oid =
        if let Some(oid) = crate::worktree::read_loose_oid(&dirs, &tracking_ref) {
            Some(oid)
        } else {
            let result = git
                .clone()
                .read_only()
                .args(["rev-parse", "--verify", "--end-of-options", &tracking_ref])
                .output()?;
            result
                .success()
                .then(|| result.stdout_lossy().trim().to_owned())
                .filter(|oid| !oid.is_empty())
        };

    let head = match status.head_oid.filter(|oid| !oid.is_empty()) {
        Some(oid) => oid,
        None => rev_parse_commit(&git, "HEAD")?,
    };
    let push_tip = checked_push_tip(&git, up_to_commit, &head)?;

    let range = expected_remote_oid
        .as_deref()
        .map_or_else(|| push_tip.clone(), |oid| format!("{oid}..{push_tip}"));

    let log_out = git
        .clone()
        .read_only()
        .args(["log", "-n50", "--format=%h%x00%s", &range])
        .output()?;
    let outgoing_commits = if log_out.success() {
        log_out
            .stdout_lossy()
            .lines()
            .filter_map(|l| {
                let (sha, msg) = l.split_once('\0')?;
                Some(PushCommitPreview {
                    short_sha: sha.trim().to_string(),
                    summary: msg.trim().to_string(),
                })
            })
            .collect()
    } else {
        Vec::new()
    };

    let behind_remote = if let Some(ref oid) = expected_remote_oid
        && oid != &push_tip
    {
        git.clone()
            .read_only()
            .args(["rev-list", "--count", &format!("{push_tip}..{oid}")])
            .run_stdout_string()
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0)
    } else {
        0
    };

    let is_new_remote_branch = expected_remote_oid.is_none();

    Ok(PushPlan {
        local_branch,
        push_remote,
        target_branch,
        pull_upstream,
        push_remote_differs_from_pull,
        expected_head_oid: Some(head),
        push_tip_oid: push_tip,
        tracking_ref,
        expected_remote_oid,
        outgoing_commits,
        is_new_remote_branch,
        behind_remote,
    })
}

fn configured_push_remote_from_config(
    config: &GitConfigSnapshot,
    branch: &str,
) -> CoreResult<String> {
    config
        .get(&format!("branch.{branch}.pushRemote"))
        .or_else(|| config.get("remote.pushDefault"))
        .or_else(|| config.get(&format!("branch.{branch}.remote")))
        .or_else(|| config.first_configured_remote())
        .ok_or_else(|| CoreError::invalid_input("no Git remote is configured for this repository"))
}

fn smart_push_target_from_config(
    config: &GitConfigSnapshot,
    branch: &str,
    remote: &str,
    triangular: bool,
) -> CoreResult<String> {
    if config.get_bool(&format!("remote.{remote}.mirror")) {
        return Err(CoreError::invalid_input(
            "Smart Push only previews a single branch; this remote is configured as a mirror",
        ));
    }
    let push_specs = config.get_all(&format!("remote.{remote}.push"));
    if !push_specs.is_empty() {
        let source = format!("refs/heads/{branch}");
        if let [spec] = push_specs.as_slice()
            && !spec.starts_with('+')
            && let Some((from, to)) = spec.split_once(':')
            && (from == source || from == branch || from == "HEAD")
            && let Some(name) = to
                .strip_prefix("refs/heads/")
                .or_else(|| (!to.starts_with("refs/")).then_some(to))
                .filter(|name| !name.is_empty() && !name.contains('*'))
        {
            return Ok(name.to_string());
        }
        return Err(CoreError::invalid_input(
            "Smart Push cannot preview this remote's configured push refspecs as a single branch",
        ));
    }
    let upstream = config.get(&format!("branch.{branch}.merge"));
    match config.get("push.default").as_deref().unwrap_or("simple") {
        "current" => Ok(branch.to_owned()),
        "simple" if triangular || upstream.is_none() => Ok(branch.to_owned()),
        "simple"
            if upstream
                .as_deref()
                .and_then(|r| r.strip_prefix("refs/heads/"))
                == Some(branch) =>
        {
            Ok(branch.to_owned())
        }
        "upstream" | "tracking" if !triangular => upstream
            .as_deref()
            .and_then(|r| r.strip_prefix("refs/heads/"))
            .map(str::to_owned)
            .ok_or_else(|| {
                CoreError::invalid_input("push.default=upstream requires a branch upstream")
            }),
        mode => Err(CoreError::invalid_input(format!(
            "Smart Push cannot use push.default={mode} for this branch and remote"
        ))),
    }
}

fn local_tracking_ref_from_config(
    config: &GitConfigSnapshot,
    remote: &str,
    branch: &str,
) -> String {
    let source = format!("refs/heads/{branch}");
    for spec in config.get_all(&format!("remote.{remote}.fetch")) {
        let Some((from, to)) = spec.trim_start_matches('+').split_once(':') else {
            continue;
        };
        if from == source && to.starts_with("refs/") {
            return to.to_owned();
        }
        if let Some((prefix, suffix)) = from.split_once('*')
            && let Some(value) = source
                .strip_prefix(prefix)
                .and_then(|head| head.strip_suffix(suffix))
            && to.starts_with("refs/")
            && to.contains('*')
        {
            return to.replacen('*', value, 1);
        }
    }
    format!("refs/remotes/{remote}/{branch}")
}

/// Executes a push based on [`PushPlan`], supporting:
/// - Pre-flight staleness verification of `HEAD` and tracking ref OID against the reviewed plan
/// - OID-locked `--force-with-lease=refs/heads/<target>:<expected_oid>` + `--force-if-includes`
/// - Push up to a specific commit (`<commit>:refs/heads/<target>`)
/// - Automatic `-u` upstream tracking for newly published branches
/// - Real-time progress streaming & cancellation
#[allow(clippy::too_many_lines)]
pub fn execute_push<F>(
    repo_root: &Path,
    plan: &PushPlan,
    force_with_lease: bool,
    up_to_commit: Option<&str>,
    cancel: Option<&CancellationToken>,
    on_progress: F,
) -> CoreResult<()>
where
    F: Fn(GitProgress) + Send + 'static,
{
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let git = GitCommand::in_repo(&dirs.worktree_root).anchored_git_dir(&dirs.git_dir);

    // Verify that the reviewed Smart Push plan is still fresh before touching the remote.
    let current_branch = git
        .clone()
        .read_only()
        .args(["symbolic-ref", "--short", "HEAD"])
        .output()?;
    if !current_branch.success() || current_branch.stdout_lossy().trim() != plan.local_branch {
        return Err(CoreError::invalid_input(format!(
            "Stale push preview: active branch changed from `{}`. Re-open Smart Push to review before pushing.",
            plan.local_branch
        )));
    }
    let head = rev_parse_commit(&git, "HEAD")?;
    if let Some(ref expected_head) = plan.expected_head_oid
        && head != *expected_head
    {
        return Err(CoreError::invalid_input(
            "Stale push preview: local HEAD changed since Smart Push opened. Re-open Smart Push to review updated commits.",
        ));
    }

    let config = GitConfigSnapshot::load(&git)?;
    if configured_push_remote_from_config(&config, &plan.local_branch)? != plan.push_remote
        || checked_push_tip(&git, up_to_commit, &head)? != plan.push_tip_oid
        || local_tracking_ref_from_config(&config, &plan.push_remote, &plan.target_branch)
            != plan.tracking_ref
        || smart_push_target_from_config(
            &config,
            &plan.local_branch,
            &plan.push_remote,
            plan.push_remote_differs_from_pull,
        )? != plan.target_branch
    {
        return Err(CoreError::invalid_input(
            "Stale push preview: the destination or reviewed commit changed",
        ));
    }
    let current_tracking_oid =
        if let Some(oid) = crate::worktree::read_loose_oid(&dirs, &plan.tracking_ref) {
            Some(oid)
        } else {
            let tracking_out = git
                .clone()
                .read_only()
                .args([
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &plan.tracking_ref,
                ])
                .output()?;
            if tracking_out.success() {
                let s = tracking_out.stdout_lossy().trim().to_string();
                (!s.is_empty()).then_some(s)
            } else {
                None
            }
        };
    if current_tracking_oid != plan.expected_remote_oid {
        return Err(CoreError::invalid_input(format!(
            "Stale push preview: remote tracking ref `{}/{}` changed since Smart Push opened. Re-open Smart Push to review before pushing.",
            plan.push_remote, plan.target_branch
        )));
    }

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .network_timeouts()
        .args([
            "push",
            "--progress",
            "--no-follow-tags",
            "--recurse-submodules=no",
        ]);

    let set_upstream =
        plan.is_new_remote_branch && !plan.push_remote_differs_from_pull && up_to_commit.is_none();
    if set_upstream {
        cmd = cmd.arg("--set-upstream");
    }

    if force_with_lease {
        let lease_arg = if let Some(oid) = &plan.expected_remote_oid {
            format!("--force-with-lease=refs/heads/{}:{oid}", plan.target_branch)
        } else {
            // Protect against racing with someone else creating the branch simultaneously
            format!("--force-with-lease=refs/heads/{}:", plan.target_branch)
        };
        cmd = cmd.arg(lease_arg).arg("--force-if-includes");
    }

    let source_spec = if set_upstream {
        format!("refs/heads/{}", plan.local_branch)
    } else {
        plan.push_tip_oid.clone()
    };
    let refspec = format!("{source_spec}:refs/heads/{}", plan.target_branch);

    cmd.args(["--", &plan.push_remote, &refspec])
        .run_with_progress(cancel, on_progress)?;
    Ok(())
}

/// Creates either a lightweight tag (`message: None`) or an annotated tag (`message: Some(...)`).
pub fn create_tag(
    repo_root: &Path,
    tag_name: &str,
    target_commit: Option<&str>,
    annotation_message: Option<&str>,
) -> CoreResult<()> {
    let name = tag_name.trim();
    if name.is_empty() || name.starts_with('-') {
        return Err(CoreError::invalid_input(
            "tag name cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .arg("tag");
    if let Some(msg) = annotation_message.map(str::trim).filter(|s| !s.is_empty()) {
        cmd = cmd.args(["-a", "-m", msg, "--", name]);
    } else {
        cmd = cmd.args(["--", name]);
    }
    if let Some(target) = target_commit.map(str::trim).filter(|s| !s.is_empty()) {
        if target.starts_with('-') {
            return Err(CoreError::invalid_input(
                "target commit cannot start with '-'",
            ));
        }
        cmd = cmd.arg(target);
    }
    cmd.run_checked()?;
    Ok(())
}

/// Pushes a tag to `remote` (`git push -- <remote> refs/tags/<tag_name>`).
pub fn push_tag(repo_root: &Path, remote: &str, tag_name: &str) -> CoreResult<()> {
    let remote = remote.trim();
    let tag_name = tag_name.trim();
    if remote.is_empty()
        || remote.starts_with('-')
        || tag_name.is_empty()
        || tag_name.starts_with('-')
    {
        return Err(CoreError::invalid_input(
            "remote and tag name cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .network_timeouts()
        .args(["push", "--", remote, &format!("refs/tags/{tag_name}")])
        .run_checked()?;
    Ok(())
}

/// Deletes a tag locally and optionally on `remote`.
pub fn delete_tag(
    repo_root: &Path,
    tag_name: &str,
    delete_on_remote: Option<&str>,
) -> CoreResult<()> {
    let tag_name = tag_name.trim();
    if tag_name.is_empty() || tag_name.starts_with('-') {
        return Err(CoreError::invalid_input(
            "tag name cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["tag", "-d", "--", tag_name])
        .run_checked()?;

    if let Some(remote) = delete_on_remote.map(str::trim).filter(|s| !s.is_empty()) {
        if remote.starts_with('-') {
            return Err(CoreError::invalid_input(
                "remote name cannot start with '-'",
            ));
        }
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .network_timeouts()
            .args([
                "push",
                "--delete",
                "--",
                remote,
                &format!("refs/tags/{tag_name}"),
            ])
            .run_checked()?;
    }
    Ok(())
}

struct GitConfigSnapshot {
    entries: HashMap<String, Vec<Option<String>>>,
    remotes: Vec<String>,
}

impl GitConfigSnapshot {
    fn load(git: &GitCommand) -> CoreResult<Self> {
        let out = git
            .clone()
            .read_only()
            .args(["config", "--list", "--null"])
            .output()?;
        let mut entries: HashMap<String, Vec<Option<String>>> = HashMap::new();
        let mut remotes: Vec<String> = Vec::new();
        if out.success() {
            for record in out.stdout.split(|&b| b == 0).filter(|r| !r.is_empty()) {
                let (key_bytes, val) = match record.iter().position(|&b| b == b'\n') {
                    Some(pos) => (
                        &record[..pos],
                        Some(String::from_utf8_lossy(&record[pos + 1..]).into_owned()),
                    ),
                    None => (record, None),
                };
                let key = normalize_git_config_key(&String::from_utf8_lossy(key_bytes));
                if let Some(rest) = key.strip_prefix("remote.")
                    && let Some((name, var)) = rest.rsplit_once('.')
                    && !name.is_empty()
                    && matches!(var, "url" | "pushurl" | "fetch" | "vcs")
                    && !remotes.iter().any(|r| r == name)
                {
                    remotes.push(name.to_string());
                }
                entries.entry(key).or_default().push(val);
            }
        }
        Ok(Self { entries, remotes })
    }

    fn get(&self, key: &str) -> Option<String> {
        let normalized = normalize_git_config_key(key);
        let values = self.entries.get(&normalized)?;
        let last = values.last()?.as_deref()?;
        let trimmed = last.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }

    fn get_all(&self, key: &str) -> Vec<&str> {
        let normalized = normalize_git_config_key(key);
        self.entries
            .get(&normalized)
            .map_or_default(|vals| vals.iter().filter_map(|v| v.as_deref()).collect())
    }

    fn get_bool(&self, key: &str) -> bool {
        let normalized = normalize_git_config_key(key);
        let Some(values) = self.entries.get(&normalized) else {
            return false;
        };
        let Some(last) = values.last() else {
            return false;
        };
        match last.as_deref() {
            None => true,
            Some(v) => matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "true" | "yes" | "on" | "1"
            ),
        }
    }

    fn first_configured_remote(&self) -> Option<String> {
        if self.remotes.iter().any(|r| r == "origin") {
            Some("origin".to_string())
        } else {
            self.remotes.first().cloned()
        }
    }
}

fn normalize_git_config_key(key: &str) -> String {
    let Some(first_dot) = key.find('.') else {
        return key.to_ascii_lowercase();
    };
    let Some(last_dot) = key.rfind('.') else {
        return key.to_ascii_lowercase();
    };
    if first_dot == last_dot {
        key.to_ascii_lowercase()
    } else {
        format!(
            "{}.{}.{}",
            key[..first_dot].to_ascii_lowercase(),
            &key[first_dot + 1..last_dot],
            key[last_dot + 1..].to_ascii_lowercase()
        )
    }
}

fn parse_track_counts(track: &str) -> (u32, u32) {
    let inner = track.trim().trim_start_matches('[').trim_end_matches(']');
    let mut ahead = 0u32;
    let mut behind = 0u32;
    for part in inner.split(',').map(str::trim) {
        if let Some(n) = part.strip_prefix("ahead ") {
            ahead = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            behind = n.trim().parse().unwrap_or(0);
        }
    }
    (ahead, behind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gitrust_sync_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn setup_repo_with_bare_remote(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = temp_root(tag);
        let bare = root.join("origin.git");
        let work = root.join("work");
        std::fs::create_dir_all(&bare).expect("bare");
        std::fs::create_dir_all(&work).expect("work");

        GitCommand::in_repo(&bare)
            .args(["init", "--bare", "-b", "main"])
            .run_checked()
            .expect("init bare");

        GitCommand::in_repo(&work)
            .args(["init", "-b", "main"])
            .run_checked()
            .expect("init work");
        GitCommand::in_repo(&work)
            .args(["config", "user.email", "test@gitrust.dev"])
            .run_checked()
            .expect("email");
        GitCommand::in_repo(&work)
            .args(["config", "user.name", "GitRust Test"])
            .run_checked()
            .expect("name");
        GitCommand::in_repo(&work)
            .args(["remote", "add", "origin"])
            .arg(&bare)
            .run_checked()
            .expect("add remote");

        std::fs::write(work.join("README.md"), "v1\n").expect("write");
        GitCommand::in_repo(&work)
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&work)
            .args(["commit", "-m", "initial"])
            .run_checked()
            .expect("commit");
        GitCommand::in_repo(&work)
            .args(["push", "-u", "origin", "main"])
            .run_checked()
            .expect("initial push");

        (root, bare, work)
    }

    #[test]
    fn tests_branches_tags_fetch_pull_and_smart_push_with_lease_and_push_up_to() {
        let (root, bare, work) = setup_repo_with_bare_remote("full");

        // Create, rename, checkout with dirty stash, and delete branch
        create_branch(&work, "feat/temp", None, true).expect("create branch");
        rename_branch(&work, "feat/temp", "feat/renamed").expect("rename");

        // Dirty file blocks FailIfDirty, succeeds with StashAndSwitch
        std::fs::write(work.join("wip.txt"), "dirty\n").expect("wip");
        assert!(checkout_branch(&work, "main", CheckoutDirtyStrategy::FailIfDirty).is_err());
        let co = checkout_branch(&work, "main", CheckoutDirtyStrategy::StashAndSwitch)
            .expect("stash and switch");
        assert!(co.stashed);
        delete_branch(&work, "feat/renamed", false, None).expect("delete local branch");

        // Make 2 commits on main and push ONLY up to commit 1!
        std::fs::write(work.join("README.md"), "v2\n").expect("v2");
        GitCommand::in_repo(&work)
            .args(["commit", "-am", "feat: commit two"])
            .run_checked()
            .expect("c2");
        let c2_oid = GitCommand::in_repo(&work)
            .args(["rev-parse", "HEAD"])
            .run_stdout_string()
            .expect("c2 oid")
            .trim()
            .to_string();

        std::fs::write(work.join("README.md"), "v3\n").expect("v3");
        GitCommand::in_repo(&work)
            .args(["commit", "-am", "feat: commit three"])
            .run_checked()
            .expect("c3");

        // Plan push up to c2 -> should list exactly 1 outgoing commit
        let plan = prepare_push_plan(&work, Some(&c2_oid)).expect("prepare push plan");
        assert_eq!(plan.push_remote, "origin");
        assert_eq!(plan.outgoing_commits.len(), 1);
        assert!(plan.expected_remote_oid.is_some());

        execute_push(&work, &plan, true, Some(&c2_oid), None, |_| {}).expect("push up to c2");

        // Verify remote main is now at c2_oid (not c3!)
        let remote_main = GitCommand::in_repo(&bare)
            .args(["rev-parse", "refs/heads/main"])
            .run_stdout_string()
            .expect("remote main")
            .trim()
            .to_string();
        assert_eq!(remote_main, c2_oid);

        // Create, push, list, and delete annotated tag
        create_tag(&work, "v0.2.0", None, Some("Release 0.2.0")).expect("create tag");
        push_tag(&work, "origin", "v0.2.0").expect("push tag");
        let refs = list_branches_and_tags(&work).expect("list refs");
        assert!(
            refs.tags
                .iter()
                .any(|t| t.name == "v0.2.0" && t.is_annotated)
        );
        delete_tag(&work, "v0.2.0", Some("origin")).expect("delete tag");

        // Fetch & pull ff-only cleanly
        let _fetch = fetch_remote(&work, Some("origin"), None, |_| {}).expect("fetch");
        let pull = pull_with_strategy(&work, PullStrategy::FastForwardOnly, None, |_| {})
            .expect("pull ff-only");
        assert_eq!(pull, PullOutcome::UpToDate);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn filters_remote_head_symref_and_never_auto_creates_branches_on_checkout() {
        let (root, _bare, work) = setup_repo_with_bare_remote("symref_guard");

        // Create `refs/remotes/origin/HEAD -> refs/remotes/origin/main` (standard after `git clone`)
        GitCommand::in_repo(&work)
            .args(["remote", "set-head", "origin", "main"])
            .run_checked()
            .expect("set remote head");

        // Also create a remote-only branch `origin/remote-only`
        GitCommand::in_repo(&work)
            .args(["push", "origin", "HEAD:refs/heads/remote-only"])
            .run_checked()
            .expect("push remote-only");
        let _ = fetch_remote(&work, Some("origin"), None, |_| {}).expect("fetch");

        let refs = list_branches_and_tags(&work).expect("list refs");
        assert_eq!(
            refs.local_branches
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            vec!["main"]
        );
        assert!(
            refs.remote_branches
                .iter()
                .all(|b| b.name != "origin" && !b.name.ends_with("/HEAD")),
            "symref origin/HEAD must never leak as a remote branch: {:?}",
            refs.remote_branches
        );
        assert!(refs.remote_branches.iter().any(|b| b.name == "origin/main"));
        assert!(
            refs.remote_branches
                .iter()
                .any(|b| b.name == "origin/remote-only")
        );

        // Attempting to checkout a remote-only branch name must NEVER auto-create a local branch
        assert!(
            checkout_branch(&work, "remote-only", CheckoutDirtyStrategy::FailIfDirty).is_err(),
            "checkout_branch must reject non-existent local branches even when origin/<name> exists"
        );
        assert!(
            checkout_branch(
                &work,
                "origin/remote-only",
                CheckoutDirtyStrategy::FailIfDirty
            )
            .is_err(),
            "checkout_branch must reject remote refs instead of detaching HEAD"
        );
        assert!(checkout_remote_branch(&work, "origin", None).is_err());
        assert!(checkout_remote_branch(&work, "origin/HEAD", None).is_err());

        // Confirm local branches remained untouched (only `main`)
        let refs_after = list_branches_and_tags(&work).expect("list refs after");
        assert_eq!(
            refs_after
                .local_branches
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            vec!["main"]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn execute_push_rejects_stale_plan_when_head_changes() {
        let (root, _bare, work) = setup_repo_with_bare_remote("stale_push");

        std::fs::write(work.join("README.md"), "v2\n").expect("v2");
        GitCommand::in_repo(&work)
            .args(["commit", "-am", "feat: v2"])
            .run_checked()
            .expect("commit v2");

        let plan = prepare_push_plan(&work, None).expect("plan");
        assert!(plan.expected_head_oid.is_some());

        // Move HEAD after preparing the preview plan.
        std::fs::write(work.join("README.md"), "v3\n").expect("v3");
        GitCommand::in_repo(&work)
            .args(["commit", "-am", "feat: v3"])
            .run_checked()
            .expect("commit v3");

        let err = execute_push(&work, &plan, false, None, None, |_| {})
            .expect_err("stale push plan must be rejected");
        assert!(err.to_string().contains("Stale push preview"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn upstream_in_place_fast_forward_and_remote_branch_delete_work() {
        let (root, bare, work) = setup_repo_with_bare_remote("p15_branch_ops");

        // Longest-prefix remote ref splitting handles slashed remote names cleanly.
        let remotes = vec!["team/origin".to_string(), "origin".to_string()];
        assert_eq!(
            split_remote_ref_with_remotes("team/origin/feat/login", &remotes),
            Some(("team/origin", "feat/login"))
        );

        // Create a local branch `topic`, push it, then advance `origin/topic` from another clone.
        create_branch(&work, "topic", None, true).expect("create topic");
        std::fs::write(work.join("topic.txt"), "t1\n").expect("t1");
        GitCommand::in_repo(&work)
            .args(["add", "topic.txt"])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&work)
            .args(["commit", "-m", "feat: topic 1"])
            .run_checked()
            .expect("commit t1");
        push_branch_in_place(&work, "topic", Some("origin"), None, |_| {}).expect("push topic");
        set_branch_upstream(&work, "topic", Some("origin/topic")).expect("set upstream");

        // Switch back to `main` so `topic` is NOT checked out.
        checkout_branch(&work, "main", CheckoutDirtyStrategy::FailIfDirty).expect("back to main");

        // Advance `origin/topic` via a second clone.
        let clone2 = root.join("clone2");
        GitCommand::new(Some(&root))
            .args(["clone", bare.to_str().unwrap(), clone2.to_str().unwrap()])
            .run_checked()
            .expect("clone2");
        GitCommand::in_repo(&clone2)
            .args(["config", "user.name", "Test"])
            .run_checked()
            .expect("name");
        GitCommand::in_repo(&clone2)
            .args(["config", "user.email", "t@e.com"])
            .run_checked()
            .expect("email");
        GitCommand::in_repo(&clone2)
            .args(["checkout", "-b", "topic", "origin/topic"])
            .run_checked()
            .expect("co topic");
        std::fs::write(clone2.join("topic.txt"), "t2\n").expect("t2");
        GitCommand::in_repo(&clone2)
            .args(["commit", "-am", "feat: topic 2"])
            .run_checked()
            .expect("commit t2");
        GitCommand::in_repo(&clone2)
            .args(["push", "origin", "topic"])
            .run_checked()
            .expect("push t2");

        // Fetch in `work` and fast-forward `topic` WITHOUT checking it out!
        fetch_remote(&work, Some("origin"), None, |_| {}).expect("fetch");
        let ff_msg = fast_forward_branch_in_place(&work, "topic").expect("ff in place");
        assert!(ff_msg.contains("Fast-forwarded"));
        let status_after = read_working_tree_status(&work).expect("status");
        assert_eq!(status_after.branch.as_deref(), Some("main"));

        // Delete remote branch and verify upstream_gone after fetch --prune.
        delete_remote_branch(&work, "origin/topic").expect("delete remote branch");
        fetch_remote(&work, Some("origin"), None, |_| {}).expect("fetch prune");
        let refs = list_branches_and_tags(&work).expect("refs");
        let topic_ref = refs
            .local_branches
            .iter()
            .find(|b| b.name == "topic")
            .expect("topic ref");
        assert!(topic_ref.upstream_gone);

        // Unset upstream cleanly.
        set_branch_upstream(&work, "topic", None).expect("unset upstream");
        let refs2 = list_branches_and_tags(&work).expect("refs2");
        let topic_ref2 = refs2
            .local_branches
            .iter()
            .find(|b| b.name == "topic")
            .expect("topic ref2");
        assert!(topic_ref2.upstream.is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wsl_worktree_holder_matches_current_repo_and_flags_other_worktrees() {
        for unc in [
            r"\\wsl.localhost\Ubuntu\home\user\repo",
            r"\\wsl$\Ubuntu\home\user\repo",
            r"\\?\UNC\wsl.localhost\Ubuntu\home\user\repo",
        ] {
            let root = Path::new(unc);
            let wsl = crate::wsl::WslPath::from_windows(root).expect("parse wsl unc");
            assert_eq!(
                worktree_holder_if_elsewhere_wsl(&wsl, root, "/home/user/repo"),
                None,
                "active WSL worktree must not be flagged as elsewhere for {unc}"
            );
            assert_eq!(
                worktree_holder_if_elsewhere_wsl(&wsl, root, "/home/user/repo/"),
                None,
                "trailing slash on active WSL worktree must still match for {unc}"
            );
            assert_eq!(
                worktree_holder_if_elsewhere_wsl(&wsl, root, "/home/user/other-wt"),
                Some(r"\\wsl.localhost\Ubuntu\home\user\other-wt".to_string())
            );
        }
    }

    #[test]
    fn checkout_remote_branch_handles_slashed_remotes_feat_head_and_rejects_flags() {
        let (root, bare, work) = setup_repo_with_bare_remote("checkout_remote_slashed");

        // Add a remote whose name itself contains `/`.
        GitCommand::in_repo(&work)
            .args(["remote", "add", "team/origin", bare.to_str().unwrap()])
            .run_checked()
            .expect("add slashed remote");

        // Push `feat/login` and `feat/HEAD` to bare remote, then delete local copies.
        for br in ["feat/login", "feat/HEAD"] {
            GitCommand::in_repo(&work)
                .args(["checkout", "-b", br])
                .run_checked()
                .expect("create br");
            std::fs::write(work.join("branch.txt"), format!("{br}\n")).expect("write");
            GitCommand::in_repo(&work)
                .args(["add", "branch.txt"])
                .run_checked()
                .expect("add");
            GitCommand::in_repo(&work)
                .args(["commit", "-m", &format!("commit on {br}")])
                .run_checked()
                .expect("commit");
            GitCommand::in_repo(&work)
                .args(["push", "origin", br])
                .run_checked()
                .expect("push");
            GitCommand::in_repo(&work)
                .args(["checkout", "main"])
                .run_checked()
                .expect("back to main");
            GitCommand::in_repo(&work)
                .args(["branch", "-D", br])
                .run_checked()
                .expect("delete local");
        }
        GitCommand::in_repo(&work)
            .args(["fetch", "--all"])
            .run_checked()
            .expect("fetch all");

        // Slashed remote `team/origin/feat/login` must derive local `feat/login` (not `origin/feat/login`).
        let local1 = checkout_remote_branch(&work, "team/origin/feat/login", None)
            .expect("checkout slashed remote branch");
        assert_eq!(local1, "feat/login");
        let cur1 = GitCommand::in_repo(&work)
            .args(["symbolic-ref", "--short", "HEAD"])
            .run_stdout_string()
            .expect("cur1");
        assert_eq!(cur1.trim(), "feat/login");
        let tracked_remote = GitCommand::in_repo(&work)
            .args(["config", "--get", "branch.feat/login.remote"])
            .run_stdout_string()
            .expect("tracked remote");
        assert_eq!(tracked_remote.trim(), "team/origin");

        // Remote branch ending with `/HEAD` (`origin/feat/HEAD`) must NOT be confused with `origin/HEAD`.
        let local2 = checkout_remote_branch(&work, "origin/feat/HEAD", None)
            .expect("checkout origin/feat/HEAD");
        assert_eq!(local2, "feat/HEAD");

        // True remote HEAD symrefs and leading `-` flag injections must be rejected.
        assert!(matches!(
            checkout_remote_branch(&work, "origin/HEAD", None),
            Err(CoreError::InvalidInput { .. })
        ));
        assert!(matches!(
            checkout_remote_branch(&work, "team/origin/HEAD", None),
            Err(CoreError::InvalidInput { .. })
        ));
        assert!(matches!(
            checkout_remote_branch(&work, "--track/main", None),
            Err(CoreError::InvalidInput { .. })
        ));
        assert!(matches!(
            checkout_remote_branch(&work, "origin/main", Some("--orphan")),
            Err(CoreError::InvalidInput { .. })
        ));
        assert!(matches!(
            checkout_branch(&work, "--help", CheckoutDirtyStrategy::FailIfDirty),
            Err(CoreError::InvalidInput { .. })
        ));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_fetch_porcelain_handles_non_ascii_lines_without_panicking() {
        let sample = "\
ö\n\
İ 0000000 1111111 refs/remotes/origin/ignored\n\
🚀 0000000 1111111 refs/remotes/origin/emoji\n\
* 0000000 1111111 refs/remotes/origin/türkçe\n\
+ 1111111 2222222 refs/tags/v1.0.0\n";
        let summary = parse_fetch_porcelain(sample);
        assert_eq!(summary.new_branches, 1);
        assert_eq!(summary.updated_tags, 1);
        assert_eq!(
            summary.changed_refs,
            vec![
                "refs/remotes/origin/türkçe".to_string(),
                "refs/tags/v1.0.0".to_string()
            ]
        );
    }

    #[test]
    fn checkout_remote_branch_with_strategy_handles_clean_dirty_and_validation() {
        let (root, _bare, work) = setup_repo_with_bare_remote("checkout_remote_strategy");

        // Publish two remote-only branches (`rust-rewrite` and `dirty-target`) and drop local copies.
        for br in ["rust-rewrite", "dirty-target"] {
            GitCommand::in_repo(&work)
                .args(["checkout", "-b", br])
                .run_checked()
                .expect("create branch");
            std::fs::write(work.join(format!("{br}.txt")), format!("{br}\n")).expect("write");
            GitCommand::in_repo(&work)
                .args(["add", "."])
                .run_checked()
                .expect("add");
            GitCommand::in_repo(&work)
                .args(["commit", "-m", &format!("feat: {br}")])
                .run_checked()
                .expect("commit");
            GitCommand::in_repo(&work)
                .args(["push", "origin", br])
                .run_checked()
                .expect("push");
            GitCommand::in_repo(&work)
                .args(["checkout", "main"])
                .run_checked()
                .expect("back to main");
            GitCommand::in_repo(&work)
                .args(["branch", "-D", br])
                .run_checked()
                .expect("delete local");
        }
        fetch_remote(&work, Some("origin"), None, |_| {}).expect("fetch");

        // Clean checkout while on `main` creates and tracks local `rust-rewrite`.
        let clean = checkout_remote_branch_with_strategy(
            &work,
            "origin/rust-rewrite",
            None,
            CheckoutDirtyStrategy::FailIfDirty,
        )
        .expect("checkout origin/rust-rewrite");
        assert_eq!(clean.branch, "rust-rewrite");
        assert!(!clean.stashed);
        let head = GitCommand::in_repo(&work)
            .args(["symbolic-ref", "--short", "HEAD"])
            .run_stdout_string()
            .expect("head");
        assert_eq!(head.trim(), "rust-rewrite");

        // Dirty tree blocks `FailIfDirty` without creating the branch, and succeeds with `StashAndSwitch`.
        std::fs::write(work.join("untracked_wip.txt"), "wip\n").expect("write dirty");
        assert!(matches!(
            checkout_remote_branch_with_strategy(
                &work,
                "origin/dirty-target",
                None,
                CheckoutDirtyStrategy::FailIfDirty,
            ),
            Err(CoreError::InvalidInput { .. })
        ));
        // Missing remote ref or already-existing local branch fails BEFORE stashing dirty edits.
        assert!(matches!(
            checkout_remote_branch_with_strategy(
                &work,
                "origin/does-not-exist",
                None,
                CheckoutDirtyStrategy::StashAndSwitch,
            ),
            Err(CoreError::InvalidInput { .. })
        ));
        assert!(matches!(
            checkout_remote_branch_with_strategy(
                &work,
                "origin/main",
                None,
                CheckoutDirtyStrategy::StashAndSwitch,
            ),
            Err(CoreError::InvalidInput { .. })
        ));
        assert!(
            work.join("untracked_wip.txt").exists(),
            "failed pre-checks must never stash working tree changes"
        );

        let stashed = checkout_remote_branch_with_strategy(
            &work,
            "origin/dirty-target",
            None,
            CheckoutDirtyStrategy::StashAndSwitch,
        )
        .expect("stash and switch to remote branch");
        assert_eq!(stashed.branch, "dirty-target");
        assert!(stashed.stashed);
        assert!(!work.join("untracked_wip.txt").exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
