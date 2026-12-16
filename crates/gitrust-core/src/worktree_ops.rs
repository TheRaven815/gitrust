//! First-class Git Worktree lifecycle management, async live health/divergence calculation,
//! and isolated one-click Sync with Main Worktree.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::conflicts::{InProgressOpKind, detect_in_progress_op, detect_in_progress_op_with_dirs};
use crate::error::{CoreError, CoreResult};
use crate::git_cli::{CancellationToken, GitCommand};
use crate::platform::strip_verbatim_prefix;
use crate::runtime::{repo_write_lock, with_repo_write_lock};
use crate::status::{read_local_changes_count, read_working_tree_status};
use crate::worktree::{ResolvedGitDirs, resolve_git_dirs};

/// Rich metadata for a Git worktree discovered via `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct DetailedWorktreeInfo {
    pub path: PathBuf,
    pub name: String,
    pub head_sha: String,
    pub branch: String,
    pub is_detached: bool,
    pub is_main: bool,
    pub is_bare: bool,
    pub is_locked: bool,
    pub lock_reason: Option<String>,
    pub is_prunable: bool,
    pub prunable_reason: Option<String>,
    pub dirty_count: usize,
    pub conflict_count: usize,
    pub in_progress_op: Option<InProgressOpKind>,
    pub ahead_of_main: u32,
    pub behind_main: u32,
}

/// Strategy for synchronizing a linked worktree with the primary worktree's branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorktreeSyncStrategy {
    FastForward,
    RebaseAutostash,
    Merge,
}

/// Sync readiness and recommendation plan computed for a linked worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeSyncPlan {
    pub worktree_path: PathBuf,
    pub worktree_branch: String,
    pub main_branch: String,
    pub remote_main_ref: Option<String>,
    pub ahead_of_main: u32,
    pub behind_main: u32,
    pub remote_main_ahead_of_local_main: u32,
    pub dirty_count: usize,
    pub recommended: WorktreeSyncStrategy,
    pub incoming_commits: Vec<crate::history::CommitRecord>,
    pub merge_conflict_preview: Option<bool>,
    pub remote_incoming_commits: Vec<crate::history::CommitRecord>,
    pub remote_merge_conflict_preview: Option<bool>,
}

/// Outcome of executing a worktree sync operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeSyncOutcome {
    UpToDate,
    Synced {
        strategy: WorktreeSyncStrategy,
        target_ref: String,
    },
    Conflicts {
        target_ref: String,
        conflicted_files: Vec<String>,
    },
}

/// Lists all worktrees belonging to the repository containing `repo_root`, including lock and
/// prune flags from `git worktree list --porcelain`.
pub fn list_worktrees_detailed(repo_root: &Path) -> CoreResult<Vec<DetailedWorktreeInfo>> {
    let mut items = list_worktrees_porcelain_z(repo_root)?;
    read_worktree_metrics(&mut items, None);
    Ok(items)
}

pub fn list_worktrees_porcelain_z(repo_root: &Path) -> CoreResult<Vec<DetailedWorktreeInfo>> {
    let git = GitCommand::in_repo(repo_root)
        .read_only()
        .args(["worktree", "list", "--porcelain"]);
    let stdout = match git.clone().arg("-z").run_checked() {
        Ok(output) => output.stdout,
        Err(CoreError::GitCommandFailed { stderr, .. })
            if stderr.contains("unknown switch") || stderr.contains("unknown option") =>
        {
            git.run_checked()?.stdout
        }
        Err(err) => return Err(err),
    };
    let mut items = if stdout.contains(&0) {
        parse_worktree_fields(stdout.split(|byte| *byte == 0).map(String::from_utf8_lossy))
    } else {
        parse_worktree_porcelain(&String::from_utf8_lossy(&stdout))
    };
    if let Some(wsl) = crate::wsl::for_repo(repo_root) {
        for item in &mut items {
            item.path = wsl.repository_path(&item.path.to_string_lossy());
        }
    }
    Ok(items)
}

