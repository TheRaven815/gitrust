//! Advanced Git operations: Merge strategies & preview, Visual Interactive Rebase
//! (`GIT_SEQUENCE_EDITOR` + message directory), single/multi-commit Cherry-Pick (`-x`, `-m`)
//! & Revert, and Reset (`Soft`/`Mixed`/`Hard`/`Keep`) with affected-file preview.

use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::conflicts::{
    REBASE_MSG_DIR_NAME, cleanup_rebase_msg_dir, detect_in_progress_op_with_dirs,
    rebase_editor_command, shell_quote_path,
};
use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::history::{CommitRecord, parse_nul_git_log};
use crate::runtime::repo_write_lock;
use crate::status::read_working_tree_status;
use crate::worktree::{ResolvedGitDirs, resolve_git_dirs};

/// Merge strategy selected in the Merge dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeMode {
    /// Standard Git merge (fast-forward if possible, otherwise merge commit).
    Default,
    /// Always create a merge commit (`--no-ff`).
    NoFf,
    /// Refuse unless fast-forward is possible (`--ff-only`).
    FfOnly,
    /// Squash all incoming commits into staged working tree changes (`--squash`).
    Squash,
}

/// Preview metadata computed before executing a merge.
#[derive(Debug, Clone)]
pub struct MergePreview {
    pub source_ref: String,
    pub target_branch: String,
    pub commits_to_merge: Vec<CommitRecord>,
    pub can_fast_forward: bool,
    pub already_up_to_date: bool,
    pub dirty_working_files: usize,
}

/// Outcome of executing a merge, cherry-pick, revert, or interactive rebase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvancedOpOutcome {
    Completed { summary: String },
    Conflicts { conflicted_files: Vec<String> },
    UpToDate,
}

/// Per-commit action inside the Visual Interactive Rebase editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RebaseAction {
    Pick,
    Reword,
    Squash,
    Fixup,
    Drop,
}

impl RebaseAction {
    pub const fn todo_keyword(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Reword => "reword",
            Self::Squash => "squash",
            Self::Fixup => "fixup",
            Self::Drop => "drop",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Pick => "Pick",
            Self::Reword => "Reword",
            Self::Squash => "Squash",
            Self::Fixup => "Fixup",
            Self::Drop => "Drop",
        }
    }

    pub const fn next_cycle(self) -> Self {
        match self {
            Self::Pick => Self::Reword,
            Self::Reword => Self::Squash,
            Self::Squash => Self::Fixup,
            Self::Fixup => Self::Drop,
            Self::Drop => Self::Pick,
        }
    }
}

/// Editable row in the Visual Interactive Rebase plan (oldest commit first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebasePlanEntry {
    pub sha: String,
    pub short_sha: String,
    pub summary: String,
    pub author: String,
    pub action: RebaseAction,
    /// Optional replacement commit message used for `Reword` or `Squash`.
    pub new_message: Option<String>,
}

/// Options for single or multi-commit cherry-pick.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CherryPickOptions {
    /// Append `(cherry picked from commit ...)` line (`-x`).
    pub append_origin_x: bool,
    /// Mainline parent number (1-based) when cherry-picking a merge commit (`-m <n>`).
    pub mainline_parent: Option<u32>,
}

/// Git reset mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
    Keep,
}

impl ResetMode {
    pub const fn flag(self) -> &'static str {
        match self {
            Self::Soft => "--soft",
            Self::Mixed => "--mixed",
            Self::Hard => "--hard",
            Self::Keep => "--keep",
        }
    }

    pub const fn is_destructive(self) -> bool {
        matches!(self, Self::Hard | Self::Keep)
    }
}

/// Preview of files affected before running `git reset`.
#[derive(Debug, Clone)]
pub struct ResetPreview {
    pub target_sha: String,
    pub target_summary: String,
    pub commits_moved: usize,
    pub affected_files: Vec<String>,
    pub dirty_working_files: Vec<String>,
}

/// Computes a safe preview of merging `source_ref` into the current `HEAD`.
pub fn preview_merge(repo_root: &Path, source_ref: &str) -> CoreResult<MergePreview> {
    let dirs = resolve_git_dirs(repo_root)?;
    preview_merge_with_context(&dirs, source_ref, None, None)
}

pub(crate) fn preview_merge_with_context(
    dirs: &ResolvedGitDirs,
    source_ref: &str,
    known_target_branch: Option<&str>,
    known_dirty_working_files: Option<usize>,
) -> CoreResult<MergePreview> {
    let source = source_ref.trim();
    if source.is_empty() {
        return Err(CoreError::invalid_input("merge source ref cannot be empty"));
    }

    let git = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only();

    let target_branch = match known_target_branch {
        Some(branch) => branch.to_string(),
        None => git
            .clone()
            .args(["symbolic-ref", "--short", "HEAD"])
            .run_stdout_string()
            .map_or_else(|_| "HEAD".to_string(), |s| s.trim().to_string()),
    };

    let range = format!("HEAD..{source}");
    let log_out = git
        .clone()
        .args([
            "log",
            "--max-count=100",
            "--format=%H%x00%P%x00%an%x00%as%x00%at%x00%D%x00%s%x1e",
            &range,
        ])
        .run_stdout_string()?;
    let commits_to_merge = parse_nul_git_log(&log_out);
    let already_up_to_date = commits_to_merge.is_empty();

    let can_fast_forward = if already_up_to_date {
        true
    } else {
        git.args(["merge-base", "--is-ancestor", "HEAD", source])
            .output()
            .is_ok_and(|o| o.success())
    };

    let dirty_working_files = match known_dirty_working_files {
        Some(count) => count,
        None => read_working_tree_status(&dirs.worktree_root).map_or(0, |st| st.entries.len()),
    };

    Ok(MergePreview {
        source_ref: source.to_string(),
        target_branch,
        commits_to_merge,
        can_fast_forward,
        already_up_to_date,
        dirty_working_files,
    })
}

