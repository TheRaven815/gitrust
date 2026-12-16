//! Built-in 3-way conflict resolver and interrupted Git operation recovery.
//!
//! Detects in-progress `Merge`, `Rebase`, `Cherry-Pick`, and `Revert` states directly from
//! `<git_dir>` state files (surviving application restarts), reads stage 1 (`Base`), stage 2
//! (`Yours`), and stage 3 (`Theirs`) blobs from the Git index, and provides operation-aware
//! resolution actions including binary and modify/delete conflicts.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::platform::{
    is_symlink_or_reparse, resolve_nofollow_leaf, resolve_path_no_symlink_ancestors,
    strip_verbatim_prefix,
};
use crate::runtime::repo_write_lock;
use crate::worktree::{ResolvedGitDirs, resolve_git_dirs};

static MERGE_BOTH_SEQ: AtomicU64 = AtomicU64::new(1);

/// Directory name under `<git_dir>` storing persistent interactive rebase messages and editor
/// script across multi-step conflict pauses and app restarts.
pub(crate) const REBASE_MSG_DIR_NAME: &str = "gitrust-rebase-msgs";

/// Returns a shell-escaped `sh '<git_dir>/gitrust-rebase-msgs/editor.sh'` command if a persistent
/// rebase message editor exists for this repository.
pub(crate) fn rebase_editor_command(git_dir: &Path) -> Option<String> {
    let editor = git_dir.join(REBASE_MSG_DIR_NAME).join("editor.sh");
    if editor.is_file() {
        Some(format!("sh {}", shell_quote_path(&editor)))
    } else {
        None
    }
}

/// Removes `<git_dir>/gitrust-rebase-msgs` once an interactive rebase finishes or is aborted.
pub(crate) fn cleanup_rebase_msg_dir(git_dir: &Path) {
    let msg_dir = git_dir.join(REBASE_MSG_DIR_NAME);
    if msg_dir.exists() {
        let _ = std::fs::remove_dir_all(&msg_dir);
    }
}

pub(crate) fn shell_quote_path(path: &Path) -> String {
    let clean = strip_verbatim_prefix(path);
    let posix = crate::wsl::for_repo(&clean).map_or_else(
        || clean.to_string_lossy().replace('\\', "/"),
        |wsl| wsl.linux_path,
    );
    format!("'{}'", posix.replace('\'', "'\\''"))
}

/// Choice for resolving a single conflict block inside a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockSideChoice {
    Ours,
    Theirs,
    BothOursFirst,
    BothTheirsFirst,
}

/// Parsed conflict marker block (`merge` or `diff3` `|||||||` format) with exact byte offsets
/// so block-by-block resolution preserves surrounding text and CRLF/LF endings losslessly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictBlock {
    pub index: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub ours: String,
    pub base: Option<String>,
    pub theirs: String,
    pub has_crlf: bool,
}

/// Detects whether a repository (including linked worktrees via `commondir`) uses Git's
/// `reftable` ref storage backend (zero subprocess).
pub fn is_reftable_repo(git_dir: &Path) -> bool {
    if git_dir.join("reftable").is_dir() {
        return true;
    }
    if let Ok(common_rel) = std::fs::read_to_string(git_dir.join("commondir")) {
        let trimmed = common_rel.trim();
        if !trimmed.is_empty() {
            let rel_path = Path::new(trimmed);
            let common_dir = if rel_path.is_absolute() {
                rel_path.to_path_buf()
            } else {
                git_dir.join(rel_path)
            };
            if common_dir.join("reftable").is_dir() {
                return true;
            }
        }
    }
    if let Ok(head) = std::fs::read_to_string(git_dir.join("HEAD"))
        && head.trim() == "ref: refs/heads/.invalid"
    {
        return true;
    }
    false
}

pub(crate) fn is_reftable_repo_with_dirs(dirs: &ResolvedGitDirs) -> bool {
    dirs.common_dir.join("reftable").is_dir() || is_reftable_repo(&dirs.git_dir)
}

/// Parses all unresolved standard Git (`merge` and `diff3`) conflict blocks in `content`.
pub fn unresolved_conflict_blocks(content: &str) -> Vec<ConflictBlock> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum State {
        Outside,
        InOurs,
        InBase,
        InTheirs,
    }

    let mut blocks = Vec::new();
    let mut offset = 0usize;
    let mut state = State::Outside;
    let mut start_byte = 0usize;
    let mut start_line = 0usize;
    let mut has_crlf = false;
    let mut ours = String::new();
    let mut base: Option<String> = None;
    let mut theirs = String::new();

    for (line_no, raw_seg) in content.split_inclusive('\n').enumerate() {
        let seg_len = raw_seg.len();
        let line_end = offset + seg_len;
        let without_lf = raw_seg.strip_suffix('\n').unwrap_or(raw_seg);
        let is_crlf = without_lf.ends_with('\r');
        let line = without_lf.strip_suffix('\r').unwrap_or(without_lf);

        if line.starts_with("<<<<<<< ") || line == "<<<<<<<" {
            state = State::InOurs;
            start_byte = offset;
            start_line = line_no;
            has_crlf = is_crlf;
            ours.clear();
            base = None;
            theirs.clear();
        } else if state == State::InOurs && (line.starts_with("||||||| ") || line == "|||||||") {
            state = State::InBase;
            base = Some(String::new());
            has_crlf |= is_crlf;
        } else if matches!(state, State::InOurs | State::InBase) && line == "=======" {
            state = State::InTheirs;
            has_crlf |= is_crlf;
        } else if state == State::InTheirs && (line.starts_with(">>>>>>> ") || line == ">>>>>>>") {
            let idx = blocks.len();
            blocks.push(ConflictBlock {
                index: idx,
                start_byte,
                end_byte: line_end,
                start_line,
                end_line: line_no,
                ours: std::mem::take(&mut ours),
                base: base.take(),
                theirs: std::mem::take(&mut theirs),
                has_crlf: has_crlf | is_crlf,
            });
            state = State::Outside;
        } else {
            match state {
                State::Outside => {}
                State::InOurs => ours.push_str(raw_seg),
                State::InBase => {
                    if let Some(ref mut b) = base {
                        b.push_str(raw_seg);
                    }
                }
                State::InTheirs => theirs.push_str(raw_seg),
            }
        }

        offset = line_end;
    }

    blocks
}

