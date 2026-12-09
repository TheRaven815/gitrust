//! Advanced Git operations: Merge strategies & preview, Visual Interactive Rebase
//! (`GIT_SEQUENCE_EDITOR` + message directory), single/multi-commit Cherry-Pick (`-x`, `-m`)
//! & Revert, and Reset (`Soft`/`Mixed`/`Hard`/`Keep`) with affected-file preview.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::conflicts::detect_in_progress_op;
use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::history::{CommitRecord, parse_nul_git_log};
use crate::status::read_working_tree_status;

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
    let source = source_ref.trim();
    if source.is_empty() {
        return Err(CoreError::invalid_input("merge source ref cannot be empty"));
    }

    let target_branch = GitCommand::in_repo(repo_root)
        .args(["symbolic-ref", "--short", "HEAD"])
        .run_stdout_string()
        .map_or_else(|_| "HEAD".to_string(), |s| s.trim().to_string());

    let range = format!("HEAD..{source}");
    let log_out = GitCommand::in_repo(repo_root)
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
        GitCommand::in_repo(repo_root)
            .args(["merge-base", "--is-ancestor", "HEAD", source])
            .output()
            .is_ok_and(|o| o.success())
    };

    let dirty_working_files = read_working_tree_status(repo_root).map_or(0, |st| st.entries.len());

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
    if source.is_empty() {
        return Err(CoreError::invalid_input("merge source ref cannot be empty"));
    }

    let mut cmd = GitCommand::in_repo(repo_root)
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

    let out = cmd.arg(source).output()?;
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

    if let Ok(Some(op)) = detect_in_progress_op(repo_root)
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

