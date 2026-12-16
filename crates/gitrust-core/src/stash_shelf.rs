//! Unified Stash manager (separate Staged / Unstaged / Untracked layer diff inspection from
//! original Git objects + `stash branch`) and Independent Patch Shelf stored under
//! `<git-common-dir>/gitrust-shelf/` without ever touching `refs/stash`.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::conflicts::detect_in_progress_op_with_dirs;
use crate::diff::{ComputedDiff, DiffOptions, parse_unified_diff};
use crate::error::{CoreError, CoreResult};
use crate::git_cli::{GitCommand, empty_tree_oid};
use crate::platform::{
    resolve_nofollow_leaf, validate_safe_single_segment, validate_worktree_relative_path,
};
use crate::runtime::repo_write_lock;
use crate::security::redact_sensitive_text;
use crate::status::{FileStatusKind, StatusEntry, encode_nul_paths, read_working_tree_status};
use crate::worktree::{ResolvedGitDirs, resolve_git_dirs};

/// Detailed Git stash record from `git stash list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailedStashEntry {
    pub index: usize,
    pub reference: String,
    pub oid: String,
    pub base_oid: String,
    pub short_oid: String,
    pub message: String,
    pub timestamp: i64,
}

/// Detected working-tree obstruction (existing ignored/untracked file or directory/file collision)
/// that would block or be clobbered by applying a stash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashObstruction {
    pub path: String,
    pub reason: String,
}

/// Which logical layer inside a stash commit is being inspected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StashLayerKind {
    Staged,
    Unstaged,
    Untracked,
}

/// File entry belonging to a specific stash layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashLayerFile {
    pub path: String,
    pub status: FileStatusKind,
    pub layer: StashLayerKind,
}

/// Decomposed Staged, Unstaged, and Untracked layers of a single Git stash commit.
#[derive(Debug, Clone, Default)]
pub struct StashLayerPreview {
    pub reference: String,
    pub staged_files: Vec<StashLayerFile>,
    pub unstaged_files: Vec<StashLayerFile>,
    pub untracked_files: Vec<StashLayerFile>,
}

/// Persisted metadata for an independent Patch Shelf bundle stored in `<common_dir>/gitrust-shelf/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfEntry {
    pub id: String,
    pub title: String,
    pub branch: String,
    pub created_at: i64,
    pub files: Vec<ShelfFileRecord>,
}

/// Per-file metadata inside a [`ShelfEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfFileRecord {
    pub path: String,
    pub status: String,
    pub is_untracked: bool,
}

/// Saves working tree changes to Git stash with optional message, untracked files (`-u`), and
/// `--keep-index`.
pub fn save_stash(
    repo_root: &Path,
    message: Option<&str>,
    include_untracked: bool,
    keep_index: bool,
) -> CoreResult<()> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .allow_magic_pathspecs()
        .args(["stash", "push"]);
    if include_untracked {
        cmd = cmd.arg("--include-untracked");
    }
    if keep_index {
        cmd = cmd.arg("--keep-index");
    }
    if let Some(msg) = message.map(str::trim).filter(|s| !s.is_empty()) {
        cmd = cmd.args(["-m", msg]);
    }
    cmd.run_checked()?;
    Ok(())
}

/// Zero-subprocess check: returns `false` immediately on classic (non-reftable) repos when
/// neither `<common_dir>/refs/stash` nor a `refs/stash` entry in `packed-refs` exists.
pub fn has_any_stash_fast(repo_root: &Path) -> CoreResult<bool> {
    let dirs = resolve_git_dirs(repo_root)?;
    if crate::conflicts::is_reftable_repo_with_dirs(&dirs) {
        return Ok(true);
    }
    if dirs.common_dir.join("refs").join("stash").is_file() {
        return Ok(true);
    }
    let packed = dirs.common_dir.join("packed-refs");
    if packed.is_file()
        && let Ok(raw) = std::fs::read_to_string(&packed)
        && raw.lines().any(|line| {
            let trimmed = line.trim();
            !trimmed.starts_with('#')
                && !trimmed.starts_with('^')
                && trimmed.split_whitespace().nth(1) == Some("refs/stash")
        })
    {
        return Ok(true);
    }
    Ok(false)
}

/// Lists all Git stash entries with OID, base parent OID, reference (`stash@{N}`), timestamp, and subject.
/// Uses a zero-subprocess fast path when `refs/stash` does not exist on classic ref storage.
pub fn list_stashes_detailed(repo_root: &Path) -> CoreResult<Vec<DetailedStashEntry>> {
    if !has_any_stash_fast(repo_root)? {
        return Ok(Vec::new());
    }
    let out = GitCommand::in_repo(repo_root)
        .args(["stash", "list", "--format=%gd%x00%H%x00%P%x00%at%x00%gs"])
        .run_stdout_string()?;

    let mut items = Vec::new();
    for (index, line) in out.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(5, '\0');
        let reference = parts.next().unwrap_or("").trim().to_string();
        let oid = parts.next().unwrap_or("").trim().to_string();
        let parents = parts.next().unwrap_or("").trim();
        let base_oid = parents.split_whitespace().next().unwrap_or("").to_string();
        let timestamp = parts
            .next()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let message = parts.next().unwrap_or("").trim().to_string();
        if reference.is_empty() {
            continue;
        }
        let short_oid = oid.chars().take(7).collect();
        items.push(DetailedStashEntry {
            index,
            reference,
            oid,
            base_oid,
            short_oid,
            message,
            timestamp,
        });
    }
    Ok(items)
}