/// Executes `git merge` with the selected [`MergeMode`].
pub fn execute_merge(
    repo_root: &Path,
    source_ref: &str,
    mode: MergeMode,
    custom_message: Option<&str>,
) -> CoreResult<AdvancedOpOutcome> {
    let source = source_ref.trim();
    if source.is_empty() || source.starts_with('-') {
        return Err(CoreError::invalid_input(
            "merge source ref cannot be empty or start with '-'",
        ));
    }

    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_EDITOR", "true")
        .arg("merge");

    match mode {
        MergeMode::Default => {
            cmd = cmd.arg("--no-edit");
        }
        MergeMode::NoFf => {
            cmd = cmd.args(["--no-ff", "--no-edit"]);
        }
        MergeMode::FfOnly => {
            cmd = cmd.arg("--ff-only");
        }
        MergeMode::Squash => {
            cmd = cmd.arg("--squash");
        }
    }

    if mode != MergeMode::FfOnly
        && mode != MergeMode::Squash
        && let Some(msg) = custom_message.map(str::trim).filter(|s| !s.is_empty())
    {
        cmd = cmd.args(["-m", msg]);
    }

    let out = cmd.args(["--", source]).output()?;
    if out.success() {
        let stdout = out.stdout_lossy();
        if stdout.contains("Already up to date") {
            return Ok(AdvancedOpOutcome::UpToDate);
        }
        let summary = if mode == MergeMode::Squash {
            format!("Squashed {source} into staged changes (ready to commit)")
        } else {
            format!("Merged {source}")
        };
        return Ok(AdvancedOpOutcome::Completed { summary });
    }

    if let Ok(Some(op)) = detect_in_progress_op_with_dirs(&dirs)
        && !op.conflicted_files.is_empty()
    {
        return Ok(AdvancedOpOutcome::Conflicts {
            conflicted_files: op.conflicted_files,
        });
    }

    Err(CoreError::GitCommandFailed {
        command: format!("git merge {source}"),
        exit_code: out.exit_code,
        stderr: out.stderr_lossy().trim().to_string(),
    })
}

/// Preview metadata computed before executing a standard branch rebase.
#[derive(Debug, Clone)]
pub struct RebasePreview {
    pub target_branch: String,
    pub onto_ref: String,
    pub commits_to_replay: Vec<CommitRecord>,
    pub already_up_to_date: bool,
    pub dirty_working_files: usize,
}

/// Resolved interactive rebase plan supporting inclusive commit selection and `--root`.
#[derive(Debug, Clone)]
pub struct InteractiveRebasePlan {
    pub base_ref: String,
    pub is_root: bool,
    pub entries: Vec<RebasePlanEntry>,
}

/// Computes a safe preview of rebasing the current `HEAD` onto `onto_ref`.
pub fn preview_rebase(repo_root: &Path, onto_ref: &str) -> CoreResult<RebasePreview> {
    let onto = onto_ref.trim();
    if onto.is_empty() || onto.starts_with('-') {
        return Err(CoreError::invalid_input(
            "rebase target ref cannot be empty or start with '-'",
        ));
    }

    let target_branch = GitCommand::in_repo(repo_root)
        .args(["symbolic-ref", "--short", "HEAD"])
        .run_stdout_string()
        .map_or_else(|_| "HEAD".to_string(), |s| s.trim().to_string());

    let range = format!("{onto}..HEAD");
    let log_out = GitCommand::in_repo(repo_root)
        .args([
            "log",
            "--reverse",
            "--max-count=200",
            "--format=%H%x00%P%x00%an%x00%as%x00%at%x00%D%x00%s%x1e",
            &range,
        ])
        .run_stdout_string()
        .unwrap_or_default();
    let commits_to_replay = parse_nul_git_log(&log_out);
    let already_up_to_date = GitCommand::in_repo(repo_root)
        .args(["merge-base", "--is-ancestor", onto, "HEAD"])
        .output()
        .is_ok_and(|o| o.success());
    let dirty_working_files = read_working_tree_status(repo_root).map_or(0, |st| st.entries.len());

    Ok(RebasePreview {
        target_branch,
        onto_ref: onto.to_string(),
        commits_to_replay,
        already_up_to_date,
        dirty_working_files,
    })
}