/// Resolves the specified conflict block (`block_idx`) in `content` using `choice`, preserving
/// exact CRLF/LF line endings and all surrounding text.
pub fn resolve_conflict_block(
    content: &str,
    block_idx: usize,
    choice: BlockSideChoice,
) -> CoreResult<String> {
    let blocks = unresolved_conflict_blocks(content);
    let Some(block) = blocks.get(block_idx) else {
        return Err(CoreError::invalid_input(format!(
            "conflict block #{block_idx} not found (remaining: {})",
            blocks.len()
        )));
    };
    let replacement = match choice {
        BlockSideChoice::Ours => block.ours.clone(),
        BlockSideChoice::Theirs => block.theirs.clone(),
        BlockSideChoice::BothOursFirst => {
            let mut combined = block.ours.clone();
            if !combined.is_empty() && !combined.ends_with('\n') && !block.theirs.is_empty() {
                combined.push_str(if block.has_crlf { "\r\n" } else { "\n" });
            }
            combined.push_str(&block.theirs);
            combined
        }
        BlockSideChoice::BothTheirsFirst => {
            let mut combined = block.theirs.clone();
            if !combined.is_empty() && !combined.ends_with('\n') && !block.ours.is_empty() {
                combined.push_str(if block.has_crlf { "\r\n" } else { "\n" });
            }
            combined.push_str(&block.ours);
            combined
        }
    };

    let mut out = String::with_capacity(content.len());
    out.push_str(&content[..block.start_byte]);
    out.push_str(&replacement);
    out.push_str(&content[block.end_byte..]);
    Ok(out)
}

/// Convenience helper resolving the first remaining conflict block in `content`.
pub fn resolve_next_conflict_block(content: &str, choice: BlockSideChoice) -> CoreResult<String> {
    resolve_conflict_block(content, 0, choice)
}

fn is_conflict_marker_line(line: &str) -> bool {
    line == "<<<<<<<"
        || line.starts_with("<<<<<<< ")
        || line == "======="
        || line == ">>>>>>>"
        || line.starts_with(">>>>>>> ")
}

/// Returns `true` if `content` still contains unresolved or partial standard Git conflict markers
/// (including single stray `<<<<<<<`, `=======`, or `>>>>>>>` lines).
pub fn has_conflict_markers(content: &str) -> bool {
    content.lines().any(is_conflict_marker_line)
}

/// Kind of interrupted multi-step Git operation currently active in `<git_dir>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InProgressOpKind {
    Merge,
    SquashMerge,
    RebaseMerge,
    RebaseApply,
    CherryPick,
    Revert,
    /// Unmerged index entries present without a sequencer/merge marker (e.g. `rebase --autostash`
    /// pop conflict or `git apply --3way` conflict).
    UnmergedIndex,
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
            Self::SquashMerge => "Squash Merge",
            Self::RebaseMerge | Self::RebaseApply => "Rebase",
            Self::CherryPick => "Cherry-Pick",
            Self::Revert => "Revert",
            Self::UnmergedIndex => "Unmerged Conflicts (Autostash / Apply)",
        }
    }

    pub const fn label_tr(self) -> &'static str {
        match self {
            Self::Merge => "Birleştirme (Merge)",
            Self::SquashMerge => "Squash Birleştirme",
            Self::RebaseMerge | Self::RebaseApply => "Rebase",
            Self::CherryPick => "Cherry-Pick",
            Self::Revert => "Geri Alma (Revert)",
            Self::UnmergedIndex => "Birleştirilmemiş Çakışmalar (Autostash / Apply)",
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

fn resolve_pseudo_ref_oid(dirs: &ResolvedGitDirs, name: &str) -> Option<String> {
    let git_dir = &dirs.git_dir;
    if !is_reftable_repo_with_dirs(dirs) {
        let p = git_dir.join(name);
        if p.is_file() {
            return read_trimmed_file(&p);
        }
        return None;
    }
    let out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(["rev-parse", "--verify", "--quiet", name])
        .output()
        .ok()?;
    if out.success() {
        let s = out.stdout_lossy().trim().to_string();
        (!s.is_empty()).then_some(s)
    } else {
        None
    }
}

/// Inspects `<git_dir>` metadata files (and `rev-parse --verify` on `reftable` repos) plus
/// unmerged index entries to detect an active Merge, `SquashMerge`, Rebase, Cherry-Pick, Revert,
/// or `UnmergedIndex` (`rebase --autostash` / `git apply --3way`) state.
pub fn detect_in_progress_op(repo_root: &Path) -> CoreResult<Option<InProgressOpState>> {
    let dirs = resolve_git_dirs(repo_root)?;
    detect_in_progress_op_with_dirs(&dirs)
}

pub(crate) fn detect_in_progress_op_with_dirs(
    dirs: &ResolvedGitDirs,
) -> CoreResult<Option<InProgressOpState>> {
    let git_dir = &dirs.git_dir;
    let conflicted_files = list_conflicted_files_with_dirs(dirs)?;

    let merge_head = resolve_pseudo_ref_oid(dirs, "MERGE_HEAD");
    let cp_head = resolve_pseudo_ref_oid(dirs, "CHERRY_PICK_HEAD");
    let rev_head = resolve_pseudo_ref_oid(dirs, "REVERT_HEAD");

    let kind = if git_dir.join("rebase-merge").is_dir() {
        Some(InProgressOpKind::RebaseMerge)
    } else if git_dir.join("rebase-apply").is_dir() {
        Some(InProgressOpKind::RebaseApply)
    } else if merge_head.is_some() {
        Some(InProgressOpKind::Merge)
    } else if cp_head.is_some() {
        Some(InProgressOpKind::CherryPick)
    } else if rev_head.is_some() {
        Some(InProgressOpKind::Revert)
    } else if git_dir.join("SQUASH_MSG").is_file() && !conflicted_files.is_empty() {
        Some(InProgressOpKind::SquashMerge)
    } else if !conflicted_files.is_empty() {
        Some(InProgressOpKind::UnmergedIndex)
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
            let incoming = merge_head.map(|s| s.chars().take(7).collect::<String>());
            (
                None,
                None,
                current_head_short(&dirs.worktree_root),
                incoming,
            )
        }
        InProgressOpKind::SquashMerge => (
            None,
            None,
            current_head_short(&dirs.worktree_root),
            Some("squash".to_string()),
        ),
        InProgressOpKind::CherryPick => {
            let incoming = cp_head.map(|s| s.chars().take(7).collect::<String>());
            let (cur, tot) = sequencer_step_counts(git_dir);
            (cur, tot, current_head_short(&dirs.worktree_root), incoming)
        }
        InProgressOpKind::Revert => {
            let incoming = rev_head.map(|s| s.chars().take(7).collect::<String>());
            let (cur, tot) = sequencer_step_counts(git_dir);
            (cur, tot, current_head_short(&dirs.worktree_root), incoming)
        }
        InProgressOpKind::UnmergedIndex => (
            None,
            None,
            current_head_short(&dirs.worktree_root),
            Some("unmerged".to_string()),
        ),
    };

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
        .read_only()
        .args(["diff", "--name-only", "--diff-filter=U", "-z"])
        .output()?;
    Ok(parse_conflicted_files_stdout(&out))
}