/// Inspects a stash commit's internal Git parents to separate **Staged** (`^1..^2`),
/// **Unstaged** (`^2..stash`), and **Untracked** (`^3` tree) files cleanly.
pub fn inspect_stash_layers(repo_root: &Path, stash_ref: &str) -> CoreResult<StashLayerPreview> {
    let stash = stash_ref.trim();
    if stash.is_empty() {
        return Err(CoreError::invalid_input("stash reference cannot be empty"));
    }

    let staged_files = diff_name_status_files(
        repo_root,
        &[
            "diff",
            "--name-status",
            &format!("{stash}^1"),
            &format!("{stash}^2"),
        ],
        StashLayerKind::Staged,
    );

    let unstaged_files = diff_name_status_files(
        repo_root,
        &["diff", "--name-status", &format!("{stash}^2"), stash],
        StashLayerKind::Unstaged,
    );

    let mut untracked_files = Vec::new();
    let third_parent = format!("{stash}^3");
    if let Ok(out) = GitCommand::in_repo(repo_root)
        .args(["ls-tree", "-r", "--name-only", &third_parent])
        .output()
        && out.success()
    {
        for line in out.stdout_lossy().lines() {
            let p = line.trim();
            if !p.is_empty() {
                untracked_files.push(StashLayerFile {
                    path: p.to_string(),
                    status: FileStatusKind::Untracked,
                    layer: StashLayerKind::Untracked,
                });
            }
        }
    }

    Ok(StashLayerPreview {
        reference: stash.to_string(),
        staged_files,
        unstaged_files,
        untracked_files,
    })
}

/// Loads the diff for a single file inside a specific stash layer (`Staged`, `Unstaged`, or
/// `Untracked`).
pub fn load_stash_layer_file_diff(
    repo_root: &Path,
    stash_ref: &str,
    layer: StashLayerKind,
    file_path: &str,
    opts: &DiffOptions,
) -> CoreResult<ComputedDiff> {
    let stash = stash_ref.trim();
    let unified = if opts.full_context {
        "--unified=999999"
    } else {
        "--unified=3"
    };

    let raw_diff = match layer {
        StashLayerKind::Staged => {
            let mut cmd = GitCommand::in_repo(repo_root).args(["diff", unified]);
            if opts.ignore_whitespace {
                cmd = cmd.arg("-w");
            }
            cmd.args([
                &format!("{stash}^1"),
                &format!("{stash}^2"),
                "--",
                file_path,
            ])
            .run_stdout_string()?
        }
        StashLayerKind::Unstaged => {
            let mut cmd = GitCommand::in_repo(repo_root).args(["diff", unified]);
            if opts.ignore_whitespace {
                cmd = cmd.arg("-w");
            }
            cmd.args([&format!("{stash}^2"), stash, "--", file_path])
                .run_stdout_string()?
        }
        StashLayerKind::Untracked => {
            let blob_spec = format!("{stash}^3:{file_path}");
            let content = GitCommand::in_repo(repo_root)
                .args(["show", &blob_spec])
                .run_stdout_string()?;
            synthesize_added_file_diff(file_path, &content)
        }
    };

    Ok(parse_unified_diff(file_path, raw_diff.as_bytes(), *opts))
}

fn is_hex_oid(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn resolve_stash_oid(
    worktree_root: &Path,
    git_dir: &Path,
    stash_ref_or_oid: &str,
) -> CoreResult<String> {
    let trimmed = stash_ref_or_oid.trim();
    if trimmed.is_empty() {
        return Err(CoreError::invalid_input("stash reference cannot be empty"));
    }
    let out = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{trimmed}^{{commit}}"),
        ])
        .run_checked()?;
    Ok(out.stdout_lossy().trim().to_string())
}

/// Checks for local working-tree obstructions (existing untracked/ignored files or directory/file
/// collisions) before applying or popping a stash.
#[allow(clippy::too_many_lines)]
pub fn check_stash_obstructions(
    repo_root: &Path,
    stash_ref_or_oid: &str,
) -> CoreResult<Vec<StashObstruction>> {
    let dirs = resolve_git_dirs(repo_root)?;
    let oid = resolve_stash_oid(&dirs.worktree_root, &dirs.git_dir, stash_ref_or_oid)?;
    let mut obstructions = Vec::new();
    let mut candidate_paths = Vec::<(String, bool)>::new();

    // 1) Untracked files saved in the 3rd parent (`<oid>^3`)
    if let Ok(out) = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["ls-tree", "-r", "-z", "--name-only", &format!("{oid}^3")])
        .output()
        && out.success()
    {
        for slice in out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
            candidate_paths.push((String::from_utf8_lossy(slice).into_owned(), true));
        }
    }

    // 2) Newly added tracked files (`<oid>^1..<oid>`)
    if let Ok(out) = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args([
            "diff",
            "--name-only",
            "--diff-filter=A",
            "-z",
            &format!("{oid}^1"),
            &oid,
        ])
        .output()
        && out.success()
    {
        for slice in out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
            candidate_paths.push((String::from_utf8_lossy(slice).into_owned(), false));
        }
    }

    let mut existing_files: Vec<(String, bool)> = Vec::new();
    for (rel, from_untracked_layer) in candidate_paths {
        let abs = dirs.worktree_root.join(&rel);
        // Directory/File collision: incoming file path is currently a directory on disk
        if abs.is_dir() {
            obstructions.push(StashObstruction {
                path: rel,
                reason: "directory exists at incoming file path (D/F collision)".to_string(),
            });
            continue;
        }
        // Directory/File collision: an ancestor component of incoming path is an existing regular file
        let mut parent_cursor = Path::new(&rel).parent();
        let mut hit_parent_file = false;
        while let Some(parent) = parent_cursor {
            if parent.as_os_str().is_empty() {
                break;
            }
            if dirs.worktree_root.join(parent).is_file() {
                obstructions.push(StashObstruction {
                    path: rel.clone(),
                    reason: format!(
                        "file `{}` blocks directory creation for incoming path (D/F collision)",
                        parent.display()
                    ),
                });
                hit_parent_file = true;
                break;
            }
            parent_cursor = parent.parent();
        }
        if hit_parent_file {
            continue;
        }

        // Collect existing local files for batched tracked/ignored checks below.
        if abs.is_file() {
            existing_files.push((rel, from_untracked_layer));
        }
    }

    if !existing_files.is_empty() {
        let mut tracked_set: HashSet<String> = HashSet::new();
        for chunk in existing_files.chunks(200) {
            let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .read_only()
                .args(["--literal-pathspecs", "ls-files", "-z", "--"]);
            for (rel, _) in chunk {
                cmd = cmd.arg(rel);
            }
            if let Ok(out) = cmd.output()
                && out.success()
            {
                for slice in out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
                    tracked_set.insert(String::from_utf8_lossy(slice).into_owned());
                }
            }
        }

        let untracked_existing: Vec<(String, bool)> = existing_files
            .into_iter()
            .filter(|(rel, _)| !tracked_set.contains(rel))
            .collect();

        if !untracked_existing.is_empty() {
            let mut ignored_set: HashSet<String> = HashSet::new();
            let stdin_paths =
                encode_nul_paths(untracked_existing.iter().map(|(rel, _)| rel.as_str()));
            if let Ok(out) = GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .read_only()
                .args(["check-ignore", "-z", "--stdin"])
                .stdin_bytes(stdin_paths)
                .output()
                && out.success()
            {
                for slice in out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
                    ignored_set.insert(String::from_utf8_lossy(slice).into_owned());
                }
            }

            for (rel, from_untracked_layer) in untracked_existing {
                let kind = if ignored_set.contains(&rel) {
                    "ignored"
                } else {
                    "untracked"
                };
                let layer_tag = if from_untracked_layer {
                    "untracked stash layer"
                } else {
                    "added file in stash"
                };
                obstructions.push(StashObstruction {
                    path: rel,
                    reason: format!("existing local {kind} file conflicts with {layer_tag}"),
                });
            }
        }
    }

    Ok(obstructions)
}