pub fn read_worktree_metrics(
    items: &mut [DetailedWorktreeInfo],
    cancel: Option<&CancellationToken>,
) {
    let main_oid = items
        .iter()
        .find(|w| w.is_main && !w.is_bare)
        .map(|w| w.head_sha.clone());
    if items.is_empty() {
        return;
    }
    let worker_count = items.len().min(4);
    let queue = std::sync::Mutex::new(items.iter_mut());
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let queue = &queue;
            let main_oid = main_oid.as_deref();
            scope.spawn(move || {
                while !cancel.is_some_and(CancellationToken::is_cancelled) {
                    let next = queue
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .next();
                    let Some(item) = next else {
                        break;
                    };
                    collect_worktree_metrics(item, main_oid);
                }
            });
        }
    });
}

fn collect_worktree_metrics(item: &mut DetailedWorktreeInfo, main_oid: Option<&str>) {
    if item.is_bare || item.is_prunable || !item.path.exists() {
        return;
    }
    if let Ok((dirty, conflicts)) = read_local_changes_count(&item.path) {
        item.dirty_count = dirty;
        item.conflict_count = conflicts;
    }
    if let Ok(Some(op)) = detect_in_progress_op(&item.path) {
        item.in_progress_op = Some(op.kind);
        if item.conflict_count == 0 {
            item.conflict_count = op.conflicted_files.len();
        }
    }
    if !item.is_main
        && let Some(main_oid) = main_oid
        && main_oid != item.head_sha
        && let Ok((behind, ahead)) = rev_list_left_right(&item.path, main_oid, "HEAD")
    {
        item.behind_main = behind;
        item.ahead_of_main = ahead;
    }
}

/// Parses raw `git worktree list --porcelain` output into [`DetailedWorktreeInfo`] records.
pub fn parse_worktree_porcelain(stdout: &str) -> Vec<DetailedWorktreeInfo> {
    parse_worktree_fields(stdout.lines())
}

#[allow(clippy::too_many_lines)]
fn parse_worktree_fields<T: AsRef<str>>(
    fields: impl IntoIterator<Item = T>,
) -> Vec<DetailedWorktreeInfo> {
    let mut items = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut head_sha = String::new();
    let mut branch = String::new();
    let mut is_detached = false;
    let mut is_bare = false;
    let mut is_locked = false;
    let mut lock_reason: Option<String> = None;
    let mut is_prunable = false;
    let mut prunable_reason: Option<String> = None;

    let flush = |items: &mut Vec<DetailedWorktreeInfo>,
                 path: &mut Option<PathBuf>,
                 head_sha: &mut String,
                 branch: &mut String,
                 is_detached: &mut bool,
                 is_bare: &mut bool,
                 is_locked: &mut bool,
                 lock_reason: &mut Option<String>,
                 is_prunable: &mut bool,
                 prunable_reason: &mut Option<String>| {
        if let Some(wt_path) = path.take() {
            let clean = strip_verbatim_prefix(&wt_path);
            let name = clean
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| clean.display().to_string());
            let is_main = items.is_empty();
            let resolved_branch = if *is_bare {
                "(bare)".to_string()
            } else if branch.is_empty() {
                if *is_detached {
                    format!("HEAD ({})", head_sha.chars().take(7).collect::<String>())
                } else {
                    "HEAD".to_string()
                }
            } else {
                branch.clone()
            };
            items.push(DetailedWorktreeInfo {
                path: clean,
                name,
                head_sha: head_sha.clone(),
                branch: resolved_branch,
                is_detached: *is_detached,
                is_main,
                is_bare: *is_bare,
                is_locked: *is_locked,
                lock_reason: lock_reason.take(),
                is_prunable: *is_prunable,
                prunable_reason: prunable_reason.take(),
                dirty_count: 0,
                conflict_count: 0,
                in_progress_op: None,
                ahead_of_main: 0,
                behind_main: 0,
            });
        }
        head_sha.clear();
        branch.clear();
        *is_detached = false;
        *is_bare = false;
        *is_locked = false;
        *lock_reason = None;
        *is_prunable = false;
        *prunable_reason = None;
    };

    for field in fields {
        let line = field.as_ref();
        if line.is_empty() {
            flush(
                &mut items,
                &mut path,
                &mut head_sha,
                &mut branch,
                &mut is_detached,
                &mut is_bare,
                &mut is_locked,
                &mut lock_reason,
                &mut is_prunable,
                &mut prunable_reason,
            );
            continue;
        }
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if let Some(sha) = line.strip_prefix("HEAD ") {
            head_sha = sha.trim().to_string();
        } else if let Some(br) = line.strip_prefix("branch ") {
            let trimmed = br.trim();
            branch = trimmed
                .strip_prefix("refs/heads/")
                .unwrap_or(trimmed)
                .to_string();
        } else if line.trim() == "detached" {
            is_detached = true;
        } else if line.trim() == "bare" {
            is_bare = true;
        } else if line.trim() == "locked" {
            is_locked = true;
        } else if let Some(reason) = line.strip_prefix("locked ") {
            is_locked = true;
            if !reason.is_empty() {
                lock_reason = Some(reason.to_string());
            }
        } else if line.trim() == "prunable" {
            is_prunable = true;
        } else if let Some(reason) = line.strip_prefix("prunable ") {
            is_prunable = true;
            if !reason.is_empty() {
                prunable_reason = Some(reason.to_string());
            }
        }
    }

    flush(
        &mut items,
        &mut path,
        &mut head_sha,
        &mut branch,
        &mut is_detached,
        &mut is_bare,
        &mut is_locked,
        &mut lock_reason,
        &mut is_prunable,
        &mut prunable_reason,
    );

    items
}

