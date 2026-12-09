//! Built-in 3-way conflict resolver and interrupted Git operation recovery.
//!
//! Detects in-progress `Merge`, `Rebase`, `Cherry-Pick`, and `Revert` states directly from
//! `<git_dir>` state files (surviving application restarts), reads stage 1 (`Base`), stage 2
//! (`Yours`), and stage 3 (`Theirs`) blobs from the Git index, and provides operation-aware
//! resolution actions including binary and modify/delete conflicts.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::worktree::resolve_git_dirs;

/// Kind of interrupted multi-step Git operation currently active in `<git_dir>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InProgressOpKind {
    Merge,
    RebaseMerge,
    RebaseApply,
    CherryPick,
    Revert,
}

impl InProgressOpKind {
    pub const fn is_rebase(self) -> bool {
        matches!(self, Self::RebaseMerge | Self::RebaseApply)
    }

    pub const fn supports_skip(self) -> bool {
        matches!(
            self,
            Self::RebaseMerge | Self::RebaseApply | Self::CherryPick | Self::Revert
        )
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Merge => "Merge",
            Self::RebaseMerge | Self::RebaseApply => "Rebase",
            Self::CherryPick => "Cherry-Pick",
            Self::Revert => "Revert",
        }
    }

    pub const fn label_tr(self) -> &'static str {
        match self {
            Self::Merge => "Birleştirme (Merge)",
            Self::RebaseMerge | Self::RebaseApply => "Rebase",
            Self::CherryPick => "Cherry-Pick",
            Self::Revert => "Geri Alma (Revert)",
        }
    }
}

/// Persistent snapshot of an in-progress Git operation recovered from `.git` metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InProgressOpState {
    pub kind: InProgressOpKind,
    pub step_current: Option<u32>,
    pub step_total: Option<u32>,
    pub head_label: Option<String>,
    pub incoming_label: Option<String>,
    pub conflicted_files: Vec<String>,
}

/// Classification of a conflicted path based on which index stages (1/2/3) are present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    Content,
    Binary,
    ModifyDelete { deleted_by_theirs: bool },
    AddAdd,
    BothDeleted,
}

/// Full 3-way conflict payload loaded from Git index stages 1, 2, and 3 plus working tree file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct ThreeWayConflict {
    pub path: String,
    pub kind: ConflictKind,
    pub base_label: String,
    pub ours_label: String,
    pub theirs_label: String,
    pub base_content: Option<String>,
    pub ours_content: Option<String>,
    pub theirs_content: Option<String>,
    pub working_content: Option<String>,
    pub has_base_stage: bool,
    pub has_ours_stage: bool,
    pub has_theirs_stage: bool,
    pub is_binary: bool,
}

/// Strategy selected by the user to resolve a single conflicted file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictResolution {
    AcceptOurs,
    AcceptTheirs,
    AcceptBothOursFirst,
    AcceptBothTheirsFirst,
    CustomContent(String),
    DeleteFile,
}

/// Outcome of continuing or skipping an interrupted operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpRecoveryOutcome {
    Completed,
    StillConflicted(InProgressOpState),
}