fn find_stash_reflog_for_oid(
    worktree_root: &Path,
    git_dir: &Path,
    target_oid: &str,
) -> CoreResult<String> {
    let out = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(["stash", "list", "--format=%gd%x00%H"])
        .run_stdout_string()?;
    for line in out.lines() {
        let mut parts = line.splitn(2, '\0');
        let gd = parts.next().unwrap_or("").trim();
        let oid = parts.next().unwrap_or("").trim();
        if !gd.is_empty() && (oid == target_oid || oid.starts_with(target_oid)) {
            return Ok(gd.to_string());
        }
    }
    Err(CoreError::invalid_input(format!(
        "stash commit `{target_oid}` was not found in refs/stash (it may have been dropped or shifted)"
    )))
}

/// Shared helper for applying (and optionally dropping) a stash entry pinned by OID.
fn apply_or_pop_stash(
    repo_root: &Path,
    stash_ref_or_oid: &str,
    restore_index: bool,
    drop_after_apply: bool,
) -> CoreResult<()> {
    crate::runtime::with_repo_write_lock(repo_root, |dirs| {
        let oid = resolve_stash_oid(&dirs.worktree_root, &dirs.git_dir, stash_ref_or_oid)?;
        let obstructions = check_stash_obstructions(&dirs.worktree_root, &oid)?;
        if !obstructions.is_empty() {
            let detail = obstructions
                .iter()
                .take(5)
                .map(|o| format!("`{}` ({})", o.path, o.reason))
                .collect::<Vec<_>>()
                .join(", ");
            let verb = if drop_after_apply { "pop" } else { "apply" };
            return Err(CoreError::invalid_input(format!(
                "cannot {verb} stash due to local working-tree obstruction(s): {detail}"
            )));
        }

        let mut cmd = dirs.git_command().args(["stash", "apply"]);
        if restore_index {
            cmd = cmd.arg("--index");
        }
        cmd.arg(&oid).run_checked()?;

        if drop_after_apply {
            let reflog_ref = find_stash_reflog_for_oid(&dirs.worktree_root, &dirs.git_dir, &oid)?;
            dirs.git_command()
                .args(["stash", "drop", &reflog_ref])
                .run_checked()?;
        }
        Ok(())
    })
}

/// Applies a stash entry pinned by OID with an explicit `restore_index` (`--index`) toggle.
/// Performs an obstruction pre-check and NEVER silently retries without `--index` on failure.
pub fn apply_stash_with_options(
    repo_root: &Path,
    stash_ref_or_oid: &str,
    restore_index: bool,
) -> CoreResult<()> {
    apply_or_pop_stash(repo_root, stash_ref_or_oid, restore_index, false)
}

/// Applies a stash entry (defaults to `restore_index = false`; use [`apply_stash_with_options`]
/// when the user explicitly requests `--index`).
pub fn apply_stash(repo_root: &Path, stash_ref_or_oid: &str) -> CoreResult<()> {
    apply_stash_with_options(repo_root, stash_ref_or_oid, false)
}

/// Applies a stash entry pinned by OID with explicit `restore_index` (`--index`) and drops ONLY
/// the verified matching reflog entry upon clean success (never drops on conflict/failure and
/// never blindly retries without `--index`).
pub fn pop_stash_with_options(
    repo_root: &Path,
    stash_ref_or_oid: &str,
    restore_index: bool,
) -> CoreResult<()> {
    apply_or_pop_stash(repo_root, stash_ref_or_oid, restore_index, true)
}

/// Pops a stash entry (defaults to `restore_index = false`; use [`pop_stash_with_options`]
/// when the user explicitly requests `--index`).
pub fn pop_stash(repo_root: &Path, stash_ref_or_oid: &str) -> CoreResult<()> {
    pop_stash_with_options(repo_root, stash_ref_or_oid, false)
}

/// Drops a stash entry permanently by verifying its commit OID against the current reflog under
/// the repository write lock (preventing positional `stash@{N}` index-shift accidents).
pub fn drop_stash(repo_root: &Path, stash_ref_or_oid: &str) -> CoreResult<()> {
    crate::runtime::with_repo_write_lock(repo_root, |dirs| {
        let reflog_ref = if is_hex_oid(stash_ref_or_oid.trim()) {
            find_stash_reflog_for_oid(&dirs.worktree_root, &dirs.git_dir, stash_ref_or_oid.trim())?
        } else {
            let oid = resolve_stash_oid(&dirs.worktree_root, &dirs.git_dir, stash_ref_or_oid)?;
            find_stash_reflog_for_oid(&dirs.worktree_root, &dirs.git_dir, &oid)?
        };
        dirs.git_command()
            .args(["stash", "drop", &reflog_ref])
            .run_checked()?;
        Ok(())
    })
}