/// Creates a new linked worktree at `target_path`, either checking out an existing branch or
/// creating a new branch from `start_point` (defaults to `HEAD`).
pub fn create_worktree(
    repo_root: &Path,
    target_path: &Path,
    branch: &str,
    create_new_branch: bool,
    start_point: Option<&str>,
) -> CoreResult<PathBuf> {
    let branch_trimmed = branch.trim();
    if branch_trimmed.is_empty() || branch_trimmed.starts_with('-') {
        return Err(CoreError::invalid_input(
            "worktree branch cannot be empty or start with '-'",
        ));
    }
    with_repo_write_lock(repo_root, |dirs| {
        let clean_target = strip_verbatim_prefix(target_path);
        if let Some(parent) = clean_target.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| CoreError::io("creating parent directory for worktree", e))?;
        }

        let mut cmd = dirs.git_command().args(["worktree", "add"]);
        if create_new_branch {
            cmd = cmd
                .args(["-b", branch_trimmed, "--"])
                .path_arg(&clean_target);
            if let Some(sp) = start_point.map(str::trim).filter(|s| !s.is_empty()) {
                if sp.starts_with('-') {
                    return Err(CoreError::invalid_input(
                        "worktree start point cannot start with '-'",
                    ));
                }
                cmd = cmd.arg(sp);
            }
        } else {
            cmd = cmd.arg("--").path_arg(&clean_target).arg(branch_trimmed);
        }
        cmd.run_checked()?;
        Ok(clean_target)
    })
}

/// Locks a linked worktree to protect it from pruning or accidental removal.
pub fn lock_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    reason: Option<&str>,
) -> CoreResult<()> {
    with_repo_write_lock(repo_root, |dirs| {
        let mut cmd = dirs.git_command().args(["worktree", "lock"]);
        if let Some(r) = reason.map(str::trim).filter(|s| !s.is_empty()) {
            cmd = cmd.args(["--reason", r]);
        }
        cmd.arg("--").path_arg(worktree_path).run_checked()?;
        Ok(())
    })
}

/// Unlocks a previously locked linked worktree.
pub fn unlock_worktree(repo_root: &Path, worktree_path: &Path) -> CoreResult<()> {
    with_repo_write_lock(repo_root, |dirs| {
        dirs.git_command()
            .args(["worktree", "unlock", "--"])
            .path_arg(worktree_path)
            .run_checked()?;
        Ok(())
    })
}

