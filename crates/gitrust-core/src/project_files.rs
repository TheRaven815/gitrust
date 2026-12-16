//! On-demand project tree and worktree-local file operations.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;

use crate::analysis::ProjectFileEntry;
use crate::error::{CoreError, CoreResult};
use crate::platform::{
    contains_nested_git, is_ignored_dir_name, is_reparse_or_symlink_dir, resolve_nofollow_leaf,
};
use crate::runtime::with_repo_write_lock;
use crate::status::FileStatusKind;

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
    let root = fs::canonicalize(repo)
        .map_err(|err| CoreError::io("resolving project directory root", err))?;
    let mut directories = VecDeque::from([(root, String::new())]);
    let mut matches = Vec::new();
    for _ in 0..2000 {
        let Some((dir_path, directory)) = directories.pop_front() else {
            break;
        };
        let entries = fs::read_dir(&dir_path)
            .map_err(|err| CoreError::io("listing project directory", err))?;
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
            if !(kind.is_file() || kind.is_dir()) {
                continue;
            }
            let entry_path = entry.path();
            if kind.is_dir() && is_reparse_or_symlink_dir(&entry_path) {
                continue;
            }
            let rel_path = if directory.is_empty() {
                name.clone()
            } else {
                format!("{directory}/{name}")
            };
            if kind.is_dir() {
                if directories.len() < 2000 && !is_ignored_dir_name(&name) {
                    directories.push_back((entry_path, rel_path));
                }
            } else if rel_path.to_lowercase().contains(&query) {
                matches.push(ProjectFileEntry {
                    rel_path,
                    name,
                    depth: 0,
                    is_dir: false,
                    size_bytes: 0,
                });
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
    with_repo_write_lock(repo, |dirs| {
        let root = dirs.worktree_root.as_path();
        let path = resolve_nofollow_leaf(root, rel)?;
        let check_nested = |path: &Path| -> CoreResult<()> {
            let mut parent = path.parent();
            while let Some(dir) = parent.filter(|dir| *dir != root && dir.starts_with(root)) {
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
                let destination = resolve_nofollow_leaf(root, destination)?;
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_project_entry_stays_within_worktree_root_for_unnormalized_repo_path() {
        let base =
            std::env::temp_dir().join(format!("gitrust_project_entry_root_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        // Outer directory contains a `.git` marker, and child repo is inside it.
        fs::create_dir_all(base.join(".git")).expect("outer .git");
        let repo = base.join("inner_repo");
        fs::create_dir_all(repo.join(".git")).expect("inner .git");
        fs::create_dir_all(repo.join("nested_child/.git")).expect("nested .git");
        fs::create_dir_all(repo.join("src")).expect("src dir");

        // Pass an unnormalized path (`inner_repo/src/..`) to verify we anchor to `dirs.worktree_root`
        // and never walk above `worktree_root` into the outer `.git`.
        let unnormalized = repo.join("src").join("..");
        change_project_entry(
            &unnormalized,
            "src/hello.txt",
            &ProjectEntryAction::CreateFile,
        )
        .expect("create file with unnormalized repo path");
        assert!(repo.join("src/hello.txt").is_file());

        // Still rejects mutating files inside a genuinely nested Git repo.
        let nested_err = change_project_entry(
            &unnormalized,
            "nested_child/evil.txt",
            &ProjectEntryAction::CreateFile,
        );
        assert!(nested_err.is_err());

        let _ = fs::remove_dir_all(&base);
    }
}