/// Recovers a stash onto a brand new branch created from the stash's original base commit
/// (`git stash branch <branch_name> <stash_ref>`).
pub fn branch_from_stash(
    repo_root: &Path,
    stash_ref: &str,
    new_branch_name: &str,
) -> CoreResult<()> {
    let branch = new_branch_name.trim();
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

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["stash", "branch", branch, stash_ref])
        .run_checked()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Independent Patch Shelf (`<git-common-dir>/gitrust-shelf/`)
// ---------------------------------------------------------------------------

/// Resolves the repository's shelf storage directory (`<git-common-dir>/gitrust-shelf`).
pub fn shelf_root_dir(repo_root: &Path) -> CoreResult<PathBuf> {
    let dirs = resolve_git_dirs(repo_root)?;
    Ok(dirs.common_dir.join("gitrust-shelf"))
}

/// Shelves selected working-tree files into `<git-common-dir>/gitrust-shelf/<id>/` without
/// modifying `refs/stash`. Optionally reverts those files in the working tree afterwards.
#[allow(clippy::too_many_lines)]
pub fn shelve_selected_files(
    repo_root: &Path,
    title: &str,
    paths: &[String],
    revert_working_tree: bool,
) -> CoreResult<ShelfEntry> {
    if paths.is_empty() {
        return Err(CoreError::invalid_input(
            "select at least one file to shelve",
        ));
    }

    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // Validate all requested paths upfront before creating the shelf directory.
    for rel_path in paths {
        let _ = validate_worktree_relative_path(rel_path)?;
    }

    let status = read_working_tree_status(&dirs.worktree_root)?;
    let status_map: std::collections::HashMap<&str, &StatusEntry> = status
        .entries
        .iter()
        .map(|e| (e.path.as_str(), e))
        .collect();

    let has_head = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?
        .success();
    let diff_base = if has_head {
        "HEAD".to_string()
    } else {
        empty_tree_oid(&dirs.worktree_root, &dirs.git_dir)?
    };

    let branch = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["symbolic-ref", "--short", "HEAD"])
        .run_stdout_string()
        .map_or_else(|_| "HEAD".to_string(), |s| s.trim().to_string());

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let id = format!("shelf-{now}-{nanos:09}");

    let shelf_dir = dirs.common_dir.join("gitrust-shelf").join(&id);
    let patches_dir = shelf_dir.join("patches");
    let untracked_dir = shelf_dir.join("untracked");
    std::fs::create_dir_all(&patches_dir)
        .map_err(|e| CoreError::io("creating shelf patches directory", e))?;
    std::fs::create_dir_all(&untracked_dir)
        .map_err(|e| CoreError::io("creating shelf untracked directory", e))?;

    let mut tracked_diff_paths = Vec::new();
    let mut head_revert_paths = Vec::new();
    let mut added_revert_paths = Vec::new();
    let mut untracked_paths = Vec::new();
    let mut file_records = Vec::new();

    for (idx, rel_path) in paths.iter().enumerate() {
        let clean_rel = validate_worktree_relative_path(rel_path)?;
        let status_entry = status_map.get(rel_path.as_str()).copied();
        let kind = status_entry.map_or(FileStatusKind::Modified, StatusEntry::primary_status);
        let is_untracked = status_entry.is_some_and(|e| e.is_untracked);
        if is_untracked {
            let src = resolve_nofollow_leaf(&dirs.worktree_root, rel_path)?;
            let dst = untracked_dir.join(&clean_rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| CoreError::io("creating untracked shelf parent dir", e))?;
            }
            if src.is_file() {
                std::fs::copy(&src, &dst)
                    .map_err(|e| CoreError::io("copying untracked file to shelf", e))?;
            }
            untracked_paths.push(rel_path.clone());
        } else {
            let mut diff_cmd = GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .read_only()
                .args(["diff", "--binary", diff_base.as_str(), "--"]);
            if let Some(orig) = status_entry.and_then(|e| e.orig_path.as_deref()) {
                diff_cmd = diff_cmd.arg(orig);
                tracked_diff_paths.push(orig.to_string());
                if has_head {
                    head_revert_paths.push(orig.to_string());
                }
            }
            diff_cmd = diff_cmd.arg(rel_path);
            let patch_bytes = diff_cmd.run_checked()?.stdout;
            std::fs::write(patches_dir.join(format!("{idx}.patch")), &patch_bytes)
                .map_err(|e| CoreError::io("writing per-file shelf patch", e))?;
            tracked_diff_paths.push(rel_path.clone());

            let is_staged_new = !has_head
                || status_entry.is_some_and(|e| {
                    matches!(
                        e.index_status,
                        Some(
                            FileStatusKind::Added
                                | FileStatusKind::Renamed
                                | FileStatusKind::Copied
                        )
                    )
                });
            if is_staged_new {
                added_revert_paths.push(rel_path.clone());
            } else {
                head_revert_paths.push(rel_path.clone());
            }
        }
        file_records.push(ShelfFileRecord {
            path: rel_path.clone(),
            status: status_code(kind).to_string(),
            is_untracked,
        });
    }

    if !tracked_diff_paths.is_empty() {
        let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .read_only()
            .args(["diff", "--binary", diff_base.as_str(), "--"]);
        for p in &tracked_diff_paths {
            cmd = cmd.arg(p);
        }
        let combined_patch = cmd.run_checked()?.stdout;
        std::fs::write(shelf_dir.join("combined.patch"), &combined_patch)
            .map_err(|e| CoreError::io("writing combined shelf patch", e))?;
    }

    let clean_title = if title.trim().is_empty() {
        format!("Shelf ({} file(s))", file_records.len())
    } else {
        title.trim().to_string()
    };

    let entry = ShelfEntry {
        id,
        title: clean_title,
        branch,
        created_at: now,
        files: file_records,
    };

    let json = serde_json::to_string_pretty(&entry)
        .map_err(|e| CoreError::persistence("serializing shelf metadata", e.to_string()))?;
    std::fs::write(shelf_dir.join("meta.json"), json)
        .map_err(|e| CoreError::io("writing shelf meta.json", e))?;

    if revert_working_tree {
        if !head_revert_paths.is_empty() {
            let stdin_paths = encode_nul_paths(head_revert_paths.iter().map(String::as_str));
            GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .args([
                    "--literal-pathspecs",
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ])
                .stdin_bytes(stdin_paths)
                .run_checked()?;
        }
        if !added_revert_paths.is_empty() {
            let stdin_paths = encode_nul_paths(added_revert_paths.iter().map(String::as_str));
            GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .args([
                    "--literal-pathspecs",
                    "rm",
                    "-f",
                    "-q",
                    "--ignore-unmatch",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ])
                .stdin_bytes(stdin_paths)
                .run_checked()?;
        }
        for p in &untracked_paths {
            let target = resolve_nofollow_leaf(&dirs.worktree_root, p)?;
            if let Err(err) = std::fs::remove_file(&target)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                return Err(CoreError::io(
                    format!("removing shelved untracked file `{p}`"),
                    err,
                ));
            }
        }
    }

    Ok(entry)
}