/// Inspects `<git_dir>` metadata files and unmerged index entries to detect an active
/// Merge, Rebase, Cherry-Pick, or Revert operation.
pub fn detect_in_progress_op(repo_root: &Path) -> CoreResult<Option<InProgressOpState>> {
    let dirs = resolve_git_dirs(repo_root)?;
    let git_dir = &dirs.git_dir;

    let kind = if git_dir.join("rebase-merge").is_dir() {
        Some(InProgressOpKind::RebaseMerge)
    } else if git_dir.join("rebase-apply").is_dir() {
        Some(InProgressOpKind::RebaseApply)
    } else if git_dir.join("MERGE_HEAD").is_file() {
        Some(InProgressOpKind::Merge)
    } else if git_dir.join("CHERRY_PICK_HEAD").is_file() {
        Some(InProgressOpKind::CherryPick)
    } else if git_dir.join("REVERT_HEAD").is_file() {
        Some(InProgressOpKind::Revert)
    } else {
        None
    };

    let Some(kind) = kind else {
        return Ok(None);
    };

    let (step_current, step_total, head_label, incoming_label) = match kind {
        InProgressOpKind::RebaseMerge => {
            let dir = git_dir.join("rebase-merge");
            let current = read_u32_file(&dir.join("msgnum"));
            let total = read_u32_file(&dir.join("end"));
            let head = read_trimmed_file(&dir.join("head-name"))
                .map(|s| s.strip_prefix("refs/heads/").unwrap_or(&s).to_string());
            let onto =
                read_trimmed_file(&dir.join("onto")).map(|s| s.chars().take(7).collect::<String>());
            (current, total, head, onto)
        }
        InProgressOpKind::RebaseApply => {
            let dir = git_dir.join("rebase-apply");
            let current = read_u32_file(&dir.join("next"));
            let total = read_u32_file(&dir.join("last"));
            let head = read_trimmed_file(&dir.join("head-name"))
                .map(|s| s.strip_prefix("refs/heads/").unwrap_or(&s).to_string());
            (current, total, head, None)
        }
        InProgressOpKind::Merge => {
            let incoming = read_trimmed_file(&git_dir.join("MERGE_HEAD"))
                .map(|s| s.chars().take(7).collect::<String>());
            (None, None, current_head_short(repo_root), incoming)
        }
        InProgressOpKind::CherryPick => {
            let incoming = read_trimmed_file(&git_dir.join("CHERRY_PICK_HEAD"))
                .map(|s| s.chars().take(7).collect::<String>());
            let (cur, tot) = sequencer_step_counts(git_dir);
            (cur, tot, current_head_short(repo_root), incoming)
        }
        InProgressOpKind::Revert => {
            let incoming = read_trimmed_file(&git_dir.join("REVERT_HEAD"))
                .map(|s| s.chars().take(7).collect::<String>());
            let (cur, tot) = sequencer_step_counts(git_dir);
            (cur, tot, current_head_short(repo_root), incoming)
        }
    };

    let conflicted_files = list_conflicted_files(repo_root)?;

    Ok(Some(InProgressOpState {
        kind,
        step_current,
        step_total,
        head_label,
        incoming_label,
        conflicted_files,
    }))
}