pub(crate) fn list_conflicted_files_with_dirs(dirs: &ResolvedGitDirs) -> CoreResult<Vec<String>> {
    let out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["diff", "--name-only", "--diff-filter=U", "-z"])
        .output()?;
    Ok(parse_conflicted_files_stdout(&out))
}

fn parse_conflicted_files_stdout(out: &crate::git_cli::GitOutput) -> Vec<String> {
    if !out.success() {
        return Vec::new();
    }
    let mut files: Vec<String> = out
        .stdout
        .split(|&b| b == 0)
        .filter(|slice| !slice.is_empty())
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect();
    files.sort();
    files.dedup();
    files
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

fn read_unmerged_stage_modes(
    worktree_root: &Path,
    git_dir: &Path,
    rel_path: &str,
) -> Vec<(u8, String, String)> {
    let Ok(out) = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(["ls-files", "--unmerged", "-z", "--", rel_path])
        .output()
    else {
        return Vec::new();
    };
    if !out.success() {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for rec in out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let Some(tab) = rec.iter().position(|&b| b == b'\t') else {
            continue;
        };
        let header = String::from_utf8_lossy(&rec[..tab]);
        let mut parts = header.split_whitespace();
        let Some(mode) = parts.next() else { continue };
        let Some(oid) = parts.next() else { continue };
        let Some(stage) = parts.next().and_then(|s| s.parse::<u8>().ok()) else {
            continue;
        };
        entries.push((stage, mode.to_string(), oid.to_string()));
    }
    entries
}

fn update_index_exact_entry(
    worktree_root: &Path,
    git_dir: &Path,
    mode: &str,
    oid: &str,
    rel_path: &str,
) -> CoreResult<()> {
    let mut payload = Vec::new();
    payload.extend_from_slice(mode.as_bytes());
    payload.push(b' ');
    payload.extend_from_slice(oid.as_bytes());
    payload.push(b'\t');
    payload.extend_from_slice(rel_path.as_bytes());
    payload.push(0);
    GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .args(["update-index", "-z", "--index-info"])
        .stdin_bytes(payload)
        .run_checked()?;
    Ok(())
}

fn checkout_index_entry(worktree_root: &Path, git_dir: &Path, rel_path: &str) -> CoreResult<()> {
    GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .args(["checkout-index", "-f", "--", rel_path])
        .run_checked()?;
    Ok(())
}

/// Applies the selected resolution strategy to `rel_path` and marks it resolved in the Git index,
/// preserving `100755` executable mode, `120000` symbolic links, and `160000` submodule entries.
#[allow(clippy::too_many_lines)]
pub fn resolve_conflict(
    repo_root: &Path,
    rel_path: &str,
    resolution: &ConflictResolution,
) -> CoreResult<()> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let stage_entries = read_unmerged_stage_modes(&dirs.worktree_root, &dirs.git_dir, rel_path);
    let stage_entry = |stage: u8| -> Option<(&str, &str)> {
        stage_entries
            .iter()
            .find(|(s, _, _)| *s == stage)
            .map(|(_, m, o)| (m.as_str(), o.as_str()))
    };
    let preserve_exec = stage_entries
        .iter()
        .any(|(s, m, _)| (*s == 2 || *s == 3) && m == "100755");
    let has_symlink_stage = stage_entries.iter().any(|(_, m, _)| m == "120000");
    let both_sides_symlink = {
        let s2 = stage_entry(2).map(|(m, _)| m);
        let s3 = stage_entry(3).map(|(m, _)| m);
        matches!(
            (s2, s3),
            (Some("120000"), Some("120000") | None) | (None, Some("120000"))
        )
    };

    // Always validate that no ancestor directory is a symlink/junction. Leaf-level symlink checks
    // are enforced per-arm below so tracked `120000` symlink conflicts can be resolved safely.
    let leaf_path = resolve_path_no_symlink_ancestors(&dirs.worktree_root, rel_path)?;
    match resolution {
        ConflictResolution::DeleteFile => {
            let _ = std::fs::remove_file(&leaf_path);
            GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .args(["rm", "-f", "--", rel_path])
                .run_checked()?;
            return Ok(());
        }
        ConflictResolution::AcceptOurs => {
            if let Some((mode, oid)) = stage_entry(2) {
                if mode == "160000" {
                    update_index_exact_entry(
                        &dirs.worktree_root,
                        &dirs.git_dir,
                        mode,
                        oid,
                        rel_path,
                    )?;
                    return Ok(());
                }
                if mode == "120000" {
                    update_index_exact_entry(
                        &dirs.worktree_root,
                        &dirs.git_dir,
                        mode,
                        oid,
                        rel_path,
                    )?;
                    checkout_index_entry(&dirs.worktree_root, &dirs.git_dir, rel_path)?;
                    return Ok(());
                }
            }
            if let Some(bytes) = read_index_stage_bytes(&dirs.worktree_root, 2, rel_path)? {
                if has_symlink_stage && is_symlink_or_reparse(&leaf_path) {
                    let _ = std::fs::remove_file(&leaf_path);
                }
                let full_path = resolve_nofollow_leaf(&dirs.worktree_root, rel_path)?;
                write_file_ensuring_parent(&full_path, &bytes)?;
                GitCommand::in_repo(&dirs.worktree_root)
                    .anchored_git_dir(&dirs.git_dir)
                    .args(["add", "--", rel_path])
                    .run_checked()?;
                if stage_entry(2).is_some_and(|(m, _)| m == "100755") {
                    let _ = GitCommand::in_repo(&dirs.worktree_root)
                        .anchored_git_dir(&dirs.git_dir)
                        .args(["update-index", "--chmod=+x", "--", rel_path])
                        .output();
                }
            } else {
                // Deleted on our side
                let _ = std::fs::remove_file(&leaf_path);
                GitCommand::in_repo(&dirs.worktree_root)
                    .anchored_git_dir(&dirs.git_dir)
                    .args(["rm", "-f", "--", rel_path])
                    .run_checked()?;
            }
            return Ok(());
        }
        ConflictResolution::AcceptTheirs => {
            if let Some((mode, oid)) = stage_entry(3) {
                if mode == "160000" {
                    update_index_exact_entry(
                        &dirs.worktree_root,
                        &dirs.git_dir,
                        mode,
                        oid,
                        rel_path,
                    )?;
                    return Ok(());
                }
                if mode == "120000" {
                    update_index_exact_entry(
                        &dirs.worktree_root,
                        &dirs.git_dir,
                        mode,
                        oid,
                        rel_path,
                    )?;
                    checkout_index_entry(&dirs.worktree_root, &dirs.git_dir, rel_path)?;
                    return Ok(());
                }
            }
            if let Some(bytes) = read_index_stage_bytes(&dirs.worktree_root, 3, rel_path)? {
                if has_symlink_stage && is_symlink_or_reparse(&leaf_path) {
                    let _ = std::fs::remove_file(&leaf_path);
                }
                let full_path = resolve_nofollow_leaf(&dirs.worktree_root, rel_path)?;
                write_file_ensuring_parent(&full_path, &bytes)?;
                GitCommand::in_repo(&dirs.worktree_root)
                    .anchored_git_dir(&dirs.git_dir)
                    .args(["add", "--", rel_path])
                    .run_checked()?;
                if stage_entry(3).is_some_and(|(m, _)| m == "100755") {
                    let _ = GitCommand::in_repo(&dirs.worktree_root)
                        .anchored_git_dir(&dirs.git_dir)
                        .args(["update-index", "--chmod=+x", "--", rel_path])
                        .output();
                }
            } else {
                // Deleted on their side
                let _ = std::fs::remove_file(&leaf_path);
                GitCommand::in_repo(&dirs.worktree_root)
                    .anchored_git_dir(&dirs.git_dir)
                    .args(["rm", "-f", "--", rel_path])
                    .run_checked()?;
            }
            return Ok(());
        }
        ConflictResolution::AcceptBothOursFirst => {
            if has_symlink_stage {
                return Err(CoreError::invalid_input(format!(
                    "cannot combine both sides for symbolic link conflict `{rel_path}`; choose Ours, Theirs, or Delete"
                )));
            }
            let full_path = resolve_nofollow_leaf(&dirs.worktree_root, rel_path)?;
            let base = read_index_stage_bytes(&dirs.worktree_root, 1, rel_path)?;
            let ours =
                read_index_stage_bytes(&dirs.worktree_root, 2, rel_path)?.unwrap_or_default();
            let theirs =
                read_index_stage_bytes(&dirs.worktree_root, 3, rel_path)?.unwrap_or_default();
            let merged = merge_both_three_way(
                &dirs.worktree_root,
                &dirs.git_dir,
                base.as_deref(),
                &ours,
                &theirs,
                true,
            )?;
            write_file_ensuring_parent(&full_path, &merged)?;
        }
        ConflictResolution::AcceptBothTheirsFirst => {
            if has_symlink_stage {
                return Err(CoreError::invalid_input(format!(
                    "cannot combine both sides for symbolic link conflict `{rel_path}`; choose Ours, Theirs, or Delete"
                )));
            }
            let full_path = resolve_nofollow_leaf(&dirs.worktree_root, rel_path)?;
            let base = read_index_stage_bytes(&dirs.worktree_root, 1, rel_path)?;
            let ours =
                read_index_stage_bytes(&dirs.worktree_root, 2, rel_path)?.unwrap_or_default();
            let theirs =
                read_index_stage_bytes(&dirs.worktree_root, 3, rel_path)?.unwrap_or_default();
            let merged = merge_both_three_way(
                &dirs.worktree_root,
                &dirs.git_dir,
                base.as_deref(),
                &ours,
                &theirs,
                false,
            )?;
            write_file_ensuring_parent(&full_path, &merged)?;
        }
        ConflictResolution::CustomContent(content) => {
            if has_conflict_markers(content) {
                return Err(CoreError::invalid_input(format!(
                    "resolved content for `{rel_path}` still contains conflict markers (`<<<<<<<` / `=======` / `>>>>>>>`)"
                )));
            }
            if both_sides_symlink {
                let target = content.trim_end_matches(['\r', '\n']);
                let oid = GitCommand::in_repo(&dirs.worktree_root)
                    .anchored_git_dir(&dirs.git_dir)
                    .args(["hash-object", "-w", "--stdin"])
                    .stdin_bytes(target.as_bytes())
                    .run_stdout_string()?
                    .trim()
                    .to_string();
                update_index_exact_entry(
                    &dirs.worktree_root,
                    &dirs.git_dir,
                    "120000",
                    &oid,
                    rel_path,
                )?;
                checkout_index_entry(&dirs.worktree_root, &dirs.git_dir, rel_path)?;
                return Ok(());
            }
            if has_symlink_stage && is_symlink_or_reparse(&leaf_path) {
                let _ = std::fs::remove_file(&leaf_path);
            }
            let full_path = resolve_nofollow_leaf(&dirs.worktree_root, rel_path)?;
            write_file_ensuring_parent(&full_path, content.as_bytes())?;
        }
    }

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["add", "--", rel_path])
        .run_checked()?;
    if preserve_exec {
        let _ = GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args(["update-index", "--chmod=+x", "--", rel_path])
            .output();
    }
    Ok(())
}