/// Lists all independent Patch Shelf entries sorted newest-first.
pub fn list_shelves(repo_root: &Path) -> CoreResult<Vec<ShelfEntry>> {
    let root = shelf_root_dir(repo_root)?;
    if !root.is_dir() {
        return Ok(Vec::new());
    }

    let mut shelves = Vec::new();
    let entries = std::fs::read_dir(&root)
        .map_err(|e| CoreError::io("reading gitrust-shelf directory", e))?;
    for entry in entries.flatten() {
        let meta_path = entry.path().join("meta.json");
        if !meta_path.is_file() {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(&meta_path)
            && let Ok(parsed) = serde_json::from_str::<ShelfEntry>(&raw)
        {
            shelves.push(parsed);
        }
    }
    shelves.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(shelves)
}

/// Loads the diff preview of a single file stored in a Patch Shelf entry.
pub fn load_shelf_file_diff(
    repo_root: &Path,
    shelf_id: &str,
    file_path: &str,
    opts: &DiffOptions,
) -> CoreResult<ComputedDiff> {
    let safe_id = validate_safe_single_segment(shelf_id, "shelf_id")?;
    let shelf_dir = shelf_root_dir(repo_root)?.join(safe_id);
    let meta_raw = std::fs::read_to_string(shelf_dir.join("meta.json"))
        .map_err(|e| CoreError::io("reading shelf meta.json", e))?;
    let entry: ShelfEntry = serde_json::from_str(&meta_raw)
        .map_err(|e| CoreError::persistence("parsing shelf meta.json", e.to_string()))?;

    let Some((idx, rec)) = entry
        .files
        .iter()
        .enumerate()
        .find(|(_, f)| f.path == file_path)
    else {
        return Err(CoreError::invalid_input(format!(
            "file '{file_path}' not found in shelf '{safe_id}'"
        )));
    };

    let raw_diff: Vec<u8> = if rec.is_untracked {
        let clean_rel = validate_worktree_relative_path(&rec.path)?;
        let stored = shelf_dir.join("untracked").join(&clean_rel);
        let bytes = std::fs::read(&stored)
            .map_err(|e| CoreError::io("reading shelved untracked file", e))?;
        match std::str::from_utf8(&bytes) {
            Ok(content) if !bytes.contains(&0) => {
                synthesize_added_file_diff(&rec.path, content).into_bytes()
            }
            _ => format!(
                "diff --git a/{p} b/{p}\nnew file mode 100644\nBinary files /dev/null and b/{p} differ\n",
                p = rec.path
            )
            .into_bytes(),
        }
    } else {
        let patch_path = shelf_dir.join("patches").join(format!("{idx}.patch"));
        std::fs::read(&patch_path).map_err(|e| CoreError::io("reading shelved file patch", e))?
    };

    Ok(parse_unified_diff(file_path, &raw_diff, *opts))
}

/// Applies a shelf patch file via `git apply --3way`, checking for conflicts/unmerged entries
/// before ever considering a fallback so `--3way` conflicts are never clobbered by plain `git apply`.
fn apply_shelf_patch_file(dirs: &ResolvedGitDirs, patch_path: &Path) -> CoreResult<()> {
    let three_way = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["apply", "--3way"])
        .path_arg(patch_path)
        .output()?;
    if three_way.success() {
        return Ok(());
    }

    let stderr = three_way.stderr_lossy();
    let unmerged = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["ls-files", "-u"])
        .output()
        .map_or_else(|_| String::new(), |o| o.stdout_lossy());
    let in_progress_conflict = detect_in_progress_op_with_dirs(dirs)
        .ok()
        .flatten()
        .is_some_and(|op| !op.conflicted_files.is_empty());
    let left_conflicts =
        !unmerged.trim().is_empty() || in_progress_conflict || stderr.contains("with conflicts");

    if left_conflicts {
        return Err(CoreError::GitCommandFailed {
            command: "git apply --3way".to_string(),
            exit_code: three_way.exit_code,
            stderr: format!(
                "Shelf patch applied with merge conflicts — resolve them in Conflict Resolver (shelf was kept intact).\n{}",
                redact_sensitive_text(stderr.trim())
            ),
        });
    }

    // Only fall back to plain `git apply` when `--3way` refused without modifying files due to
    // missing index/blob context (e.g., unborn repository or missing base blobs).
    if stderr.contains("does not exist in index") || stderr.contains("lacks necessary blobs") {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args(["apply"])
            .path_arg(patch_path)
            .run_checked()?;
        return Ok(());
    }

    Err(CoreError::GitCommandFailed {
        command: "git apply --3way".to_string(),
        exit_code: three_way.exit_code,
        stderr: redact_sensitive_text(stderr.trim()),
    })
}