/// Loads commits in `base_ref..HEAD` in chronological (oldest-first) order for the Visual
/// Interactive Rebase editor.
pub fn load_interactive_rebase_entries(
    repo_root: &Path,
    base_ref: &str,
) -> CoreResult<Vec<RebasePlanEntry>> {
    let base = base_ref.trim();
    if base.is_empty() {
        return Err(CoreError::invalid_input("rebase base ref cannot be empty"));
    }
    let range = format!("{base}..HEAD");
    let stdout = GitCommand::in_repo(repo_root)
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

/// Builds the Git interactive rebase todo script from [`RebasePlanEntry`] rows.
pub fn build_rebase_todo_script(entries: &[RebasePlanEntry]) -> String {
    let mut out = String::new();
    for entry in entries {
        let kw = entry.action.todo_keyword();
        let single_line = entry.summary.replace(['\r', '\n'], " ");
        let _ = writeln!(out, "{kw} {} {single_line}", entry.sha);
    }
    out
}

/// Runs `git rebase -i <base_ref>` non-interactively using an isolated temporary todo file,
/// message directory, and POSIX helper scripts via `GIT_SEQUENCE_EDITOR` and `GIT_EDITOR`.
pub fn execute_interactive_rebase(
    repo_root: &Path,
    base_ref: &str,
    entries: &[RebasePlanEntry],
) -> CoreResult<AdvancedOpOutcome> {
    let base = base_ref.trim();
    if base.is_empty() {
        return Err(CoreError::invalid_input("rebase base ref cannot be empty"));
    }
    if entries.is_empty() {
        return Ok(AdvancedOpOutcome::UpToDate);
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp_dir =
        std::env::temp_dir().join(format!("gitrust_rebase_{}_{}", std::process::id(), stamp));
    let msg_dir = temp_dir.join("messages");
    std::fs::create_dir_all(&msg_dir)
        .map_err(|e| CoreError::io("creating temporary rebase workspace", e))?;

    let todo_path = temp_dir.join("todo.txt");
    let todo_text = build_rebase_todo_script(entries);
    std::fs::write(&todo_path, todo_text)
        .map_err(|e| CoreError::io("writing rebase todo file", e))?;

    // Queue custom messages in order for every `reword` or `squash` entry.
    let mut msg_idx = 0_usize;
    for entry in entries {
        if matches!(entry.action, RebaseAction::Reword | RebaseAction::Squash) {
            if let Some(ref msg) = entry.new_message {
                let trimmed = msg.trim();
                if !trimmed.is_empty() {
                    std::fs::write(
                        msg_dir.join(format!("{msg_idx}.txt")),
                        format!("{trimmed}\n"),
                    )
                    .map_err(|e| CoreError::io("writing rebase message file", e))?;
                }
            }
            msg_idx += 1;
        }
    }
    std::fs::write(msg_dir.join("index"), "0")
        .map_err(|e| CoreError::io("initializing rebase message counter", e))?;

    let seq_script = temp_dir.join("seq_editor.sh");
    std::fs::write(
        &seq_script,
        "#!/bin/sh\ncp \"$GITRUST_REBASE_TODO\" \"$1\"\n",
    )
    .map_err(|e| CoreError::io("writing sequence editor script", e))?;

    let msg_script = temp_dir.join("msg_editor.sh");
    std::fs::write(
        &msg_script,
        "#!/bin/sh\n\
         if [ -n \"$GITRUST_REBASE_MSG_DIR\" ] && [ -f \"$GITRUST_REBASE_MSG_DIR/index\" ]; then\n\
           idx=$(cat \"$GITRUST_REBASE_MSG_DIR/index\")\n\
           next=$((idx + 1))\n\
           printf '%s' \"$next\" > \"$GITRUST_REBASE_MSG_DIR/index\"\n\
           if [ -f \"$GITRUST_REBASE_MSG_DIR/$idx.txt\" ]; then\n\
             cp \"$GITRUST_REBASE_MSG_DIR/$idx.txt\" \"$1\"\n\
           fi\n\
         fi\n",
    )
    .map_err(|e| CoreError::io("writing message editor script", e))?;

    let seq_editor_cmd = format!("sh '{}'", to_sh_path(&seq_script));
    let msg_editor_cmd = format!("sh '{}'", to_sh_path(&msg_script));

    let out = GitCommand::in_repo(repo_root)
        .env("GIT_SEQUENCE_EDITOR", &seq_editor_cmd)
        .env("GIT_EDITOR", &msg_editor_cmd)
        .env("GITRUST_REBASE_TODO", to_sh_path(&todo_path))
        .env("GITRUST_REBASE_MSG_DIR", to_sh_path(&msg_dir))
        .args(["rebase", "-i", "--autostash", base])
        .output();

    let _ = std::fs::remove_dir_all(&temp_dir);

    let out = out?;
    if out.success() {
        return Ok(AdvancedOpOutcome::Completed {
            summary: format!("Rebased {} commit(s) onto {base}", entries.len()),
        });
    }

    if let Ok(Some(op)) = detect_in_progress_op(repo_root)
        && !op.conflicted_files.is_empty()
    {
        return Ok(AdvancedOpOutcome::Conflicts {
            conflicted_files: op.conflicted_files,
        });
    }

    Err(CoreError::GitCommandFailed {
        command: format!("git rebase -i {base}"),
        exit_code: out.exit_code,
        stderr: out.stderr_lossy().trim().to_string(),
    })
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

    let mut cmd = GitCommand::in_repo(repo_root)
        .env("GIT_EDITOR", "true")
        .arg("cherry-pick");

    if opts.append_origin_x {
        cmd = cmd.arg("-x");
    }
    if let Some(parent) = opts.mainline_parent.filter(|&p| p >= 1) {
        cmd = cmd.args(["-m", &parent.to_string()]);
    }
    for sha in shas {
        cmd = cmd.arg(sha);
    }

    let out = cmd.output()?;
    if out.success() {
        return Ok(AdvancedOpOutcome::Completed {
            summary: format!("Cherry-picked {} commit(s)", shas.len()),
        });
    }

    if let Ok(Some(op)) = detect_in_progress_op(repo_root)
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

    let mut cmd = GitCommand::in_repo(repo_root)
        .env("GIT_EDITOR", "true")
        .args(["revert", "--no-edit"]);

    if let Some(parent) = mainline_parent.filter(|&p| p >= 1) {
        cmd = cmd.args(["-m", &parent.to_string()]);
    }
    for sha in shas {
        cmd = cmd.arg(sha);
    }

    let out = cmd.output()?;
    if out.success() {
        return Ok(AdvancedOpOutcome::Completed {
            summary: format!("Reverted {} commit(s)", shas.len()),
        });
    }

    if let Ok(Some(op)) = detect_in_progress_op(repo_root)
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
    if target.is_empty() {
        return Err(CoreError::invalid_input("reset target cannot be empty"));
    }
    GitCommand::in_repo(repo_root)
        .args(["reset", mode.flag(), target])
        .run_checked()?;
    Ok(())
}

fn to_sh_path(path: &Path) -> String {
    let raw: PathBuf = path.to_path_buf();
    raw.to_string_lossy().replace('\\', "/")
}