/// Executes a standard branch rebase (`git rebase [--autostash] -- <onto>`).
pub fn execute_rebase(
    repo_root: &Path,
    onto_ref: &str,
    autostash: bool,
) -> CoreResult<AdvancedOpOutcome> {
    let onto = onto_ref.trim();
    if onto.is_empty() || onto.starts_with('-') {
        return Err(CoreError::invalid_input(
            "rebase target ref cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_EDITOR", "true")
        .arg("rebase");
    if autostash {
        cmd = cmd.arg("--autostash");
    }
    let out = cmd.args(["--", onto]).output()?;
    if out.success() {
        let stdout = out.stdout_lossy();
        if stdout.contains("is up to date") {
            return Ok(AdvancedOpOutcome::UpToDate);
        }
        return Ok(AdvancedOpOutcome::Completed {
            summary: format!("Rebased current branch onto {onto}"),
        });
    }
    if let Ok(Some(op)) = detect_in_progress_op_with_dirs(&dirs)
        && (!op.conflicted_files.is_empty() || op.kind.is_rebase())
    {
        return Ok(AdvancedOpOutcome::Conflicts {
            conflicted_files: op.conflicted_files,
        });
    }
    Err(CoreError::GitCommandFailed {
        command: format!("git rebase {onto}"),
        exit_code: out.exit_code,
        stderr: out.stderr_lossy().trim().to_string(),
    })
}

/// Checks out `branch` and rebases it onto `onto_ref` in a single atomic Git command
/// (`git rebase [--autostash] -- <onto_ref> <branch>`).
pub fn checkout_and_rebase(
    repo_root: &Path,
    branch: &str,
    onto_ref: &str,
    autostash: bool,
) -> CoreResult<AdvancedOpOutcome> {
    let br = branch.trim();
    let onto = onto_ref.trim();
    if br.is_empty() || br.starts_with('-') || onto.is_empty() || onto.starts_with('-') {
        return Err(CoreError::invalid_input(
            "branch and onto ref cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_EDITOR", "true")
        .arg("rebase");
    if autostash {
        cmd = cmd.arg("--autostash");
    }
    let out = cmd.args(["--", onto, br]).output()?;
    if out.success() {
        return Ok(AdvancedOpOutcome::Completed {
            summary: format!("Checked out `{br}` and rebased onto `{onto}`"),
        });
    }
    if let Ok(Some(op)) = detect_in_progress_op_with_dirs(&dirs)
        && (!op.conflicted_files.is_empty() || op.kind.is_rebase())
    {
        return Ok(AdvancedOpOutcome::Conflicts {
            conflicted_files: op.conflicted_files,
        });
    }
    Err(CoreError::GitCommandFailed {
        command: format!("git rebase {onto} {br}"),
        exit_code: out.exit_code,
        stderr: out.stderr_lossy().trim().to_string(),
    })
}

/// Resolves an interactive rebase plan starting from `commit_or_base`.
/// When `inclusive == true`, includes `commit_or_base` itself by targeting its parent (`sha^`)
/// or `--root` if `commit_or_base` is a root commit!
pub fn load_interactive_rebase_plan(
    repo_root: &Path,
    commit_or_base: &str,
    inclusive: bool,
) -> CoreResult<InteractiveRebasePlan> {
    let raw = commit_or_base.trim();
    if raw.is_empty() {
        return Err(CoreError::invalid_input("rebase base ref cannot be empty"));
    }
    if raw != "--root" && raw.starts_with('-') {
        return Err(CoreError::invalid_input(
            "rebase base ref cannot start with '-'",
        ));
    }
    if raw == "--root" {
        let stdout = GitCommand::in_repo(repo_root)
            .read_only()
            .args([
                "log",
                "--reverse",
                "--format=%H%x00%P%x00%an%x00%as%x00%at%x00%D%x00%s%x1e",
                "HEAD",
            ])
            .run_stdout_string()?;
        let entries = parse_nul_git_log(&stdout)
            .into_iter()
            .map(|rec| RebasePlanEntry {
                sha: rec.sha,
                short_sha: rec.short_sha,
                summary: rec.summary,
                author: rec.author,
                action: RebaseAction::Pick,
                new_message: None,
            })
            .collect();
        return Ok(InteractiveRebasePlan {
            base_ref: "--root".to_string(),
            is_root: true,
            entries,
        });
    }

    if inclusive {
        // First verify `<raw>` resolves to a real commit so typos/invalid refs never silently
        // fall back to `--root` (rebasing the entire repository history).
        let commit_out = GitCommand::in_repo(repo_root)
            .read_only()
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{raw}^{{commit}}"),
            ])
            .output()?;
        if !commit_out.success() {
            return Err(CoreError::invalid_input(format!(
                "invalid rebase target commit `{raw}`"
            )));
        }
        let commit_oid = commit_out.stdout_lossy().trim().to_string();
        let parents_out = GitCommand::in_repo(repo_root)
            .read_only()
            .args(["rev-list", "--parents", "-n", "1", &commit_oid])
            .run_stdout_string()?;
        let mut parts = parents_out.split_whitespace();
        let _self_oid = parts.next();
        if let Some(first_parent) = parts.next() {
            let entries = load_interactive_rebase_entries(repo_root, first_parent)?;
            return Ok(InteractiveRebasePlan {
                base_ref: first_parent.to_string(),
                is_root: false,
                entries,
            });
        }
        // Confirmed 0-parent root commit — rebase from `--root`!
        return load_interactive_rebase_plan(repo_root, "--root", false);
    }

    let entries = load_interactive_rebase_entries(repo_root, raw)?;
    Ok(InteractiveRebasePlan {
        base_ref: raw.to_string(),
        is_root: false,
        entries,
    })
}

/// Loads commits in `base_ref..HEAD` in chronological (oldest-first) order for the Visual
/// Interactive Rebase editor.
pub fn load_interactive_rebase_entries(
    repo_root: &Path,
    base_ref: &str,
) -> CoreResult<Vec<RebasePlanEntry>> {
    let base = base_ref.trim();
    if base.is_empty() || base.starts_with('-') {
        return Err(CoreError::invalid_input(
            "rebase base ref cannot be empty or start with '-'",
        ));
    }
    let range = format!("{base}..HEAD");
    let stdout = GitCommand::in_repo(repo_root)
        .read_only()
        .args([
            "log",
            "--reverse",
            "--format=%H%x00%P%x00%an%x00%as%x00%at%x00%D%x00%s%x1e",
            &range,
        ])
        .run_stdout_string()?;

    let records = parse_nul_git_log(&stdout);
    Ok(records
        .into_iter()
        .map(|rec| RebasePlanEntry {
            sha: rec.sha,
            short_sha: rec.short_sha,
            summary: rec.summary,
            author: rec.author,
            action: RebaseAction::Pick,
            new_message: None,
        })
        .collect())
}

fn is_valid_rebase_commit_sha(sha: &str) -> bool {
    (7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Builds the Git interactive rebase todo script from [`RebasePlanEntry`] rows.
///
/// Entries with invalid non-hex commit SHAs are omitted as defense-in-depth against todo-script
/// command injection; callers executing a rebase should validate entries via
/// [`execute_interactive_rebase`] first.
pub fn build_rebase_todo_script(entries: &[RebasePlanEntry]) -> String {
    let mut out = String::new();
    for entry in entries {
        if !is_valid_rebase_commit_sha(&entry.sha) {
            continue;
        }
        let kw = entry.action.todo_keyword();
        let single_line = entry.summary.replace(['\r', '\n', '\0'], " ");
        let _ = writeln!(out, "{kw} {} {single_line}", entry.sha);
    }
    out
}

/// Runs `git rebase -i <base_ref>` non-interactively using persistent OID-keyed message files
/// under `<git_dir>/gitrust-rebase-msgs/by-oid/<sha>.txt` so `Reword`/`Squash` messages survive
/// conflict pauses, `rebase --skip`, and app restarts, and are cleaned up only on completion/abort.
#[allow(clippy::too_many_lines)]
pub fn execute_interactive_rebase(
    repo_root: &Path,
    base_ref: &str,
    entries: &[RebasePlanEntry],
) -> CoreResult<AdvancedOpOutcome> {
    let base = base_ref.trim();
    let is_root = base == "--root";
    if base.is_empty() || (!is_root && base.starts_with('-')) {
        return Err(CoreError::invalid_input(
            "rebase base ref cannot be empty or start with '-'",
        ));
    }
    if entries.is_empty() {
        return Ok(AdvancedOpOutcome::UpToDate);
    }

    // Validate every commit SHA (7..=64 ASCII hex chars) up front to prevent todo-script command
    // injection (`\nexec ...`) and path traversal (`../`) in `by-oid/<sha>.txt`, and verify that
    // Squash / Fixup never appear before a retained Pick / Reword commit.
    let mut has_prior_retained = false;
    for entry in entries {
        if !is_valid_rebase_commit_sha(&entry.sha) {
            return Err(CoreError::invalid_input(
                "invalid commit SHA in interactive rebase plan (expected 7..=64 ASCII hex characters)",
            ));
        }
        match entry.action {
            RebaseAction::Pick => {
                has_prior_retained = true;
            }
            RebaseAction::Reword => {
                has_prior_retained = true;
                let has_message = entry
                    .new_message
                    .as_deref()
                    .is_some_and(|m| !m.trim().is_empty());
                if !has_message {
                    return Err(CoreError::invalid_input(format!(
                        "reword action for commit {} requires a non-empty commit message",
                        entry.short_sha
                    )));
                }
            }
            RebaseAction::Squash | RebaseAction::Fixup => {
                if !has_prior_retained {
                    return Err(CoreError::invalid_input(
                        "the first retained commit in an interactive rebase cannot be Squash or Fixup",
                    ));
                }
            }
            RebaseAction::Drop => {}
        }
    }

    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // Prepare persistent `<git_dir>/gitrust-rebase-msgs/by-oid/` directory.
    let msg_dir = dirs.git_dir.join(REBASE_MSG_DIR_NAME);
    cleanup_rebase_msg_dir(&dirs.git_dir);
    let by_oid_dir = msg_dir.join("by-oid");
    std::fs::create_dir_all(&by_oid_dir)
        .map_err(|e| CoreError::io("creating persistent rebase message directory", e))?;

    let todo_path = msg_dir.join("todo.txt");
    let todo_text = build_rebase_todo_script(entries);
    std::fs::write(&todo_path, todo_text)
        .map_err(|e| CoreError::io("writing rebase todo file", e))?;

    let mut needs_custom_editor = false;
    for entry in entries {
        if matches!(entry.action, RebaseAction::Reword | RebaseAction::Squash)
            && let Some(ref msg) = entry.new_message
        {
            let trimmed = msg.trim();
            if !trimmed.is_empty() {
                std::fs::write(
                    by_oid_dir.join(format!("{}.txt", entry.sha)),
                    format!("{trimmed}\n"),
                )
                .map_err(|e| CoreError::io("writing rebase message file", e))?;
                needs_custom_editor = true;
            }
        }
    }

    if needs_custom_editor {
        write_rebase_oid_editor_script(&msg_dir)?;
    }

    let seq_script = msg_dir.join("seq_editor.sh");
    std::fs::write(
        &seq_script,
        format!("#!/bin/sh\ncp {} \"$1\"\n", shell_quote_path(&todo_path)),
    )
    .map_err(|e| CoreError::io("writing sequence editor script", e))?;

    let seq_editor_cmd = format!("sh {}", shell_quote_path(&seq_script));
    let msg_editor_cmd = rebase_editor_command(&dirs.git_dir).unwrap_or_else(|| "true".to_string());

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_SEQUENCE_EDITOR", &seq_editor_cmd)
        .env("GIT_EDITOR", &msg_editor_cmd)
        .args(["rebase", "-i", "--autostash"]);
    if is_root {
        cmd = cmd.arg("--root");
    } else {
        cmd = cmd.arg(base);
    }
    let out = cmd.output()?;

    if out.success() {
        cleanup_rebase_msg_dir(&dirs.git_dir);
        return Ok(AdvancedOpOutcome::Completed {
            summary: format!("Rebased {} commit(s) onto {base}", entries.len()),
        });
    }

    if let Ok(Some(op)) = detect_in_progress_op_with_dirs(&dirs)
        && (!op.conflicted_files.is_empty() || op.kind.is_rebase())
    {
        // Keep `<git_dir>/gitrust-rebase-msgs` intact until continue/skip completes or abort!
        return Ok(AdvancedOpOutcome::Conflicts {
            conflicted_files: op.conflicted_files,
        });
    }

    cleanup_rebase_msg_dir(&dirs.git_dir);
    Err(CoreError::GitCommandFailed {
        command: format!("git rebase -i {base}"),
        exit_code: out.exit_code,
        stderr: out.stderr_lossy().trim().to_string(),
    })
}

/// Writes an OID-matching POSIX `GIT_EDITOR` script that inspects `<git_dir>/rebase-merge/done`
/// in a single `awk` pass, scoping lookup strictly to the active `reword` or contiguous
/// `squash`/`fixup` block so a prior `reword` message can never clobber a subsequent `squash`.
fn write_rebase_oid_editor_script(msg_dir: &Path) -> CoreResult<()> {
    let script_path = msg_dir.join("editor.sh");
    let script = r#"#!/bin/sh
TARGET="$1"
MSG_DIR="$(dirname "$0")"
GIT_DIR="$(dirname "$MSG_DIR")"
DONE_FILE="$GIT_DIR/rebase-merge/done"
if [ -f "$DONE_FILE" ]; then
  OIDS=$(awk '
    /^[ \t]*(#|$)/ { next }
    { cmd[++n] = $1; oid[n] = $2 }
    END {
      if (n == 0) exit
      last = cmd[n]
      if (last == "reword" || last == "r") {
        if (oid[n] != "") print oid[n]
        exit
      }
      if (last == "squash" || last == "s" || last == "fixup" || last == "f") {
        for (i = n; i >= 1; i--) {
          c = cmd[i]
          if (c == "squash" || c == "s") {
            if (oid[i] != "") print oid[i]
          } else if (c == "fixup" || c == "f" || c == "drop" || c == "d") {
            continue
          } else {
            break
          }
        }
      }
    }
  ' "$DONE_FILE")
  MATCH=""
  for OID in $OIDS; do
    if [ -f "$MSG_DIR/by-oid/$OID.txt" ]; then
      MATCH="$MSG_DIR/by-oid/$OID.txt"
      break
    fi
    for cand in "$MSG_DIR/by-oid/${OID}"*.txt; do
      if [ -f "$cand" ]; then
        MATCH="$cand"
        break
      fi
    done
    [ -n "$MATCH" ] && break
  done
  if [ -n "$MATCH" ]; then
    cp "$MATCH" "$TARGET"
  fi
fi
exit 0
"#;
    std::fs::write(&script_path, script)
        .map_err(|e| CoreError::io("writing rebase OID message editor script", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Cherry-picks one or more commits (`shas`) onto the current branch, optionally recording origin
/// (`-x`) and selecting a mainline parent (`-m`) for merge commits.
pub fn execute_cherry_pick(
    repo_root: &Path,
    shas: &[String],
    opts: CherryPickOptions,
) -> CoreResult<AdvancedOpOutcome> {
    if shas.is_empty() {
        return Err(CoreError::invalid_input(
            "at least one commit SHA is required for cherry-pick",
        ));
    }

    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_EDITOR", "true")
        .arg("cherry-pick");

    if opts.append_origin_x {
        cmd = cmd.arg("-x");
    }
    if let Some(parent) = opts.mainline_parent.filter(|&p| p >= 1) {
        cmd = cmd.args(["-m", &parent.to_string()]);
    }
    let mut trimmed_shas: Vec<&str> = Vec::with_capacity(shas.len());
    for sha in shas {
        let trimmed = sha.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            return Err(CoreError::invalid_input(format!(
                "invalid commit SHA `{sha}` for cherry-pick"
            )));
        }
        trimmed_shas.push(trimmed);
    }

    // Guard batch cherry-pick against merge commits in a single `rev-list --no-walk --stdin` call
    // when no explicit mainline `-m` is selected.
    if trimmed_shas.len() > 1 && opts.mainline_parent.is_none() {
        let mut stdin_buf = String::new();
        for sha in &trimmed_shas {
            stdin_buf.push_str(sha);
            stdin_buf.push('\n');
        }
        let parents_out = GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .read_only()
            .args(["rev-list", "--no-walk", "--parents", "--stdin"])
            .stdin_bytes(stdin_buf.into_bytes())
            .output()?;
        if parents_out.success() {
            for line in parents_out.stdout_lossy().lines() {
                let mut parts = line.split_whitespace();
                let Some(oid) = parts.next() else {
                    continue;
                };
                if parts.count() > 1 {
                    return Err(CoreError::invalid_input(format!(
                        "batch cherry-pick includes merge commit `{}` — cherry-pick merge commits individually with a mainline parent (-m)",
                        &oid[..7.min(oid.len())]
                    )));
                }
            }
        }
    }

    for trimmed in trimmed_shas {
        cmd = cmd.arg(trimmed);
    }

    let out = cmd.output()?;
    if out.success() {
        return Ok(AdvancedOpOutcome::Completed {
            summary: format!("Cherry-picked {} commit(s)", shas.len()),
        });
    }

    if let Ok(Some(op)) = detect_in_progress_op_with_dirs(&dirs)
        && !op.conflicted_files.is_empty()
    {
        return Ok(AdvancedOpOutcome::Conflicts {
            conflicted_files: op.conflicted_files,
        });
    }

    Err(CoreError::GitCommandFailed {
        command: format!("git cherry-pick ({} commit(s))", shas.len()),
        exit_code: out.exit_code,
        stderr: out.stderr_lossy().trim().to_string(),
    })
}

/// Reverts one or more commits (`shas`) with `--no-edit`, supporting merge mainline parent `-m`.
pub fn execute_revert(
    repo_root: &Path,
    shas: &[String],
    mainline_parent: Option<u32>,
) -> CoreResult<AdvancedOpOutcome> {
    if shas.is_empty() {
        return Err(CoreError::invalid_input(
            "at least one commit SHA is required for revert",
        ));
    }

    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_EDITOR", "true")
        .args(["revert", "--no-edit"]);

    if let Some(parent) = mainline_parent.filter(|&p| p >= 1) {
        cmd = cmd.args(["-m", &parent.to_string()]);
    }
    for sha in shas {
        let trimmed = sha.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            return Err(CoreError::invalid_input(format!(
                "invalid commit SHA `{sha}` for revert"
            )));
        }
        cmd = cmd.arg(trimmed);
    }

    let out = cmd.output()?;
    if out.success() {
        return Ok(AdvancedOpOutcome::Completed {
            summary: format!("Reverted {} commit(s)", shas.len()),
        });
    }

    if let Ok(Some(op)) = detect_in_progress_op_with_dirs(&dirs)
        && !op.conflicted_files.is_empty()
    {
        return Ok(AdvancedOpOutcome::Conflicts {
            conflicted_files: op.conflicted_files,
        });
    }

    Err(CoreError::GitCommandFailed {
        command: format!("git revert ({} commit(s))", shas.len()),
        exit_code: out.exit_code,
        stderr: out.stderr_lossy().trim().to_string(),
    })
}

/// Computes affected files and dirty working-tree files prior to resetting `HEAD` to `target_sha`.
pub fn preview_reset(repo_root: &Path, target_sha: &str) -> CoreResult<ResetPreview> {
    let target = target_sha.trim();
    if target.is_empty() {
        return Err(CoreError::invalid_input("reset target cannot be empty"));
    }

    let target_summary = GitCommand::in_repo(repo_root)
        .args(["log", "-1", "--format=%s", target])
        .run_stdout_string()
        .map_or_else(|_| target.to_string(), |s| s.trim().to_string());

    let commits_moved = GitCommand::in_repo(repo_root)
        .args(["rev-list", "--count", &format!("{target}..HEAD")])
        .run_stdout_string()
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0);

    let diff_files = GitCommand::in_repo(repo_root)
        .args(["diff", "--name-only", target, "HEAD"])
        .run_stdout_string()
        .map_or_else(
            |_| Vec::new(),
            |s| {
                s.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(ToString::to_string)
                    .collect()
            },
        );

    let dirty_working_files = read_working_tree_status(repo_root).map_or_else(
        |_| Vec::new(),
        |st| st.entries.into_iter().map(|e| e.path).collect(),
    );

    Ok(ResetPreview {
        target_sha: target.to_string(),
        target_summary,
        commits_moved,
        affected_files: diff_files,
        dirty_working_files,
    })
}

/// Executes `git reset <mode> <target_sha>`.
pub fn execute_reset(repo_root: &Path, target_sha: &str, mode: ResetMode) -> CoreResult<()> {
    let target = target_sha.trim();
    if target.is_empty() || target.starts_with('-') {
        return Err(CoreError::invalid_input(
            "reset target cannot be empty or start with '-'",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["reset", mode.flag(), target])
        .run_checked()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conflicts::{
        ConflictResolution, InProgressOpKind, OpRecoveryOutcome, continue_in_progress_op,
        resolve_conflict,
    };

    #[test]
    fn interactive_rebase_rejects_leading_squash_and_preserves_reword_across_conflict() {
        let dir =
            std::env::temp_dir().join(format!("gitrust_rebase_persist_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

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

        std::fs::write(dir.join("file.txt"), "base\n").expect("write base");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "base"])
            .run_checked()
            .expect("commit base");
        let base_sha = GitCommand::in_repo(&dir)
            .args(["rev-parse", "HEAD"])
            .run_stdout_string()
            .expect("base sha")
            .trim()
            .to_string();

        // Commit 1 edits file.txt -> line A
        std::fs::write(dir.join("file.txt"), "v1\n").expect("write v1");
        GitCommand::in_repo(&dir)
            .args(["commit", "-am", "first change"])
            .run_checked()
            .expect("commit 1");

        // Commit 2 edits file.txt -> line B (will conflict if reordered before commit 1!)
        std::fs::write(dir.join("file.txt"), "v2\n").expect("write v2");
        GitCommand::in_repo(&dir)
            .args(["commit", "-am", "second change"])
            .run_checked()
            .expect("commit 2");

        // Commit 3 edits another file and will be Reworded after conflict resolution!
        std::fs::write(dir.join("notes.txt"), "hello\n").expect("write notes");
        GitCommand::in_repo(&dir)
            .args(["add", "notes.txt"])
            .run_checked()
            .expect("add notes");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "old third subject"])
            .run_checked()
            .expect("commit 3");

        let mut entries =
            load_interactive_rebase_entries(&dir, &base_sha).expect("load rebase entries");
        assert_eq!(entries.len(), 3);

        // Leading Squash/Fixup must be rejected upfront.
        let mut invalid = entries.clone();
        invalid[0].action = RebaseAction::Squash;
        assert!(execute_interactive_rebase(&dir, &base_sha, &invalid).is_err());

        // Swap commits 0 and 1 to trigger a real conflict on commit 1, and Reword commit 2.
        entries.swap(0, 1);
        entries[2].action = RebaseAction::Reword;
        entries[2].new_message = Some("rewritten third subject after conflict".to_string());

        let outcome = execute_interactive_rebase(&dir, &base_sha, &entries).expect("start rebase");
        assert!(
            matches!(outcome, AdvancedOpOutcome::Conflicts { .. }),
            "expected conflict when swapping edits: {outcome:?}"
        );

        let dirs = resolve_git_dirs(&dir).expect("dirs");
        assert!(
            dirs.git_dir.join(REBASE_MSG_DIR_NAME).is_dir(),
            "rebase msg dir must survive conflict pause"
        );

        // Resolve conflicts and continue until finished
        let mut guard = 0;
        loop {
            guard += 1;
            assert!(guard < 8, "too many rebase conflict loops");
            resolve_conflict(&dir, "file.txt", &ConflictResolution::AcceptTheirs)
                .expect("resolve file.txt");
            match continue_in_progress_op(&dir, InProgressOpKind::RebaseMerge).expect("continue") {
                OpRecoveryOutcome::Completed => break,
                OpRecoveryOutcome::StillConflicted(_) => {}
            }
        }

        // Verify the Reword message survived the conflict pause and was applied to HEAD!
        let head_msg = GitCommand::in_repo(&dir)
            .args(["log", "-1", "--format=%s"])
            .run_stdout_string()
            .expect("head subject")
            .trim()
            .to_string();
        assert_eq!(head_msg, "rewritten third subject after conflict");

        // And the persistent rebase msg dir must be cleaned up upon completion!
        assert!(!dirs.git_dir.join(REBASE_MSG_DIR_NAME).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn standard_rebase_checkout_and_root_interactive_rebase_work() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("gitrust_p17_rebase_{}_{}", std::process::id(), ts));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        GitCommand::in_repo(&dir)
            .args(["init", "-b", "main"])
            .run_checked()
            .unwrap();
        GitCommand::in_repo(&dir)
            .args(["config", "user.name", "Tester"])
            .run_checked()
            .unwrap();
        GitCommand::in_repo(&dir)
            .args(["config", "user.email", "tester@example.com"])
            .run_checked()
            .unwrap();

        std::fs::write(dir.join("base.txt"), "root\n").unwrap();
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .unwrap();
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "root commit"])
            .run_checked()
            .unwrap();
        let root_sha = GitCommand::in_repo(&dir)
            .args(["rev-parse", "HEAD"])
            .run_stdout_string()
            .unwrap()
            .trim()
            .to_string();

        // Create feature branch with 1 commit, and advance main with 1 commit
        GitCommand::in_repo(&dir)
            .args(["checkout", "-b", "feat"])
            .run_checked()
            .unwrap();
        std::fs::write(dir.join("feat.txt"), "f1\n").unwrap();
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .unwrap();
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "feat work"])
            .run_checked()
            .unwrap();

        GitCommand::in_repo(&dir)
            .args(["checkout", "main"])
            .run_checked()
            .unwrap();
        std::fs::write(dir.join("main.txt"), "m1\n").unwrap();
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .unwrap();
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "main work"])
            .run_checked()
            .unwrap();

        // Checkout & rebase `feat` onto `main`
        let res = checkout_and_rebase(&dir, "feat", "main", false).expect("checkout and rebase");
        assert!(matches!(res, AdvancedOpOutcome::Completed { .. }));
        let cur_br = GitCommand::in_repo(&dir)
            .args(["symbolic-ref", "--short", "HEAD"])
            .run_stdout_string()
            .unwrap();
        assert_eq!(cur_br.trim(), "feat");

        // Preview rebase on already up-to-date branch
        let prev = preview_rebase(&dir, "main").expect("preview");
        assert!(prev.already_up_to_date);
        assert_eq!(prev.commits_to_replay.len(), 1);

        // Inclusive interactive rebase on root commit resolves `--root`!
        let mut plan = load_interactive_rebase_plan(&dir, &root_sha, true).expect("root plan");
        assert!(plan.is_root);
        assert_eq!(plan.base_ref, "--root");
        assert_eq!(plan.entries.len(), 3);
        plan.entries[0].action = RebaseAction::Reword;
        plan.entries[0].new_message = Some("reworded root commit".to_string());
        let root_res =
            execute_interactive_rebase(&dir, &plan.base_ref, &plan.entries).expect("root rebase");
        assert!(matches!(root_res, AdvancedOpOutcome::Completed { .. }));
        let first_subject = GitCommand::in_repo(&dir)
            .args(["log", "--reverse", "--format=%s"])
            .run_stdout_string()
            .unwrap();
        assert_eq!(first_subject.lines().next(), Some("reworded root commit"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interactive_rebase_rejects_malicious_sha_injection_and_path_traversal() {
        let dir =
            std::env::temp_dir().join(format!("gitrust_rebase_sha_sec_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        let make_entry = |sha: &str| RebasePlanEntry {
            sha: sha.to_string(),
            short_sha: "abc1234".to_string(),
            summary: "legit summary".to_string(),
            author: "Tester".to_string(),
            action: RebaseAction::Reword,
            new_message: Some("reworded".to_string()),
        };

        for malicious_sha in [
            "abcdef1\nexec echo pwned",
            "abcdef1\r\nexec echo pwned",
            "../../escaped",
            "..\\..\\escaped",
            "abc123",
            "zzzzzzz",
            "abcdef1 ",
            "-abcdef1",
            "",
        ] {
            let entries = vec![make_entry(malicious_sha)];
            let err = execute_interactive_rebase(&dir, "HEAD~1", &entries)
                .expect_err("malicious SHA must be rejected before touching disk");
            assert!(
                matches!(err, CoreError::InvalidInput { .. }),
                "expected InvalidInput for {malicious_sha:?}, got {err:?}"
            );
            let script = build_rebase_todo_script(&entries);
            assert!(
                !script.contains("exec"),
                "todo script must never contain injected exec for {malicious_sha:?}"
            );
            assert!(script.is_empty());
        }

        // Valid 7-char and 40-char hex SHAs still format cleanly.
        let valid = vec![
            make_entry("0123456"),
            make_entry("0123456789abcdef0123456789abcdef01234567"),
        ];
        let script = build_rebase_todo_script(&valid);
        assert_eq!(script.lines().count(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interactive_rebase_rejects_invalid_ref_empty_reword_and_preserves_reword_then_squash() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("gitrust_rebase_p30_{}_{}", std::process::id(), ts));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        GitCommand::in_repo(&dir)
            .args(["init", "-b", "main"])
            .run_checked()
            .unwrap();
        GitCommand::in_repo(&dir)
            .args(["config", "user.name", "Tester"])
            .run_checked()
            .unwrap();
        GitCommand::in_repo(&dir)
            .args(["config", "user.email", "tester@example.com"])
            .run_checked()
            .unwrap();

        let commit_file = |file: &str, content: &str, msg: &str| -> String {
            std::fs::write(dir.join(file), content).unwrap();
            GitCommand::in_repo(&dir)
                .args(["add", file])
                .run_checked()
                .unwrap();
            GitCommand::in_repo(&dir)
                .args(["commit", "-m", msg])
                .run_checked()
                .unwrap();
            GitCommand::in_repo(&dir)
                .args(["rev-parse", "HEAD"])
                .run_stdout_string()
                .unwrap()
                .trim()
                .to_string()
        };

        let _c1 = commit_file("a.txt", "1\n", "base commit");
        let c2 = commit_file("b.txt", "2\n", "second original");
        let _c3 = commit_file("c.txt", "3\n", "third original");
        let _c4 = commit_file("d.txt", "4\n", "fourth original");

        // 1. Typo / invalid ref with inclusive=true must fail instead of falling back to `--root`.
        assert!(matches!(
            load_interactive_rebase_plan(&dir, "no-such-ref-typo", true),
            Err(CoreError::InvalidInput { .. })
        ));
        assert!(matches!(
            load_interactive_rebase_plan(&dir, "--exec=echo", false),
            Err(CoreError::InvalidInput { .. })
        ));

        // 2. Empty Reword message must be rejected up front.
        let mut bad_plan = load_interactive_rebase_plan(&dir, &c2, true).expect("load plan");
        assert!(!bad_plan.is_root);
        assert_eq!(bad_plan.entries.len(), 3);
        bad_plan.entries[0].action = RebaseAction::Reword;
        bad_plan.entries[0].new_message = Some("   ".to_string());
        assert!(matches!(
            execute_interactive_rebase(&dir, &bad_plan.base_ref, &bad_plan.entries),
            Err(CoreError::InvalidInput { .. })
        ));

        // 3. `reword A` followed by default-message `squash B` must preserve BOTH the reworded
        //    message of A and B's message rather than clobbering B with A's message file.
        let mut plan = load_interactive_rebase_plan(&dir, &c2, true).expect("load plan 2");
        plan.entries[0].action = RebaseAction::Reword;
        plan.entries[0].new_message = Some("reworded A".to_string());
        plan.entries[1].action = RebaseAction::Squash;
        plan.entries[1].new_message = None;
        plan.entries[2].action = RebaseAction::Pick;

        let res = execute_interactive_rebase(&dir, &plan.base_ref, &plan.entries)
            .expect("reword + default squash");
        assert!(matches!(res, AdvancedOpOutcome::Completed { .. }));

        let squashed_msg = GitCommand::in_repo(&dir)
            .args(["log", "-1", "--format=%B", "HEAD~1"])
            .run_stdout_string()
            .expect("squashed commit msg");
        assert!(
            squashed_msg.contains("reworded A") && squashed_msg.contains("third original"),
            "expected combined message containing both reworded A and third original, got:\n{squashed_msg}"
        );

        // 4. `reword` followed by `squash` WITH an explicit message must apply the squash message.
        let new_c2 = GitCommand::in_repo(&dir)
            .args(["rev-parse", "HEAD~1"])
            .run_stdout_string()
            .unwrap()
            .trim()
            .to_string();
        let mut plan2 = load_interactive_rebase_plan(&dir, &new_c2, true).expect("load plan 3");
        assert_eq!(plan2.entries.len(), 2);
        plan2.entries[0].action = RebaseAction::Reword;
        plan2.entries[0].new_message = Some("reworded A2".to_string());
        plan2.entries[1].action = RebaseAction::Squash;
        plan2.entries[1].new_message = Some("custom squash message".to_string());

        let res2 = execute_interactive_rebase(&dir, &plan2.base_ref, &plan2.entries)
            .expect("reword + custom squash");
        assert!(matches!(res2, AdvancedOpOutcome::Completed { .. }));
        let final_msg = GitCommand::in_repo(&dir)
            .args(["log", "-1", "--format=%B", "HEAD"])
            .run_stdout_string()
            .expect("final msg");
        assert_eq!(final_msg.trim(), "custom squash message");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