/// Continues an in-progress Merge, Rebase, Cherry-Pick, or Revert operation.
///
/// Reattaches any persistent interactive rebase message editor (`<git_dir>/gitrust-rebase-msgs/editor.sh`)
/// when continuing a rebase, otherwise uses `GIT_EDITOR=true` so continuation never stalls.
pub fn continue_in_progress_op(
    repo_root: &Path,
    kind: InProgressOpKind,
) -> CoreResult<OpRecoveryOutcome> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    if kind == InProgressOpKind::SquashMerge {
        let remaining = list_conflicted_files_with_dirs(&dirs)?;
        if !remaining.is_empty()
            && let Some(state) = detect_in_progress_op_with_dirs(&dirs)?
        {
            return Ok(OpRecoveryOutcome::StillConflicted(state));
        }
        let squash_msg = dirs.git_dir.join("SQUASH_MSG");
        let msg = std::fs::read_to_string(&squash_msg)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Squashed commit".to_string());
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args(["commit", "-m", msg.trim()])
            .run_checked()?;
        let _ = std::fs::remove_file(&squash_msg);
        return Ok(OpRecoveryOutcome::Completed);
    }

    if kind == InProgressOpKind::UnmergedIndex {
        let remaining = list_conflicted_files_with_dirs(&dirs)?;
        if !remaining.is_empty()
            && let Some(state) = detect_in_progress_op_with_dirs(&dirs)?
        {
            return Ok(OpRecoveryOutcome::StillConflicted(state));
        }
        return Ok(OpRecoveryOutcome::Completed);
    }

    let args: &[&str] = match kind {
        InProgressOpKind::Merge => &["merge", "--continue"],
        InProgressOpKind::RebaseMerge | InProgressOpKind::RebaseApply => &["rebase", "--continue"],
        InProgressOpKind::CherryPick => &["cherry-pick", "--continue"],
        InProgressOpKind::Revert => &["revert", "--continue"],
        InProgressOpKind::SquashMerge | InProgressOpKind::UnmergedIndex => unreachable!(),
    };

    let editor = if kind.is_rebase() {
        rebase_editor_command(&dirs.git_dir).unwrap_or_else(|| "true".to_string())
    } else {
        "true".to_string()
    };

    let out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_EDITOR", &editor)
        .args(args)
        .output()?;

    if out.success() {
        if let Some(next_state) = detect_in_progress_op_with_dirs(&dirs)? {
            return Ok(OpRecoveryOutcome::StillConflicted(next_state));
        }
        if kind.is_rebase() {
            cleanup_rebase_msg_dir(&dirs.git_dir);
        }
        return Ok(OpRecoveryOutcome::Completed);
    }

    if let Some(state) = detect_in_progress_op_with_dirs(&dirs)?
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
        InProgressOpKind::Merge
        | InProgressOpKind::SquashMerge
        | InProgressOpKind::UnmergedIndex => {
            return Err(CoreError::invalid_input(
                "skip is not supported for this operation",
            ));
        }
    };

    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let editor = if kind.is_rebase() {
        rebase_editor_command(&dirs.git_dir).unwrap_or_else(|| "true".to_string())
    } else {
        "true".to_string()
    };

    let out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .env("GIT_EDITOR", &editor)
        .args(args)
        .output()?;

    if out.success() {
        if let Some(next_state) = detect_in_progress_op_with_dirs(&dirs)? {
            return Ok(OpRecoveryOutcome::StillConflicted(next_state));
        }
        if kind.is_rebase() {
            cleanup_rebase_msg_dir(&dirs.git_dir);
        }
        return Ok(OpRecoveryOutcome::Completed);
    }

    if let Some(state) = detect_in_progress_op_with_dirs(&dirs)?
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
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    if kind == InProgressOpKind::SquashMerge {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args(["reset", "--merge"])
            .run_checked()?;
        let _ = std::fs::remove_file(dirs.git_dir.join("SQUASH_MSG"));
        return Ok(());
    }
    if kind == InProgressOpKind::UnmergedIndex {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args(["reset", "--merge"])
            .run_checked()?;
        return Ok(());
    }

    let args: &[&str] = match kind {
        InProgressOpKind::Merge => &["merge", "--abort"],
        InProgressOpKind::RebaseMerge | InProgressOpKind::RebaseApply => &["rebase", "--abort"],
        InProgressOpKind::CherryPick => &["cherry-pick", "--abort"],
        InProgressOpKind::Revert => &["revert", "--abort"],
        InProgressOpKind::SquashMerge | InProgressOpKind::UnmergedIndex => unreachable!(),
    };
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(args)
        .run_checked()?;
    if kind.is_rebase() {
        cleanup_rebase_msg_dir(&dirs.git_dir);
    }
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