/// Prunes stale worktree administrative entries (`git worktree prune`).
pub fn prune_worktrees(repo_root: &Path) -> CoreResult<()> {
    with_repo_write_lock(repo_root, |dirs| {
        dirs.git_command()
            .args(["worktree", "prune"])
            .run_checked()?;
        Ok(())
    })
}

/// Removes a linked worktree and optionally deletes its associated local branch.
pub fn remove_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    force: bool,
    delete_branch: Option<&str>,
) -> CoreResult<()> {
    with_repo_write_lock(repo_root, |dirs| {
        let mut cmd = dirs.git_command().args(["worktree", "remove"]);
        if force {
            cmd = cmd.arg("--force");
        }
        cmd.arg("--").path_arg(worktree_path).run_checked()?;

        if let Some(branch) = delete_branch
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "HEAD" && !s.starts_with("HEAD (") && *s != "(bare)")
        {
            if branch.starts_with('-') {
                return Err(CoreError::invalid_input(
                    "branch name cannot start with '-'",
                ));
            }
            let flag = if force { "-D" } else { "-d" };
            dirs.git_command()
                .args(["branch", flag, "--", branch])
                .run_checked()?;
        }
        Ok(())
    })
}

/// Evaluates divergence between `worktree_path` and the primary worktree's branch (and its
/// remote tracking branch if present) and recommends the cleanest sync strategy.
pub fn plan_sync_with_main_worktree(
    worktree_path: &Path,
    main_repo_root: &Path,
) -> CoreResult<WorktreeSyncPlan> {
    let worktree_dirs = resolve_git_dirs(worktree_path)?;
    let main_dirs = resolve_git_dirs(main_repo_root)?;

    let worktree_branch = GitCommand::in_repo(&worktree_dirs.worktree_root)
        .anchored_git_dir(&worktree_dirs.git_dir)
        .read_only()
        .args(["symbolic-ref", "--short", "HEAD"])
        .run_stdout_string()
        .map_or_else(|_| "HEAD".to_string(), |s| s.trim().to_string());

    let main_branch_sym = GitCommand::in_repo(&main_dirs.worktree_root)
        .anchored_git_dir(&main_dirs.git_dir)
        .read_only()
        .args(["symbolic-ref", "--short", "HEAD"])
        .run_stdout_string()
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let main_is_detached = main_branch_sym.is_none();
    let main_branch = match main_branch_sym {
        Some(branch) => branch,
        None => GitCommand::in_repo(&main_dirs.worktree_root)
            .anchored_git_dir(&main_dirs.git_dir)
            .read_only()
            .args(["rev-parse", "--verify", "HEAD"])
            .run_stdout_string()?
            .trim()
            .to_string(),
    };

    let (behind_main, ahead_of_main) =
        rev_list_left_right(&worktree_dirs.worktree_root, &main_branch, "HEAD")?;

    let remote_main_ref = if main_is_detached {
        None
    } else {
        GitCommand::in_repo(&main_dirs.worktree_root)
            .anchored_git_dir(&main_dirs.git_dir)
            .read_only()
            .args(["rev-parse", "--abbrev-ref", &format!("{main_branch}@{{u}}")])
            .run_stdout_string()
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    let remote_main_ahead_of_local_main = remote_main_ref
        .as_deref()
        .and_then(|remote_ref| {
            rev_list_left_right(&main_dirs.worktree_root, &main_branch, remote_ref).ok()
        })
        .map_or(0, |(_, ahead)| ahead);

    let status = read_working_tree_status(&worktree_dirs.worktree_root)?;
    let dirty_count = status.entries.len();

    let recommended = if ahead_of_main == 0 && dirty_count == 0 {
        WorktreeSyncStrategy::FastForward
    } else if ahead_of_main > 0 && status.upstream.is_none() && worktree_branch != "HEAD" {
        WorktreeSyncStrategy::RebaseAutostash
    } else {
        WorktreeSyncStrategy::Merge
    };
    let (incoming_commits, merge_conflict_preview) =
        preview_sync(&worktree_dirs, &main_branch, &worktree_branch, dirty_count)?;
    let (remote_incoming_commits, remote_merge_conflict_preview) = remote_main_ref
        .as_deref()
        .map(|target| preview_sync(&worktree_dirs, target, &worktree_branch, dirty_count))
        .transpose()?
        .unwrap_or_default();

    Ok(WorktreeSyncPlan {
        worktree_path: strip_verbatim_prefix(worktree_path),
        worktree_branch,
        main_branch,
        remote_main_ref,
        ahead_of_main,
        behind_main,
        remote_main_ahead_of_local_main,
        dirty_count,
        recommended,
        incoming_commits,
        merge_conflict_preview,
        remote_incoming_commits,
        remote_merge_conflict_preview,
    })
}

fn preview_sync(
    dirs: &ResolvedGitDirs,
    target: &str,
    worktree_branch: &str,
    dirty_count: usize,
) -> CoreResult<(Vec<crate::history::CommitRecord>, Option<bool>)> {
    let preview = crate::advanced_git::preview_merge_with_context(
        dirs,
        target,
        Some(worktree_branch),
        Some(dirty_count),
    )?;
    if preview.can_fast_forward || preview.already_up_to_date {
        return Ok((preview.commits_to_merge, Some(false)));
    }
    let git = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only();
    let target_oid = git
        .clone()
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{target}^{{commit}}"),
        ])
        .run_stdout_string()?;
    let out = git
        .args([
            "merge-tree",
            "--write-tree",
            "--name-only",
            "HEAD",
            target_oid.trim(),
        ])
        .output_capped(2048)?;
    let conflicts = match out.exit_code {
        Some(0) => Some(false),
        Some(1) if !out.stdout.is_empty() => Some(true),
        _ => None,
    };
    Ok((preview.commits_to_merge, conflicts))
}

