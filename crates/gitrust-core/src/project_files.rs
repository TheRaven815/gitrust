//! On-demand project tree and worktree-local file operations.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use crate::analysis::ProjectFileEntry;
use crate::error::{CoreError, CoreResult};
use crate::platform::{contains_nested_git, is_reparse_or_symlink_dir, resolve_nofollow_leaf};
use crate::runtime::repo_write_lock;
use crate::status::FileStatusKind;
use crate::worktree::resolve_git_dirs;

pub fn list_project_dir_children(
    repo: &Path,
    directory: &str,
) -> CoreResult<Vec<ProjectFileEntry>> {
    let path = if directory.is_empty() {
        repo.to_path_buf()
    } else {
        resolve_nofollow_leaf(repo, directory)?
    };
    let depth = if directory.is_empty() {
        0
    } else {
        directory.split('/').count()
    };
    let entries =
        fs::read_dir(path).map_err(|err| CoreError::io("listing project directory", err))?;
    let mut children = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| CoreError::io("reading project entry", err))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|err| CoreError::io("reading project entry type", err))?;
        if !(kind.is_file() || kind.is_dir())
            || (kind.is_dir() && is_reparse_or_symlink_dir(&entry.path()))
        {
            continue;
        }
        let rel_path = if directory.is_empty() {
            name.clone()
        } else {
            format!("{directory}/{name}")
        };
        children.push(ProjectFileEntry {
            rel_path,
            name,
            depth,
            is_dir: kind.is_dir(),
            size_bytes: 0,
        });
    }
    children
        .sort_by_cached_key(|entry| (!entry.is_dir, entry.name.to_lowercase(), entry.name.clone()));
    Ok(children)
}

pub fn search_project_files(repo: &Path, query: &str) -> CoreResult<Vec<ProjectFileEntry>> {
    let query = query.to_lowercase();
    let mut directories = VecDeque::from([String::new()]);
    let mut matches = Vec::new();
    for _ in 0..2000 {
        let Some(directory) = directories.pop_front() else {
            break;
        };
        for mut entry in list_project_dir_children(repo, &directory)? {
            if entry.is_dir
                && directories.len() < 2000
                && !matches!(
                    entry.name.as_str(),
                    "target" | "node_modules" | ".venv" | "dist" | "build"
                )
            {
                directories.push_back(entry.rel_path.clone());
            }
            if !entry.is_dir && entry.rel_path.to_lowercase().contains(&query) {
                entry.depth = 0;
                matches.push(entry);
                if matches.len() == 1000 {
                    return Ok(matches);
                }
            }
        }
    }
    Ok(matches)
}

pub fn load_project_git_status_map(repo: &Path) -> CoreResult<HashMap<String, FileStatusKind>> {
    let status = crate::git_cli::GitCommand::in_repo(repo)
        .read_only()
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=all"])
        .run_stdout_capped(4 * 1024 * 1024)?;
    if status.stdout_truncated {
        return Err(CoreError::invalid_input(
            "project Git status exceeds the explorer limit",
        ));
    }
    let mut records = status.stdout.split(|byte| *byte == 0);
    let mut map = HashMap::new();
    while let Some(record) = records.next().filter(|record| record.len() >= 4) {
        let [index, working] = [record[0], record[1]];
        if matches!(index, b'R' | b'C') || matches!(working, b'R' | b'C') {
            records.next();
        }
        let kind = match [index, working] {
            [b'?', b'?'] => FileStatusKind::Untracked,
            [b'A', b'A'] | [b'D', b'D'] | [b'U', _] | [_, b'U'] => FileStatusKind::Conflicted,
            _ => match if working == b' ' { index } else { working } {
                b'A' => FileStatusKind::Added,
                b'D' => FileStatusKind::Deleted,
                b'R' => FileStatusKind::Renamed,
                b'C' => FileStatusKind::Copied,
                b'T' => FileStatusKind::TypeChanged,
                _ => FileStatusKind::Modified,
            },
        };
        if let Ok(path) = std::str::from_utf8(&record[3..]) {
            map.insert(path.to_owned(), kind);
        }
    }
    Ok(map)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProjectEntryAction {
    CreateFile,
    CreateDirectory,
    Rename { destination: String },
    Delete,
}

pub fn change_project_entry(repo: &Path, rel: &str, action: &ProjectEntryAction) -> CoreResult<()> {
    let dirs = resolve_git_dirs(repo)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = resolve_nofollow_leaf(repo, rel)?;
    let check_nested = |path: &PathBuf| -> CoreResult<()> {
        let mut parent = path.parent();
        while let Some(dir) = parent.filter(|dir| *dir != repo) {
            if fs::symlink_metadata(dir.join(".git")).is_ok() {
                return Err(CoreError::invalid_input(
                    "open the nested repository before changing its files",
                ));
            }
            parent = dir.parent();
        }
        Ok(())
    };
    check_nested(&path)?;
    let result = match action {
        ProjectEntryAction::CreateFile => fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .map(|_| ()),
        ProjectEntryAction::CreateDirectory => fs::create_dir(path),
        ProjectEntryAction::Rename { destination } => {
            let destination = resolve_nofollow_leaf(repo, destination)?;
            check_nested(&destination)?;
            if fs::symlink_metadata(&destination).is_ok() {
                return Err(CoreError::invalid_input(
                    "an entry with this name already exists",
                ));
            }
            if path.is_dir() && contains_nested_git(&path) {
                return Err(CoreError::invalid_input(
                    "cannot move a directory containing a Git repository",
                ));
            }
            fs::rename(path, destination)
        }
        ProjectEntryAction::Delete if path.is_dir() => fs::remove_dir(path),
        ProjectEntryAction::Delete => fs::remove_file(path),
    };
    result.map_err(|err| CoreError::io(format!("changing project entry `{rel}`"), err))
}