/// Copies a shelved untracked file back to `dst` using atomic `create_new(true)` so existing
/// local files or symlinks are never silently overwritten.
fn restore_untracked_file_no_clobber(src: &Path, dst: &Path, rel_path: &str) -> CoreResult<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| CoreError::io("creating parent dir for restored file", e))?;
    }
    let mut src_file =
        File::open(src).map_err(|e| CoreError::io("opening shelved untracked file", e))?;
    let mut dst_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                CoreError::invalid_input(format!(
                    "cannot restore shelved untracked file `{rel_path}` because a file already exists at that path"
                ))
            } else {
                CoreError::io("creating restored untracked file", e)
            }
        })?;
    if let Err(e) = io::copy(&mut src_file, &mut dst_file) {
        drop(dst_file);
        let _ = std::fs::remove_file(dst);
        return Err(CoreError::io("restoring shelved untracked file", e));
    }
    Ok(())
}

/// Restores a Patch Shelf bundle back into the working tree (`git apply --3way` for tracked
/// patches + copying untracked files back). Removes the shelf when `keep_shelf` is `false`.
pub fn restore_shelf(repo_root: &Path, shelf_id: &str, keep_shelf: bool) -> CoreResult<()> {
    let safe_id = validate_safe_single_segment(shelf_id, "shelf_id")?;
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let shelf_dir = dirs.common_dir.join("gitrust-shelf").join(safe_id);
    let meta_raw = std::fs::read_to_string(shelf_dir.join("meta.json"))
        .map_err(|e| CoreError::io("reading shelf meta.json", e))?;
    let entry: ShelfEntry = serde_json::from_str(&meta_raw)
        .map_err(|e| CoreError::persistence("parsing shelf meta.json", e.to_string()))?;

    // Validate all untracked target paths and reject overwriting existing local files upfront.
    for rec in &entry.files {
        if rec.is_untracked {
            let dst = resolve_nofollow_leaf(&dirs.worktree_root, &rec.path)?;
            if std::fs::symlink_metadata(&dst).is_ok() {
                return Err(CoreError::invalid_input(format!(
                    "cannot restore shelved untracked file `{}` because a file already exists at that path",
                    rec.path
                )));
            }
        }
    }

    let combined_patch = shelf_dir.join("combined.patch");
    if combined_patch.is_file() {
        let meta = std::fs::metadata(&combined_patch)
            .map_err(|e| CoreError::io("stat combined shelf patch", e))?;
        if meta.len() > 0 {
            apply_shelf_patch_file(&dirs, &combined_patch)?;
        }
    }

    for rec in &entry.files {
        if rec.is_untracked {
            let clean_rel = validate_worktree_relative_path(&rec.path)?;
            let src = shelf_dir.join("untracked").join(&clean_rel);
            let dst = resolve_nofollow_leaf(&dirs.worktree_root, &rec.path)?;
            if src.is_file() {
                restore_untracked_file_no_clobber(&src, &dst, &rec.path)?;
            }
        }
    }

    if !keep_shelf && shelf_dir.exists() {
        std::fs::remove_dir_all(&shelf_dir)
            .map_err(|e| CoreError::io("deleting shelf directory", e))?;
    }
    Ok(())
}

/// Selectively restores only `selected_paths` from a Patch Shelf bundle into the working tree.
/// Automatically keeps the shelf intact when a partial subset of files is restored.
pub fn restore_shelf_files(
    repo_root: &Path,
    shelf_id: &str,
    selected_paths: &[String],
    keep_shelf: bool,
) -> CoreResult<usize> {
    if selected_paths.is_empty() {
        return Err(CoreError::invalid_input(
            "select at least one file to unshelve",
        ));
    }
    let safe_id = validate_safe_single_segment(shelf_id, "shelf_id")?;
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let shelf_dir = dirs.common_dir.join("gitrust-shelf").join(safe_id);
    let meta_raw = std::fs::read_to_string(shelf_dir.join("meta.json"))
        .map_err(|e| CoreError::io("reading shelf meta.json", e))?;
    let entry: ShelfEntry = serde_json::from_str(&meta_raw)
        .map_err(|e| CoreError::persistence("parsing shelf meta.json", e.to_string()))?;

    let wanted: std::collections::BTreeSet<&str> =
        selected_paths.iter().map(String::as_str).collect();
    let matched: Vec<(usize, &ShelfFileRecord)> = entry
        .files
        .iter()
        .enumerate()
        .filter(|(_, rec)| wanted.contains(rec.path.as_str()))
        .collect();
    if matched.is_empty() {
        return Err(CoreError::invalid_input(
            "none of the selected paths exist in this shelf",
        ));
    }

    // Validate all untracked destinations and ensure no existing local file will be clobbered.
    for (_, rec) in &matched {
        if rec.is_untracked {
            let dst = resolve_nofollow_leaf(&dirs.worktree_root, &rec.path)?;
            if std::fs::symlink_metadata(&dst).is_ok() {
                return Err(CoreError::invalid_input(format!(
                    "cannot restore shelved untracked file `{}` because a file already exists at that path",
                    rec.path
                )));
            }
        }
    }

    let mut restored_count = 0usize;
    for (idx, rec) in &matched {
        if rec.is_untracked {
            let clean_rel = validate_worktree_relative_path(&rec.path)?;
            let src = shelf_dir.join("untracked").join(&clean_rel);
            let dst = resolve_nofollow_leaf(&dirs.worktree_root, &rec.path)?;
            if src.is_file() {
                restore_untracked_file_no_clobber(&src, &dst, &rec.path)?;
                restored_count += 1;
            }
        } else {
            let patch_path = shelf_dir.join("patches").join(format!("{idx}.patch"));
            if patch_path.is_file() && std::fs::metadata(&patch_path).is_ok_and(|m| m.len() > 0) {
                apply_shelf_patch_file(&dirs, &patch_path)?;
                restored_count += 1;
            }
        }
    }

    let is_partial = matched.len() < entry.files.len();
    if !keep_shelf && !is_partial && shelf_dir.exists() {
        std::fs::remove_dir_all(&shelf_dir)
            .map_err(|e| CoreError::io("deleting shelf directory", e))?;
    }

    Ok(restored_count)
}