/// Executes a synchronization strictly inside `worktree_path` against `target_ref` (either the
/// local main branch or its remote tracking branch), never mutating the main worktree.
pub fn execute_sync_with_main_worktree(
    worktree_path: &Path,
    target_ref: &str,
    strategy: WorktreeSyncStrategy,
) -> CoreResult<WorktreeSyncOutcome> {
    let target = target_ref.trim();
    if target.is_empty() || target.starts_with('-') {
        return Err(CoreError::invalid_input(
            "sync target ref cannot be empty or start with '-'",
        ));
    }

    let dirs = resolve_git_dirs(worktree_path)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    if detect_in_progress_op_with_dirs(&dirs)?.is_some() {
        return Err(CoreError::invalid_input(
            "finish the current Git operation before syncing worktrees",
        ));
    }
    let (behind, _) = rev_list_left_right(&dirs.worktree_root, target, "HEAD")?;
    if behind == 0 {
        return Ok(WorktreeSyncOutcome::UpToDate);
    }

    let args: Vec<&str> = match strategy {
        WorktreeSyncStrategy::FastForward => vec!["merge", "--ff-only", "--", target],
        WorktreeSyncStrategy::RebaseAutostash => vec!["rebase", "--autostash", target],
        WorktreeSyncStrategy::Merge => vec!["merge", "--no-edit", "--", target],
    };

    let mut command = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["-c", "submodule.recurse=false"])
        .env("GIT_EDITOR", "true");
    if let Ok(branch) = GitCommand::in_repo(&dirs.worktree_root)
        .args(["symbolic-ref", "--short", "HEAD"])
        .run_stdout_string()
    {
        command = command
            .arg("-c")
            .arg(format!("branch.{}.mergeoptions=", branch.trim()));
    }
    let out = command.args(&args).output()?;

    if out.success() {
        return Ok(WorktreeSyncOutcome::Synced {
            strategy,
            target_ref: target.to_string(),
        });
    }

    if let Ok(Some(op)) = detect_in_progress_op(worktree_path)
        && !op.conflicted_files.is_empty()
    {
        return Ok(WorktreeSyncOutcome::Conflicts {
            target_ref: target.to_string(),
            conflicted_files: op.conflicted_files,
        });
    }

    Err(CoreError::GitCommandFailed {
        command: format!("git {}", args.join(" ")),
        exit_code: out.exit_code,
        stderr: out.stderr_lossy().trim().to_string(),
    })
}

