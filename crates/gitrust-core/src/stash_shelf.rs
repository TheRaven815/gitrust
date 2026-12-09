//! Unified Stash manager (separate Staged / Unstaged / Untracked layer diff inspection from
//! original Git objects + `stash branch`) and Independent Patch Shelf stored under
//! `<git-common-dir>/gitrust-shelf/` without ever touching `refs/stash`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::diff::{ComputedDiff, DiffOptions, parse_unified_diff};
use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::status::{FileStatusKind, read_working_tree_status};
use crate::worktree::resolve_git_dirs;

/// Detailed Git stash record from `git stash list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailedStashEntry {
    pub index: usize,
    pub reference: String,
    pub oid: String,
    pub short_oid: String,
    pub message: String,
    pub timestamp: i64,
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
    let mut cmd = GitCommand::in_repo(repo_root).args(["stash", "push"]);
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

/// Lists all Git stash entries with OID, reference (`stash@{N}`), timestamp, and subject.
pub fn list_stashes_detailed(repo_root: &Path) -> CoreResult<Vec<DetailedStashEntry>> {
    let out = GitCommand::in_repo(repo_root)
        .args(["stash", "list", "--format=%gd%x00%H%x00%at%x00%gs"])
        .run_stdout_string()?;

    let mut items = Vec::new();
    for (index, line) in out.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, '\0');
        let reference = parts.next().unwrap_or("").trim().to_string();
        let oid = parts.next().unwrap_or("").trim().to_string();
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

/// Applies a stash entry (`git stash apply --index` with fallback to `git stash apply`).
pub fn apply_stash(repo_root: &Path, stash_ref: &str) -> CoreResult<()> {
    let with_index = GitCommand::in_repo(repo_root)
        .args(["stash", "apply", "--index", stash_ref])
        .output()?;
    if with_index.success() {
        return Ok(());
    }
    GitCommand::in_repo(repo_root)
        .args(["stash", "apply", stash_ref])
        .run_checked()?;
    Ok(())
}

/// Pops a stash entry (`git stash pop --index` with fallback to `git stash pop`).
pub fn pop_stash(repo_root: &Path, stash_ref: &str) -> CoreResult<()> {
    let with_index = GitCommand::in_repo(repo_root)
        .args(["stash", "pop", "--index", stash_ref])
        .output()?;
    if with_index.success() {
        return Ok(());
    }
    GitCommand::in_repo(repo_root)
        .args(["stash", "pop", stash_ref])
        .run_checked()?;
    Ok(())
}

/// Drops a stash entry permanently (`git stash drop`).
pub fn drop_stash(repo_root: &Path, stash_ref: &str) -> CoreResult<()> {
    GitCommand::in_repo(repo_root)
        .args(["stash", "drop", stash_ref])
        .run_checked()?;
    Ok(())
}