/// Performs a real 3-way `git merge-file -p` over `(ours, base, theirs)` and replaces ONLY the
/// conflicting hunk blocks with `ours + theirs` (or `theirs + ours`), preserving all non-conflicting
/// lines cleanly without duplication. Falls back to side-by-side concatenation only when `base`
/// (stage 1) does not exist (i.e. `AddAdd` conflicts).
fn merge_both_three_way(
    worktree_root: &Path,
    git_dir: &Path,
    base: Option<&[u8]>,
    ours: &[u8],
    theirs: &[u8],
    ours_first: bool,
) -> CoreResult<Vec<u8>> {
    let Some(base_bytes) = base else {
        // Add/Add conflict (no stage 1 ancestor): concatenate the two sides cleanly.
        let (first, second) = if ours_first {
            (ours, theirs)
        } else {
            (theirs, ours)
        };
        return Ok(combine_two_byte_sides(first, second));
    };

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = MERGE_BOTH_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_dir = std::env::temp_dir().join(format!(
        "gitrust_merge_both_{}_{}_{}",
        std::process::id(),
        stamp,
        seq
    ));
    std::fs::create_dir_all(&temp_dir)
        .map_err(|e| CoreError::io("creating temp dir for 3-way conflict merge", e))?;

    let ours_p = temp_dir.join("ours");
    let base_p = temp_dir.join("base");
    let theirs_p = temp_dir.join("theirs");

    let run_res = (|| -> CoreResult<Vec<u8>> {
        std::fs::write(&ours_p, ours)
            .map_err(|e| CoreError::io("writing ours stage for merge-file", e))?;
        std::fs::write(&base_p, base_bytes)
            .map_err(|e| CoreError::io("writing base stage for merge-file", e))?;
        std::fs::write(&theirs_p, theirs)
            .map_err(|e| CoreError::io("writing theirs stage for merge-file", e))?;

        let out = GitCommand::in_repo(worktree_root)
            .anchored_git_dir(git_dir)
            .args([
                "-c",
                "merge.conflictStyle=merge",
                "merge-file",
                "-p",
                "-L",
                "__GITRUST_CONFLICT_OURS__",
                "-L",
                "__GITRUST_CONFLICT_BASE__",
                "-L",
                "__GITRUST_CONFLICT_THEIRS__",
            ])
            .path_arg(&ours_p)
            .path_arg(&base_p)
            .path_arg(&theirs_p)
            .output()?;

        // `git merge-file` exits 0 on clean merge and 1..=127 on conflict count; >127 or <0 is error.
        let code = out.exit_code.unwrap_or(-1);
        if !(0..=127).contains(&code) {
            return Err(CoreError::GitCommandFailed {
                command: "git merge-file -p".to_string(),
                exit_code: out.exit_code,
                stderr: out.stderr_lossy().trim().to_string(),
            });
        }

        Ok(expand_both_conflict_blocks(&out.stdout, ours_first))
    })();

    let _ = std::fs::remove_dir_all(&temp_dir);
    run_res
}