/// Lists all currently unmerged (conflicted) paths in the Git index.
pub fn list_conflicted_files(repo_root: &Path) -> CoreResult<Vec<String>> {
    let out = GitCommand::in_repo(repo_root)
        .args(["diff", "--name-only", "--diff-filter=U", "-z"])
        .output()?;
    if !out.success() {
        return Ok(Vec::new());
    }
    let mut files: Vec<String> = out
        .stdout
        .split(|&b| b == 0)
        .filter(|slice| !slice.is_empty())
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// Loads stage 1 (`Base`), stage 2 (`Yours`), stage 3 (`Theirs`), and working-tree content for a
/// conflicted path, assigning operation-aware labels.
pub fn load_three_way_conflict(
    repo_root: &Path,
    rel_path: &str,
    op_kind: Option<InProgressOpKind>,
) -> CoreResult<ThreeWayConflict> {
    let base_bytes = read_index_stage_bytes(repo_root, 1, rel_path)?;
    let ours_bytes = read_index_stage_bytes(repo_root, 2, rel_path)?;
    let theirs_bytes = read_index_stage_bytes(repo_root, 3, rel_path)?;

    let full_path = repo_root.join(rel_path);
    let working_bytes = std::fs::read(&full_path).ok();

    let is_binary = [&base_bytes, &ours_bytes, &theirs_bytes, &working_bytes]
        .iter()
        .filter_map(|opt| opt.as_deref())
        .any(looks_binary);

    let has_base_stage = base_bytes.is_some();
    let has_ours_stage = ours_bytes.is_some();
    let has_theirs_stage = theirs_bytes.is_some();

    let kind = if is_binary {
        ConflictKind::Binary
    } else if !has_ours_stage && !has_theirs_stage {
        ConflictKind::BothDeleted
    } else if has_ours_stage && !has_theirs_stage {
        ConflictKind::ModifyDelete {
            deleted_by_theirs: true,
        }
    } else if !has_ours_stage && has_theirs_stage {
        ConflictKind::ModifyDelete {
            deleted_by_theirs: false,
        }
    } else if !has_base_stage {
        ConflictKind::AddAdd
    } else {
        ConflictKind::Content
    };

    let (base_label, ours_label, theirs_label) = match op_kind {
        Some(InProgressOpKind::RebaseMerge | InProgressOpKind::RebaseApply) => (
            "Base (Common Ancestor)".to_string(),
            "Target / Onto (Stage 2)".to_string(),
            "Replayed Commit (Stage 3)".to_string(),
        ),
        Some(InProgressOpKind::CherryPick) => (
            "Picked Parent (Base)".to_string(),
            "Current Branch (Yours)".to_string(),
            "Cherry-Picked Commit (Theirs)".to_string(),
        ),
        Some(InProgressOpKind::Revert) => (
            "Reverted Commit (Base)".to_string(),
            "Current Branch (Yours)".to_string(),
            "Revert Target (Theirs)".to_string(),
        ),
        _ => (
            "Common Ancestor (Base)".to_string(),
            "Current Branch (Yours)".to_string(),
            "Incoming Branch (Theirs)".to_string(),
        ),
    };

    let to_text = |bytes: Option<Vec<u8>>| {
        if is_binary {
            None
        } else {
            bytes.map(|b| String::from_utf8_lossy(&b).into_owned())
        }
    };

    Ok(ThreeWayConflict {
        path: rel_path.to_string(),
        kind,
        base_label,
        ours_label,
        theirs_label,
        base_content: to_text(base_bytes),
        ours_content: to_text(ours_bytes),
        theirs_content: to_text(theirs_bytes),
        working_content: to_text(working_bytes),
        has_base_stage,
        has_ours_stage,
        has_theirs_stage,
        is_binary,
    })
}

/// Applies the selected resolution strategy to `rel_path` and marks it resolved in the Git index.
pub fn resolve_conflict(
    repo_root: &Path,
    rel_path: &str,
    resolution: &ConflictResolution,
) -> CoreResult<()> {
    let full_path = repo_root.join(rel_path);
    match resolution {
        ConflictResolution::DeleteFile => {
            let _ = std::fs::remove_file(&full_path);
            GitCommand::in_repo(repo_root)
                .args(["rm", "-f", "--", rel_path])
                .run_checked()?;
            return Ok(());
        }
        ConflictResolution::AcceptOurs => {
            if let Some(bytes) = read_index_stage_bytes(repo_root, 2, rel_path)? {
                write_file_ensuring_parent(&full_path, &bytes)?;
                GitCommand::in_repo(repo_root)
                    .args(["add", "--", rel_path])
                    .run_checked()?;
            } else {
                // Deleted on our side
                let _ = std::fs::remove_file(&full_path);
                GitCommand::in_repo(repo_root)
                    .args(["rm", "-f", "--", rel_path])
                    .run_checked()?;
            }
            return Ok(());
        }
        ConflictResolution::AcceptTheirs => {
            if let Some(bytes) = read_index_stage_bytes(repo_root, 3, rel_path)? {
                write_file_ensuring_parent(&full_path, &bytes)?;
                GitCommand::in_repo(repo_root)
                    .args(["add", "--", rel_path])
                    .run_checked()?;
            } else {
                // Deleted on their side
                let _ = std::fs::remove_file(&full_path);
                GitCommand::in_repo(repo_root)
                    .args(["rm", "-f", "--", rel_path])
                    .run_checked()?;
            }
            return Ok(());
        }
        ConflictResolution::AcceptBothOursFirst => {
            let ours = read_index_stage_bytes(repo_root, 2, rel_path)?
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            let theirs = read_index_stage_bytes(repo_root, 3, rel_path)?
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            let merged = combine_two_sides(&ours, &theirs);
            write_file_ensuring_parent(&full_path, merged.as_bytes())?;
        }
        ConflictResolution::AcceptBothTheirsFirst => {
            let ours = read_index_stage_bytes(repo_root, 2, rel_path)?
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            let theirs = read_index_stage_bytes(repo_root, 3, rel_path)?
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            let merged = combine_two_sides(&theirs, &ours);
            write_file_ensuring_parent(&full_path, merged.as_bytes())?;
        }
        ConflictResolution::CustomContent(content) => {
            write_file_ensuring_parent(&full_path, content.as_bytes())?;
        }
    }

    GitCommand::in_repo(repo_root)
        .args(["add", "--", rel_path])
        .run_checked()?;
    Ok(())
}

/// Continues an in-progress Merge, Rebase, Cherry-Pick, or Revert operation.
///
/// Uses `GIT_EDITOR=true` so non-interactive continuation never stalls waiting for a terminal editor.
pub fn continue_in_progress_op(
    repo_root: &Path,
    kind: InProgressOpKind,
) -> CoreResult<OpRecoveryOutcome> {
    let args: &[&str] = match kind {
        InProgressOpKind::Merge => &["merge", "--continue"],
        InProgressOpKind::RebaseMerge | InProgressOpKind::RebaseApply => &["rebase", "--continue"],
        InProgressOpKind::CherryPick => &["cherry-pick", "--continue"],
        InProgressOpKind::Revert => &["revert", "--continue"],
    };

    let out = GitCommand::in_repo(repo_root)
        .env("GIT_EDITOR", "true")
        .args(args)
        .output()?;

    if out.success() {
        if let Some(next_state) = detect_in_progress_op(repo_root)? {
            return Ok(OpRecoveryOutcome::StillConflicted(next_state));
        }
        return Ok(OpRecoveryOutcome::Completed);
    }

    if let Some(state) = detect_in_progress_op(repo_root)?
        && !state.conflicted_files.is_empty()
    {
        return Ok(OpRecoveryOutcome::StillConflicted(state));
    }

    Err(CoreError::GitCommandFailed {
        command: format!("git {}", args.join(" ")),
        exit_code: out.exit_code,
        stderr: out.stderr_lossy().trim().to_string(),
    })
}

/// Skips the current conflicting commit during Rebase, Cherry-Pick, or Revert.
pub fn skip_in_progress_op(
    repo_root: &Path,
    kind: InProgressOpKind,
) -> CoreResult<OpRecoveryOutcome> {
    let args: &[&str] = match kind {
        InProgressOpKind::RebaseMerge | InProgressOpKind::RebaseApply => &["rebase", "--skip"],
        InProgressOpKind::CherryPick => &["cherry-pick", "--skip"],
        InProgressOpKind::Revert => &["revert", "--skip"],
        InProgressOpKind::Merge => {
            return Err(CoreError::invalid_input(
                "skip is not supported during a merge operation",
            ));
        }
    };

    let out = GitCommand::in_repo(repo_root)
        .env("GIT_EDITOR", "true")
        .args(args)
        .output()?;

    if out.success() {
        if let Some(next_state) = detect_in_progress_op(repo_root)? {
            return Ok(OpRecoveryOutcome::StillConflicted(next_state));
        }
        return Ok(OpRecoveryOutcome::Completed);
    }

    if let Some(state) = detect_in_progress_op(repo_root)?
        && !state.conflicted_files.is_empty()
    {
        return Ok(OpRecoveryOutcome::StillConflicted(state));
    }

    Err(CoreError::GitCommandFailed {
        command: format!("git {}", args.join(" ")),
        exit_code: out.exit_code,
        stderr: out.stderr_lossy().trim().to_string(),
    })
}

/// Aborts an in-progress Merge, Rebase, Cherry-Pick, or Revert operation and restores the tree.
pub fn abort_in_progress_op(repo_root: &Path, kind: InProgressOpKind) -> CoreResult<()> {
    let args: &[&str] = match kind {
        InProgressOpKind::Merge => &["merge", "--abort"],
        InProgressOpKind::RebaseMerge | InProgressOpKind::RebaseApply => &["rebase", "--abort"],
        InProgressOpKind::CherryPick => &["cherry-pick", "--abort"],
        InProgressOpKind::Revert => &["revert", "--abort"],
    };
    GitCommand::in_repo(repo_root).args(args).run_checked()?;
    Ok(())
}

fn read_index_stage_bytes(
    repo_root: &Path,
    stage: u8,
    rel_path: &str,
) -> CoreResult<Option<Vec<u8>>> {
    let spec = format!(":{stage}:{rel_path}");
    let out = GitCommand::in_repo(repo_root)
        .args(["show", &spec])
        .output()?;
    if out.success() {
        Ok(Some(out.stdout))
    } else {
        Ok(None)
    }
}

fn looks_binary(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(8_000)];
    sample.contains(&0)
}

