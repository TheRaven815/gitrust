//! Branch & Tag lifecycle, `git fetch --prune --porcelain`, Pull Strategy (`--ff-only` / `Merge`
//! / `Rebase --autostash`), and Smart Push planning & execution with fork `pushRemote` detection
//! and OID-locked `--force-with-lease`.

use std::path::Path;

use crate::error::{CoreError, CoreResult};
use crate::git_cli::{CancellationToken, GitCommand, GitProgress};
use crate::runtime::repo_write_lock;
use crate::status::read_working_tree_status;
use crate::worktree::resolve_git_dirs;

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
}

/// Pull reconciliation strategy offered in the Pull Strategy Dialog.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PullStrategy {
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
            .map(str::to_string);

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

/// Switches to an **existing** local `branch_name` with explicit dirty-worktree handling
/// (Fail, Carry, or Stash & Switch). Never auto-creates missing branches (`--no-guess`).
pub fn checkout_branch(
    repo_root: &Path,
    branch_name: &str,
    strategy: CheckoutDirtyStrategy,
) -> CoreResult<CheckoutOutcome> {
    let target = branch_name.trim();
    if target.is_empty() {
        return Err(CoreError::invalid_input("target branch name is empty"));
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

    let status = read_working_tree_status(&dirs.worktree_root)?;
    let is_dirty = !status.entries.is_empty();
    let mut stashed = false;

    if is_dirty {
        match strategy {
            CheckoutDirtyStrategy::FailIfDirty => {
                return Err(CoreError::invalid_input(format!(
                    "working tree has {} uncommitted change(s); stash or carry changes before switching to `{target}`",
                    status.entries.len()
                )));
            }
            CheckoutDirtyStrategy::StashAndSwitch => {
                GitCommand::in_repo(&dirs.worktree_root)
                    .anchored_git_dir(&dirs.git_dir)
                    .allow_magic_pathspecs()
                    .args([
                        "stash",
                        "push",
                        "--include-untracked",
                        "-m",
                        &format!("GitRust auto-stash before switching to {target}"),
                    ])
                    .run_checked()?;
                stashed = true;
            }
            CheckoutDirtyStrategy::CarryChanges => {}
        }
    }

    GitCommand::in_repo(&dirs.worktree_root)
        .args(["checkout", "--no-guess", target])
        .run_checked()?;

    Ok(CheckoutOutcome {
        branch: target.to_string(),
        stashed,
    })
}

/// Checks out a remote tracking branch (e.g., `origin/feature/x`) into a tracking local branch.
pub fn checkout_remote_branch(
    repo_root: &Path,
    remote_ref: &str,
    local_name: Option<&str>,
) -> CoreResult<String> {
    let remote_ref = remote_ref.trim();
    if remote_ref.is_empty() || !remote_ref.contains('/') || remote_ref.ends_with("/HEAD") {
        return Err(CoreError::invalid_input(format!(
            "invalid remote branch reference `{remote_ref}`"
        )));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let derived_local = local_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || {
                remote_ref
                    .split_once('/')
                    .map_or(remote_ref, |(_, b)| b)
                    .to_string()
            },
            str::to_string,
        );

    GitCommand::in_repo(&dirs.worktree_root)
        .args(["checkout", "--track", "-b", &derived_local, remote_ref])
        .run_checked()?;
    Ok(derived_local)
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
    if wt_path.is_empty() {
        return None;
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

    let remote = remote_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| git_config_get(&dirs.worktree_root, &format!("branch.{branch}.pushRemote")))
        .or_else(|| git_config_get(&dirs.worktree_root, "remote.pushDefault"))
        .or_else(|| git_config_get(&dirs.worktree_root, &format!("branch.{branch}.remote")))
        .or_else(|| first_configured_remote(&dirs.worktree_root))
        .ok_or_else(|| {
            CoreError::invalid_input("no Git remote is configured for this repository")
        })?;
    if remote.starts_with('-') {
        return Err(CoreError::invalid_input(
            "remote name cannot start with '-'",
        ));
    }

    let target_branch = git_config_get(&dirs.worktree_root, &format!("branch.{branch}.merge"))
        .map_or_else(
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
    F: Fn(GitProgress) + Send + 'static,
{
    let dirs = resolve_git_dirs(repo_root)?;
    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .network_timeouts()
        .args(["fetch", "--prune", "--porcelain", "--progress"]);
    if let Some(r) = remote.map(str::trim).filter(|s| !s.is_empty()) {
        if r.starts_with('-') {
            return Err(CoreError::invalid_input(
                "remote name cannot start with '-'",
            ));
        }
        cmd = cmd.args(["--", r]);
    } else {
        cmd = cmd.arg("--all");
    }

    let out = cmd.run_with_progress(cancel, on_progress)?;
    Ok(parse_fetch_porcelain(&out.stdout_lossy()))
}

/// Parses stdout emitted by `git fetch --prune --porcelain`.
pub fn parse_fetch_porcelain(stdout: &str) -> FetchSummary {
    let mut summary = FetchSummary::default();
    for line in stdout.lines() {
        if line.len() < 3 {
            continue;
        }
        let flag = line.as_bytes()[0] as char;
        // Format: `<flag> <old-oid> <new-oid> <local-ref>`
        let parts: Vec<&str> = line[1..].split_whitespace().collect();
        let Some(&local_ref) = parts.get(2) else {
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
        .args(["pull", "--progress"]);
    cmd = match strategy {
        PullStrategy::FastForwardOnly => cmd.arg("--ff-only"),
        PullStrategy::Merge => cmd.arg("--no-rebase"),
        PullStrategy::RebaseAutostash => cmd.args(["--rebase", "--autostash"]),
    };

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

/// Inspects Git config (`branch.<name>.pushRemote`, `remote.pushDefault`, `branch.<name>.remote`),
/// pull upstream, outgoing commits, and remote tracking OID to build a Smart Push Confirmation plan.
#[allow(clippy::too_many_lines)]
pub fn prepare_push_plan(repo_root: &Path, up_to_commit: Option<&str>) -> CoreResult<PushPlan> {
    let dirs = resolve_git_dirs(repo_root)?;
    let status = read_working_tree_status(&dirs.worktree_root)?;
    let local_branch = status.branch.ok_or_else(|| {
        CoreError::invalid_input("cannot push from detached HEAD; checkout a branch first")
    })?;

    // Resolve true push remote following Git's exact precedence:
    // 1. branch.<name>.pushRemote
    // 2. remote.pushDefault
    // 3. branch.<name>.remote
    // 4. first configured remote (preferring `origin`)
    let push_remote = git_config_get(
        &dirs.worktree_root,
        &format!("branch.{local_branch}.pushRemote"),
    )
    .or_else(|| git_config_get(&dirs.worktree_root, "remote.pushDefault"))
    .or_else(|| {
        git_config_get(
            &dirs.worktree_root,
            &format!("branch.{local_branch}.remote"),
        )
    })
    .or_else(|| first_configured_remote(&dirs.worktree_root))
    .ok_or_else(|| CoreError::invalid_input("no Git remote is configured for this repository"))?;

    let pull_upstream = status.upstream.clone();
    let pull_remote = pull_upstream
        .as_deref()
        .and_then(|u| u.split_once('/').map(|(r, _)| r.to_string()));
    let push_remote_differs_from_pull = pull_remote
        .as_deref()
        .is_some_and(|pr| pr != push_remote.as_str());

    // Target branch name on push_remote
    let target_branch = if !push_remote_differs_from_pull
        && let Some(merge_ref) =
            git_config_get(&dirs.worktree_root, &format!("branch.{local_branch}.merge"))
    {
        merge_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(&merge_ref)
            .to_string()
    } else {
        local_branch.clone()
    };

    let tracking_ref = format!("refs/remotes/{push_remote}/{target_branch}");
    let oid_out = GitCommand::in_repo(&dirs.worktree_root)
        .args(["rev-parse", "--verify", &tracking_ref])
        .output()?;
    let expected_remote_oid = if oid_out.success() {
        let s = oid_out.stdout_lossy().trim().to_string();
        (!s.is_empty()).then_some(s)
    } else {
        None
    };

    let push_tip = up_to_commit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("HEAD");

    let range = expected_remote_oid
        .as_deref()
        .map_or_else(|| push_tip.to_string(), |oid| format!("{oid}..{push_tip}"));

    let log_out = GitCommand::in_repo(&dirs.worktree_root)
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

    let behind_remote = if let Some(ref oid) = expected_remote_oid {
        GitCommand::in_repo(&dirs.worktree_root)
            .args(["rev-list", "--count", &format!("{push_tip}..{oid}")])
            .run_stdout_string()
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0)
    } else {
        0
    };

    let is_new_remote_branch = expected_remote_oid.is_none();

    let expected_head_oid = status.head_oid.clone().or_else(|| {
        let out = GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .read_only()
            .args(["rev-parse", "--verify", "HEAD"])
            .output()
            .ok()?;
        out.success()
            .then(|| out.stdout_lossy().trim().to_string())
            .filter(|s| !s.is_empty())
    });

    Ok(PushPlan {
        local_branch,
        push_remote,
        target_branch,
        pull_upstream,
        push_remote_differs_from_pull,
        expected_head_oid,
        expected_remote_oid,
        outgoing_commits,
        is_new_remote_branch,
        behind_remote,
    })
}

/// Executes a push based on [`PushPlan`], supporting:
/// - Pre-flight staleness verification of `HEAD` and tracking ref OID against the reviewed plan
/// - OID-locked `--force-with-lease=refs/heads/<target>:<expected_oid>` + `--force-if-includes`
/// - Push up to a specific commit (`<commit>:refs/heads/<target>`)
/// - Automatic `-u` upstream tracking for newly published branches
/// - Real-time progress streaming & cancellation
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

    // Verify that the reviewed Smart Push plan is still fresh before touching the remote.
    let current_branch = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["symbolic-ref", "--short", "HEAD"])
        .output()?;
    if !current_branch.success() || current_branch.stdout_lossy().trim() != plan.local_branch {
        return Err(CoreError::invalid_input(format!(
            "Stale push preview: active branch changed from `{}`. Re-open Smart Push to review before pushing.",
            plan.local_branch
        )));
    }
    if let Some(ref expected_head) = plan.expected_head_oid {
        let head_out = GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .read_only()
            .args(["rev-parse", "--verify", "HEAD"])
            .output()?;
        let current_head = if head_out.success() {
            head_out.stdout_lossy().trim().to_string()
        } else {
            String::new()
        };
        if current_head != *expected_head {
            return Err(CoreError::invalid_input(
                "Stale push preview: local HEAD changed since Smart Push opened. Re-open Smart Push to review updated commits.",
            ));
        }
    }
    let tracking_ref = format!("refs/remotes/{}/{}", plan.push_remote, plan.target_branch);
    let tracking_out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["rev-parse", "--verify", &tracking_ref])
        .output()?;
    let current_tracking_oid = if tracking_out.success() {
        let s = tracking_out.stdout_lossy().trim().to_string();
        (!s.is_empty()).then_some(s)
    } else {
        None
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
        .args(["push", "--progress"]);

    if plan.is_new_remote_branch && !plan.push_remote_differs_from_pull && up_to_commit.is_none() {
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

    let source_spec = up_to_commit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&plan.local_branch);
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

fn git_config_get(repo_root: &Path, key: &str) -> Option<String> {
    let out = GitCommand::in_repo(repo_root)
        .args(["config", "--get", key])
        .output()
        .ok()?;
    if out.success() {
        let val = out.stdout_lossy().trim().to_string();
        (!val.is_empty()).then_some(val)
    } else {
        None
    }
}

fn first_configured_remote(repo_root: &Path) -> Option<String> {
    let out = GitCommand::in_repo(repo_root)
        .arg("remote")
        .run_stdout_string()
        .ok()?;
    let remotes: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if remotes.contains(&"origin") {
        Some("origin".to_string())
    } else {
        remotes.first().map(|s| (*s).to_string())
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
}