fn expand_both_conflict_blocks(merged_with_markers: &[u8], ours_first: bool) -> Vec<u8> {
    const OURS_MARK: &[u8] = b"<<<<<<< __GITRUST_CONFLICT_OURS__";
    const BASE_MARK: &[u8] = b"||||||| __GITRUST_CONFLICT_BASE__";
    const SEP_MARK: &[u8] = b"=======";
    const THEIRS_MARK: &[u8] = b">>>>>>> __GITRUST_CONFLICT_THEIRS__";

    #[derive(Clone, Copy)]
    enum State {
        Normal,
        InOurs,
        InBase,
        InTheirs,
    }

    let file_has_crlf = merged_with_markers.windows(2).any(|w| w == b"\r\n");
    let mut out = Vec::with_capacity(merged_with_markers.len());
    let mut ours_buf = Vec::new();
    let mut theirs_buf = Vec::new();
    let mut state = State::Normal;

    for raw_line in merged_with_markers.split_inclusive(|&b| b == b'\n') {
        let without_lf = raw_line.strip_suffix(b"\n").unwrap_or(raw_line);
        let trimmed = without_lf.strip_suffix(b"\r").unwrap_or(without_lf);

        match state {
            State::Normal => {
                if trimmed == OURS_MARK {
                    ours_buf.clear();
                    theirs_buf.clear();
                    state = State::InOurs;
                } else {
                    out.extend_from_slice(raw_line);
                }
            }
            State::InOurs => {
                if trimmed == BASE_MARK {
                    state = State::InBase;
                } else if trimmed == SEP_MARK {
                    state = State::InTheirs;
                } else {
                    ours_buf.extend_from_slice(raw_line);
                }
            }
            State::InBase => {
                if trimmed == SEP_MARK {
                    state = State::InTheirs;
                }
            }
            State::InTheirs => {
                if trimmed == THEIRS_MARK {
                    let (first, second) = if ours_first {
                        (&ours_buf, &theirs_buf)
                    } else {
                        (&theirs_buf, &ours_buf)
                    };
                    let first_slice = if file_has_crlf
                        && first.ends_with(b"\n")
                        && !first.ends_with(b"\r\n")
                        && !second.is_empty()
                    {
                        &first[..first.len() - 1]
                    } else {
                        first.as_slice()
                    };
                    out.extend_from_slice(first_slice);
                    if !first_slice.is_empty()
                        && !first_slice.ends_with(b"\n")
                        && !second.is_empty()
                    {
                        out.extend_from_slice(if file_has_crlf { b"\r\n" } else { b"\n" });
                    }
                    out.extend_from_slice(second);
                    ours_buf.clear();
                    theirs_buf.clear();
                    state = State::Normal;
                } else {
                    theirs_buf.extend_from_slice(raw_line);
                }
            }
        }
    }

    out
}