/// Recovers a stash onto a brand new branch created from the stash's original base commit
/// (`git stash branch <branch_name> <stash_ref>`).
pub fn branch_from_stash(
    repo_root: &Path,
    stash_ref: &str,
    new_branch_name: &str,
) -> CoreResult<()> {
    let branch = new_branch_name.trim();
    if branch.is_empty() {
        return Err(CoreError::invalid_input("branch name cannot be empty"));
    }
    GitCommand::in_repo(repo_root)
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

    let status = read_working_tree_status(repo_root)?;
    let status_map: std::collections::HashMap<&str, FileStatusKind> = status
        .entries
        .iter()
        .map(|e| (e.path.as_str(), e.primary_status()))
        .collect();

    let branch = GitCommand::in_repo(repo_root)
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

    let shelf_dir = shelf_root_dir(repo_root)?.join(&id);
    let patches_dir = shelf_dir.join("patches");
    let untracked_dir = shelf_dir.join("untracked");
    std::fs::create_dir_all(&patches_dir)
        .map_err(|e| CoreError::io("creating shelf patches directory", e))?;
    std::fs::create_dir_all(&untracked_dir)
        .map_err(|e| CoreError::io("creating shelf untracked directory", e))?;

    let mut tracked_paths = Vec::new();
    let mut untracked_paths = Vec::new();
    let mut file_records = Vec::new();

    for (idx, rel_path) in paths.iter().enumerate() {
        let kind = status_map
            .get(rel_path.as_str())
            .copied()
            .unwrap_or(FileStatusKind::Modified);
        let is_untracked = kind == FileStatusKind::Untracked;
        if is_untracked {
            let src = repo_root.join(rel_path);
            let dst = untracked_dir.join(rel_path);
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
            let patch = GitCommand::in_repo(repo_root)
                .args(["diff", "--binary", "HEAD", "--", rel_path])
                .run_stdout_string()?;
            std::fs::write(patches_dir.join(format!("{idx}.patch")), &patch)
                .map_err(|e| CoreError::io("writing per-file shelf patch", e))?;
            tracked_paths.push(rel_path.clone());
        }
        file_records.push(ShelfFileRecord {
            path: rel_path.clone(),
            status: status_code(kind).to_string(),
            is_untracked,
        });
    }

    if !tracked_paths.is_empty() {
        let mut cmd = GitCommand::in_repo(repo_root).args(["diff", "--binary", "HEAD", "--"]);
        for p in &tracked_paths {
            cmd = cmd.arg(p);
        }
        let combined_patch = cmd.run_stdout_string()?;
        std::fs::write(shelf_dir.join("combined.patch"), combined_patch)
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
        if !tracked_paths.is_empty() {
            let mut cmd = GitCommand::in_repo(repo_root).args(["checkout", "HEAD", "--"]);
            for p in &tracked_paths {
                cmd = cmd.arg(p);
            }
            let _ = cmd.output();
        }
        for p in &untracked_paths {
            let _ = std::fs::remove_file(repo_root.join(p));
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
    let shelf_dir = shelf_root_dir(repo_root)?.join(shelf_id);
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
            "file '{file_path}' not found in shelf '{shelf_id}'"
        )));
    };

    let raw_diff = if rec.is_untracked {
        let stored = shelf_dir.join("untracked").join(&rec.path);
        let content = std::fs::read_to_string(&stored)
            .map_err(|e| CoreError::io("reading shelved untracked file", e))?;
        synthesize_added_file_diff(&rec.path, &content)
    } else {
        let patch_path = shelf_dir.join("patches").join(format!("{idx}.patch"));
        std::fs::read_to_string(&patch_path)
            .map_err(|e| CoreError::io("reading shelved file patch", e))?
    };

    Ok(parse_unified_diff(file_path, raw_diff.as_bytes(), *opts))
}

/// Restores a Patch Shelf bundle back into the working tree (`git apply --3way` for tracked
/// patches + copying untracked files back). Removes the shelf when `keep_shelf` is `false`.
pub fn restore_shelf(repo_root: &Path, shelf_id: &str, keep_shelf: bool) -> CoreResult<()> {
    let shelf_dir = shelf_root_dir(repo_root)?.join(shelf_id);
    let meta_raw = std::fs::read_to_string(shelf_dir.join("meta.json"))
        .map_err(|e| CoreError::io("reading shelf meta.json", e))?;
    let entry: ShelfEntry = serde_json::from_str(&meta_raw)
        .map_err(|e| CoreError::persistence("parsing shelf meta.json", e.to_string()))?;

    let combined_patch = shelf_dir.join("combined.patch");
    if combined_patch.is_file() {
        let meta = std::fs::metadata(&combined_patch)
            .map_err(|e| CoreError::io("stat combined shelf patch", e))?;
        if meta.len() > 0 {
            let three_way = GitCommand::in_repo(repo_root)
                .args(["apply", "--3way"])
                .arg(&combined_patch)
                .output()?;
            if !three_way.success() {
                GitCommand::in_repo(repo_root)
                    .args(["apply"])
                    .arg(&combined_patch)
                    .run_checked()?;
            }
        }
    }

    for rec in &entry.files {
        if rec.is_untracked {
            let src = shelf_dir.join("untracked").join(&rec.path);
            let dst = repo_root.join(&rec.path);
            if src.is_file() {
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| CoreError::io("creating parent dir for restored file", e))?;
                }
                std::fs::copy(&src, &dst)
                    .map_err(|e| CoreError::io("restoring shelved untracked file", e))?;
            }
        }
    }

    if !keep_shelf {
        delete_shelf(repo_root, shelf_id)?;
    }
    Ok(())
}

/// Permanently deletes an independent Patch Shelf bundle.
pub fn delete_shelf(repo_root: &Path, shelf_id: &str) -> CoreResult<()> {
    let shelf_dir = shelf_root_dir(repo_root)?.join(shelf_id);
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
    match kind {
        FileStatusKind::Added => "A",
        FileStatusKind::Deleted => "D",
        FileStatusKind::Renamed => "R",
        FileStatusKind::Untracked => "U",
        FileStatusKind::Conflicted => "!",
        FileStatusKind::Modified => "M",
    }
}