/// Permanently deletes an independent Patch Shelf bundle.
pub fn delete_shelf(repo_root: &Path, shelf_id: &str) -> CoreResult<()> {
    let safe_id = validate_safe_single_segment(shelf_id, "shelf_id")?;
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let shelf_dir = dirs.common_dir.join("gitrust-shelf").join(safe_id);
    if shelf_dir.exists() {
        std::fs::remove_dir_all(&shelf_dir)
            .map_err(|e| CoreError::io("deleting shelf directory", e))?;
    }
    Ok(())
}

fn diff_name_status_files(
    repo_root: &Path,
    args: &[&str],
    layer: StashLayerKind,
) -> Vec<StashLayerFile> {
    let Ok(out) = GitCommand::in_repo(repo_root).args(args).output() else {
        return Vec::new();
    };
    if !out.success() {
        return Vec::new();
    }
    let mut files = Vec::new();
    for line in out.stdout_lossy().lines() {
        let mut parts = line.split('\t');
        let Some(code) = parts.next() else { continue };
        let path = match (parts.next(), parts.next()) {
            (Some(_), Some(new_p)) => new_p,
            (Some(p), None) => p,
            _ => continue,
        };
        let status = match code.chars().next().unwrap_or('M') {
            'A' => FileStatusKind::Added,
            'D' => FileStatusKind::Deleted,
            'R' | 'C' => FileStatusKind::Renamed,
            'U' => FileStatusKind::Conflicted,
            _ => FileStatusKind::Modified,
        };
        files.push(StashLayerFile {
            path: path.to_string(),
            status,
            layer,
        });
    }
    files
}

fn synthesize_added_file_diff(path: &str, content: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let count = lines.len();
    let mut diff = format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{count} @@\n"
    );
    for line in lines {
        diff.push('+');
        diff.push_str(line);
        diff.push('\n');
    }
    diff
}