fn combine_two_sides(first: &str, second: &str) -> String {
    if first.is_empty() {
        return second.to_string();
    }
    if second.is_empty() {
        return first.to_string();
    }
    if first.ends_with('\n') {
        format!("{first}{second}")
    } else {
        format!("{first}\n{second}")
    }
}

fn write_file_ensuring_parent(path: &Path, bytes: &[u8]) -> CoreResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| CoreError::io("creating parent directory for conflict resolution", e))?;
    }
    std::fs::write(path, bytes).map_err(|e| CoreError::io("writing resolved conflict file", e))
}

fn read_trimmed_file(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_u32_file(path: &Path) -> Option<u32> {
    read_trimmed_file(path)?.parse::<u32>().ok()
}

fn current_head_short(repo_root: &Path) -> Option<String> {
    GitCommand::in_repo(repo_root)
        .args(["symbolic-ref", "--short", "HEAD"])
        .run_stdout_string()
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn sequencer_step_counts(git_dir: &Path) -> (Option<u32>, Option<u32>) {
    let todo_path = git_dir.join("sequencer").join("todo");
    let Ok(content) = std::fs::read_to_string(todo_path) else {
        return (Some(1), Some(1));
    };
    let remaining = content
        .lines()
        .filter(|line| {
            let t = line.trim();
            !t.is_empty() && !t.starts_with('#')
        })
        .count() as u32;
    (Some(1), Some(remaining.saturating_add(1)))
}