fn rev_list_left_right(repo_root: &Path, left: &str, right: &str) -> CoreResult<(u32, u32)> {
    let range = format!("{left}...{right}");
    let out = GitCommand::in_repo(repo_root)
        .args(["rev-list", "--left-right", "--count", &range])
        .run_stdout_string()?;
    let mut parts = out.split_whitespace();
    let left_cnt = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let right_cnt = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    Ok((left_cnt, right_cnt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_worktree_deletes_head_prefixed_branch_and_plan_sync_handles_detached_main() {
        let base = std::env::temp_dir().join(format!("gitrust_wt_ops_81_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let main_repo = base.join("main_repo");
        let wt_head_fix = base.join("wt_head_fix");
        let wt_sync = base.join("wt_sync");
        std::fs::create_dir_all(&main_repo).expect("mkdir main_repo");

        // Use a non-`main` default branch (`trunk`) so detached HEAD cannot accidentally resolve `"main"`.
        GitCommand::in_repo(&main_repo)
            .args(["init", "-b", "trunk"])
            .run_checked()
            .expect("init");
        GitCommand::in_repo(&main_repo)
            .args(["config", "user.email", "test@gitrust.dev"])
            .run_checked()
            .expect("email");
        GitCommand::in_repo(&main_repo)
            .args(["config", "user.name", "GitRust Test"])
            .run_checked()
            .expect("name");
        std::fs::write(main_repo.join("a.txt"), "v1\n").expect("write v1");
        GitCommand::in_repo(&main_repo)
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&main_repo)
            .args(["commit", "-m", "initial"])
            .run_checked()
            .expect("commit");

        // 1. Linked worktree on branch `HEAD-fix` must delete that branch when `remove_worktree` is called.
        GitCommand::in_repo(&main_repo)
            .args(["worktree", "add", "-b", "HEAD-fix"])
            .arg(&wt_head_fix)
            .run_checked()
            .expect("add HEAD-fix worktree");
        remove_worktree(&main_repo, &wt_head_fix, true, Some("HEAD-fix"))
            .expect("remove HEAD-fix worktree and branch");
        let branch_exists = GitCommand::in_repo(&main_repo)
            .args(["show-ref", "--verify", "--quiet", "refs/heads/HEAD-fix"])
            .output()
            .expect("show-ref")
            .success();
        assert!(!branch_exists, "branch `HEAD-fix` must be deleted");

        // 2. `plan_sync_with_main_worktree` must work when main worktree is detached on a repo without `main`.
        GitCommand::in_repo(&main_repo)
            .args(["worktree", "add", "-b", "feature"])
            .arg(&wt_sync)
            .run_checked()
            .expect("add feature worktree");
        std::fs::write(main_repo.join("a.txt"), "v2\n").expect("write v2");
        GitCommand::in_repo(&main_repo)
            .args(["commit", "-am", "advance trunk"])
            .run_checked()
            .expect("commit v2");
        let main_head_oid = GitCommand::in_repo(&main_repo)
            .args(["rev-parse", "HEAD"])
            .run_stdout_string()
            .expect("rev-parse HEAD")
            .trim()
            .to_string();
        GitCommand::in_repo(&main_repo)
            .args(["checkout", "--detach", "HEAD"])
            .run_checked()
            .expect("detach main_repo");

        let plan = plan_sync_with_main_worktree(&wt_sync, &main_repo)
            .expect("plan sync with detached main worktree");
        assert_eq!(plan.main_branch, main_head_oid);
        assert_eq!(plan.behind_main, 1);
        assert_eq!(plan.ahead_of_main, 0);
        assert!(plan.remote_main_ref.is_none());

        let _ = std::fs::remove_dir_all(&base);
    }
}