const fn status_code(kind: FileStatusKind) -> &'static str {
    kind.badge()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(dir: &Path, args: &[&str]) -> String {
        GitCommand::in_repo(dir)
            .args(args.iter().copied())
            .run_checked()
            .expect("git command should succeed")
            .stdout_lossy()
            .trim()
            .to_string()
    }

    fn mk_repo(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("gitrust_p19_{tag}_{}_{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-b", "main"]);
        git(&dir, &["config", "user.name", "Tester"]);
        git(&dir, &["config", "user.email", "tester@example.com"]);
        git(&dir, &["config", "core.autocrlf", "false"]);
        fs::write(dir.join("a.txt"), "a1\n").unwrap();
        fs::write(dir.join("b.txt"), "b1\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-m", "init"]);
        dir
    }

    #[test]
    fn fast_empty_probe_oid_pinning_obstructions_and_selective_unshelve_work() {
        let root = mk_repo("hardening");
        let base_head = git(&root, &["rev-parse", "HEAD"]);

        // 1. Zero-subprocess empty stash probe
        assert!(!has_any_stash_fast(&root).unwrap());
        assert!(list_stashes_detailed(&root).unwrap().is_empty());

        // 2. Save stash #1 (including an untracked file) and stash #2
        fs::write(root.join("a.txt"), "a1\na_stash1\n").unwrap();
        fs::write(root.join("new_untracked.txt"), "untracked_from_stash1\n").unwrap();
        save_stash(&root, Some("first stash"), true, false).unwrap();
        assert!(has_any_stash_fast(&root).unwrap());

        let list1 = list_stashes_detailed(&root).unwrap();
        assert_eq!(list1.len(), 1);
        assert_eq!(list1[0].base_oid, base_head);
        let stash1_oid = list1[0].oid.clone();

        // Push stash #2 so stash #1 shifts from stash@{0} -> stash@{1}
        fs::write(root.join("b.txt"), "b1\nb_stash2\n").unwrap();
        save_stash(&root, Some("second stash"), false, false).unwrap();
        let list2 = list_stashes_detailed(&root).unwrap();
        assert_eq!(list2.len(), 2);
        assert_eq!(list2[1].oid, stash1_oid);

        // 3. Obstruction pre-check catches local untracked file blocking stash1 apply
        fs::write(root.join("new_untracked.txt"), "local blocker\n").unwrap();
        let obstructions = check_stash_obstructions(&root, &stash1_oid).unwrap();
        assert!(
            obstructions.iter().any(|o| o.path == "new_untracked.txt"),
            "expected obstruction on new_untracked.txt, got {obstructions:?}"
        );
        assert!(
            apply_stash_with_options(&root, &stash1_oid, false).is_err(),
            "apply must refuse when obstructed"
        );
        fs::remove_file(root.join("new_untracked.txt")).unwrap();

        // 4. OID-pinned drop deletes stash #1 specifically (leaving stash #2 intact!)
        drop_stash(&root, &stash1_oid).unwrap();
        let list_after_drop = list_stashes_detailed(&root).unwrap();
        assert_eq!(list_after_drop.len(), 1);
        assert!(list_after_drop[0].message.contains("second stash"));

        // 5. Selective per-file unshelve keeps shelf intact when partial subset restored
        fs::write(root.join("a.txt"), "a1\nshelved_a\n").unwrap();
        fs::write(root.join("b.txt"), "b1\nshelved_b\n").unwrap();
        let shelf = shelve_selected_files(
            &root,
            "two files",
            &["a.txt".to_string(), "b.txt".to_string()],
            true,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a1\n");
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "b1\n");

        // Restore ONLY a.txt with keep_shelf = false -> shelf MUST stay because b.txt wasn't restored!
        let count = restore_shelf_files(&root, &shelf.id, &["a.txt".to_string()], false).unwrap();
        assert_eq!(count, 1);
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "a1\nshelved_a\n"
        );
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "b1\n");
        assert_eq!(
            list_shelves(&root).unwrap().len(),
            1,
            "partial unshelve must keep shelf entry"
        );

        // Restoring both files with keep_shelf = false removes the shelf cleanly.
        git(&root, &["checkout", "HEAD", "--", "a.txt"]);
        let count_all = restore_shelf_files(
            &root,
            &shelf.id,
            &["a.txt".to_string(), "b.txt".to_string()],
            false,
        )
        .unwrap();
        assert_eq!(count_all, 2);
        assert!(list_shelves(&root).unwrap().is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn shelf_preserves_binary_patches_reverts_added_files_detects_3way_conflicts_and_no_clobber() {
        let root = mk_repo("binary_added_conflict");
        let original_bin: Vec<u8> =
            vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff];
        let modified_bin: Vec<u8> = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0xde, 0xad, 0xbe, 0xef,
        ];
        let latin1_orig: Vec<u8> = b"header\ncaf\xe9 \xff old\n".to_vec();
        let latin1_mod: Vec<u8> = b"header\ncaf\xe9 \xff \x80 new\n".to_vec();

        fs::write(root.join("img.bin"), &original_bin).unwrap();
        fs::write(root.join("latin1.txt"), &latin1_orig).unwrap();
        fs::write(root.join("conflict.txt"), "line1\nbase\nline3\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "base"]);

        // 1. Binary + non-UTF-8 text + staged Added file + untracked file shelved with revert=true.
        fs::write(root.join("img.bin"), &modified_bin).unwrap();
        fs::write(root.join("latin1.txt"), &latin1_mod).unwrap();
        fs::write(root.join("staged_added.txt"), "newly staged file\n").unwrap();
        git(&root, &["add", "staged_added.txt"]);
        fs::write(root.join("local_note.txt"), "shelved untracked\n").unwrap();

        let shelf = shelve_selected_files(
            &root,
            "binary and added",
            &[
                "img.bin".to_string(),
                "latin1.txt".to_string(),
                "staged_added.txt".to_string(),
                "local_note.txt".to_string(),
            ],
            true,
        )
        .expect("shelve binary + added + untracked");

        // Verify revert restored tracked files and removed both staged_added and untracked.
        assert_eq!(fs::read(root.join("img.bin")).unwrap(), original_bin);
        assert_eq!(fs::read(root.join("latin1.txt")).unwrap(), latin1_orig);
        assert!(!root.join("staged_added.txt").exists());
        assert!(!root.join("local_note.txt").exists());
        assert!(read_working_tree_status(&root).unwrap().entries.is_empty());

        // Previewing a non-UTF-8 patch in shelf must succeed without UTF-8 I/O failure.
        let _ = load_shelf_file_diff(&root, &shelf.id, "latin1.txt", &DiffOptions::default())
            .expect("load non-UTF-8 shelf file diff");

        // 2. Existing local file at untracked destination must block restore (no silent overwrite!).
        fs::write(root.join("local_note.txt"), "precious local work\n").unwrap();
        let clobber_err = restore_shelf(&root, &shelf.id, false);
        assert!(
            matches!(clobber_err, Err(CoreError::InvalidInput { .. })),
            "restore must refuse to overwrite existing local file: {clobber_err:?}"
        );
        assert_eq!(
            fs::read_to_string(root.join("local_note.txt")).unwrap(),
            "precious local work\n"
        );
        assert_eq!(list_shelves(&root).unwrap().len(), 1);
        fs::remove_file(root.join("local_note.txt")).unwrap();

        // 3. Clean restore must reproduce binary and non-UTF-8 bytes byte-for-byte.
        restore_shelf(&root, &shelf.id, false).expect("restore binary shelf");
        assert_eq!(fs::read(root.join("img.bin")).unwrap(), modified_bin);
        assert_eq!(fs::read(root.join("latin1.txt")).unwrap(), latin1_mod);
        assert_eq!(
            fs::read_to_string(root.join("staged_added.txt")).unwrap(),
            "newly staged file\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("local_note.txt")).unwrap(),
            "shelved untracked\n"
        );

        // 4. Conflicting `--3way` restore must detect conflict, keep shelf, and leave conflict markers.
        git(&root, &["checkout", "HEAD", "--", "img.bin", "latin1.txt"]);
        let _ = fs::remove_file(root.join("staged_added.txt"));
        let _ = fs::remove_file(root.join("local_note.txt"));
        fs::write(root.join("conflict.txt"), "line1\nshelved change\nline3\n").unwrap();
        let conflict_shelf =
            shelve_selected_files(&root, "conflict shelf", &["conflict.txt".to_string()], true)
                .expect("shelve conflict.txt");

        // Commit a conflicting change on conflict.txt before restoring shelf.
        fs::write(root.join("conflict.txt"), "line1\nmainline change\nline3\n").unwrap();
        git(&root, &["add", "conflict.txt"]);
        git(&root, &["commit", "-m", "diverging edit"]);

        let conflict_res = restore_shelf(&root, &conflict_shelf.id, false);
        let Err(CoreError::GitCommandFailed { stderr, .. }) = conflict_res else {
            panic!("expected conflict error from restore_shelf, got {conflict_res:?}");
        };
        assert!(
            stderr.contains("merge conflicts"),
            "expected explicit merge-conflict message, got: {stderr}"
        );
        assert_eq!(
            list_shelves(&root).unwrap().len(),
            1,
            "shelf must be preserved when --3way leaves conflicts"
        );
        let conflicted_text = fs::read_to_string(root.join("conflict.txt")).unwrap();
        assert!(
            conflicted_text.contains("<<<<<<<") && conflicted_text.contains(">>>>>>>"),
            "conflict markers from --3way must remain intact: {conflicted_text}"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