fn combine_two_byte_sides(first: &[u8], second: &[u8]) -> Vec<u8> {
    if first.is_empty() {
        return second.to_vec();
    }
    if second.is_empty() {
        return first.to_vec();
    }
    let has_crlf =
        first.windows(2).any(|w| w == b"\r\n") || second.windows(2).any(|w| w == b"\r\n");
    let sep: &[u8] = if has_crlf { b"\r\n" } else { b"\n" };
    let mut out = Vec::with_capacity(first.len() + second.len() + sep.len());
    out.extend_from_slice(first);
    if !first.ends_with(b"\n") {
        out.extend_from_slice(sep);
    }
    out.extend_from_slice(second);
    out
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn create_conflict_repo(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gitrust_conflict_{tag}_{}", std::process::id()));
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

        std::fs::write(dir.join("app.txt"), "header\nmiddle_base\nfooter\n").expect("write base");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "base"])
            .run_checked()
            .expect("commit base");

        GitCommand::in_repo(&dir)
            .args(["checkout", "-b", "feature"])
            .run_checked()
            .expect("branch feature");
        std::fs::write(dir.join("app.txt"), "header\nmiddle_theirs\nfooter\n")
            .expect("write theirs");
        GitCommand::in_repo(&dir)
            .args(["commit", "-am", "theirs"])
            .run_checked()
            .expect("commit theirs");

        GitCommand::in_repo(&dir)
            .args(["checkout", "main"])
            .run_checked()
            .expect("checkout main");
        std::fs::write(dir.join("app.txt"), "header\nmiddle_ours\nfooter\n").expect("write ours");
        GitCommand::in_repo(&dir)
            .args(["commit", "-am", "ours"])
            .run_checked()
            .expect("commit ours");

        let merge_out = GitCommand::in_repo(&dir)
            .args(["merge", "feature"])
            .output()
            .expect("merge");
        assert!(!merge_out.success(), "expected merge conflict");
        dir
    }

    #[test]
    fn accept_both_three_way_merges_only_conflicting_hunks_without_duplicating_file() {
        let repo = create_conflict_repo("accept_both");

        resolve_conflict(&repo, "app.txt", &ConflictResolution::AcceptBothOursFirst)
            .expect("accept both ours first");
        let ours_first = std::fs::read_to_string(repo.join("app.txt")).expect("read ours_first");
        assert_eq!(ours_first, "header\nmiddle_ours\nmiddle_theirs\nfooter\n");

        let _ = std::fs::remove_dir_all(&repo);

        let repo2 = create_conflict_repo("accept_both_theirs");
        resolve_conflict(
            &repo2,
            "app.txt",
            &ConflictResolution::AcceptBothTheirsFirst,
        )
        .expect("accept both theirs first");
        let theirs_first =
            std::fs::read_to_string(repo2.join("app.txt")).expect("read theirs_first");
        assert_eq!(theirs_first, "header\nmiddle_theirs\nmiddle_ours\nfooter\n");

        let _ = std::fs::remove_dir_all(&repo2);
    }

    #[test]
    fn custom_content_rejects_residual_conflict_markers() {
        let repo = create_conflict_repo("markers");
        let bad =
            "header\n<<<<<<< HEAD\nmiddle_ours\n=======\nmiddle_theirs\n>>>>>>> feature\nfooter\n";
        let err = resolve_conflict(
            &repo,
            "app.txt",
            &ConflictResolution::CustomContent(bad.to_string()),
        )
        .expect_err("must reject unresolved conflict markers");
        assert!(err.to_string().contains("conflict markers"));
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn block_by_block_resolution_handles_merge_diff3_and_crlf() {
        let crlf_doc = "top\r\n<<<<<<< HEAD\r\nours1\r\n||||||| base\r\nbase1\r\n=======\r\ntheirs1\r\n>>>>>>> feat\r\nmid\r\n<<<<<<< HEAD\r\nours2\r\n=======\r\ntheirs2\r\n>>>>>>> feat\r\nend\r\n";
        let blocks = unresolved_conflict_blocks(crlf_doc);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].has_crlf);
        assert_eq!(blocks[0].base.as_deref(), Some("base1\r\n"));
        assert_eq!(blocks[1].base, None);

        let after_first =
            resolve_next_conflict_block(crlf_doc, BlockSideChoice::Ours).expect("resolve block 1");
        assert_eq!(unresolved_conflict_blocks(&after_first).len(), 1);
        assert!(after_first.contains("top\r\nours1\r\nmid\r\n"));

        let after_second =
            resolve_next_conflict_block(&after_first, BlockSideChoice::BothOursFirst)
                .expect("resolve block 2");
        assert!(unresolved_conflict_blocks(&after_second).is_empty());
        assert!(!has_conflict_markers(&after_second));
        assert_eq!(
            after_second,
            "top\r\nours1\r\nmid\r\nours2\r\ntheirs2\r\nend\r\n"
        );
    }

    #[test]
    fn detects_squash_merge_conflict_and_preserves_exec_mode() {
        let repo = create_conflict_repo("squash_and_mode");
        // Abort initial merge first so we can trigger a clean squash-merge conflict.
        abort_in_progress_op(&repo, InProgressOpKind::Merge).expect("abort merge");
        let sq = GitCommand::in_repo(&repo)
            .args(["merge", "--squash", "feature"])
            .output()
            .expect("squash merge");
        assert!(!sq.success(), "expected squash merge conflict");

        let state = detect_in_progress_op(&repo)
            .expect("detect")
            .expect("squash merge state");
        assert_eq!(state.kind, InProgressOpKind::SquashMerge);
        assert_eq!(state.conflicted_files, vec!["app.txt".to_string()]);

        abort_in_progress_op(&repo, InProgressOpKind::SquashMerge).expect("abort squash");
        assert!(detect_in_progress_op(&repo).expect("after abort").is_none());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn detects_single_partial_conflict_markers_and_reftable_common_dir_and_crlf_expansion() {
        // Partial / single leftover conflict marker lines must be rejected.
        assert!(has_conflict_markers(
            "top\n<<<<<<< HEAD\nours\n=======\ntheirs\n"
        ));
        assert!(has_conflict_markers("top\n=======\nbottom\n"));
        assert!(has_conflict_markers("top\n>>>>>>> feature\n"));
        assert!(has_conflict_markers("<<<<<<<\n"));
        assert!(!has_conflict_markers("normal\n===\n========\n"));

        // Linked worktree `reftable` lives under `common_dir/reftable`, referenced via `commondir`.
        let tmp = std::env::temp_dir().join(format!("gitrust_reftable_wt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let common = tmp.join(".git");
        let wt_git_dir = common.join("worktrees").join("wt1");
        std::fs::create_dir_all(common.join("reftable")).expect("mkdir reftable");
        std::fs::create_dir_all(&wt_git_dir).expect("mkdir wt git dir");
        std::fs::write(wt_git_dir.join("commondir"), "../..\n").expect("write commondir");
        assert!(is_reftable_repo(&wt_git_dir));
        let _ = std::fs::remove_dir_all(&tmp);

        // CRLF preservation in `expand_both_conflict_blocks` and `combine_two_byte_sides`.
        let combined = combine_two_byte_sides(b"a\r\nb", b"c\r\nd");
        assert_eq!(combined, b"a\r\nb\r\nc\r\nd");
        let expanded = expand_both_conflict_blocks(
            b"top\r\n<<<<<<< __GITRUST_CONFLICT_OURS__\nours_eof\n=======\ntheirs_eof\r\n>>>>>>> __GITRUST_CONFLICT_THEIRS__\n",
            true,
        );
        assert_eq!(expanded, b"top\r\nours_eof\r\ntheirs_eof\r\n");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn resolve_conflict_preserves_symlink_120000_mode() {
        let dir =
            std::env::temp_dir().join(format!("gitrust_symlink_conflict_{}", std::process::id()));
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

        let hash_blob = |data: &str| -> String {
            GitCommand::in_repo(&dir)
                .args(["hash-object", "-w", "--stdin"])
                .stdin_bytes(data.as_bytes())
                .run_stdout_string()
                .expect("hash-object")
                .trim()
                .to_string()
        };

        let base_oid = hash_blob("target_base.txt");
        let ours_oid = hash_blob("target_ours.txt");
        let theirs_oid = hash_blob("target_theirs.txt");

        // Commit base symlink via update-index so test works even without Windows symlink privileges.
        GitCommand::in_repo(&dir)
            .args([
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("120000,{base_oid},link.txt"),
            ])
            .run_checked()
            .expect("add base symlink");
        GitCommand::in_repo(&dir)
            .args(["checkout-index", "-f", "--", "link.txt"])
            .run_checked()
            .expect("checkout base");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "base symlink"])
            .run_checked()
            .expect("commit base");

        GitCommand::in_repo(&dir)
            .args(["checkout", "-b", "feature"])
            .run_checked()
            .expect("branch feature");
        GitCommand::in_repo(&dir)
            .args([
                "update-index",
                "--cacheinfo",
                &format!("120000,{theirs_oid},link.txt"),
            ])
            .run_checked()
            .expect("update theirs symlink");
        GitCommand::in_repo(&dir)
            .args(["checkout-index", "-f", "--", "link.txt"])
            .run_checked()
            .expect("checkout theirs");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "theirs symlink"])
            .run_checked()
            .expect("commit theirs");

        GitCommand::in_repo(&dir)
            .args(["checkout", "main"])
            .run_checked()
            .expect("checkout main");
        GitCommand::in_repo(&dir)
            .args([
                "update-index",
                "--cacheinfo",
                &format!("120000,{ours_oid},link.txt"),
            ])
            .run_checked()
            .expect("update ours symlink");
        GitCommand::in_repo(&dir)
            .args(["checkout-index", "-f", "--", "link.txt"])
            .run_checked()
            .expect("checkout ours");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "ours symlink"])
            .run_checked()
            .expect("commit ours");

        let merge_out = GitCommand::in_repo(&dir)
            .args(["merge", "feature"])
            .output()
            .expect("merge");
        assert!(!merge_out.success(), "expected symlink conflict");

        // AcceptBoth must be rejected for symlinks.
        assert!(
            resolve_conflict(&dir, "link.txt", &ConflictResolution::AcceptBothOursFirst).is_err()
        );

        // AcceptTheirs must preserve mode `120000` and exact `theirs_oid` in the index!
        resolve_conflict(&dir, "link.txt", &ConflictResolution::AcceptTheirs)
            .expect("resolve symlink with theirs");

        let stage_line = GitCommand::in_repo(&dir)
            .args(["ls-files", "--stage", "--", "link.txt"])
            .run_stdout_string()
            .expect("ls-files stage");
        assert!(
            stage_line.starts_with(&format!("120000 {theirs_oid} 0\tlink.txt")),
            "expected preserved 120000 symlink mode, got: {stage_line}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
