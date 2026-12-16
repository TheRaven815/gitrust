//! Surgical file-level commit operations (100% safe Rust):
//! 1. Extract selected file changes from a commit into a separate commit (isolated `GIT_INDEX_FILE`
//!    + `write-tree` + `commit-tree`, zero working-tree modification).
//! 2. Drop selected file changes from a commit (`HEAD` atomic rewrite + selective path sync, or
//!    linear ancestor rewrite + `git rebase --onto`).
//! 3. Cherry-pick selected file changes from a commit into the working tree (`git apply --3way`).
//! 4. Revert selected file changes from a commit into the working tree (`git apply --reverse --3way`).
//! 5. Get file from revision (`git restore --source=<rev> --worktree` or remove if absent).
//! 6. Compare revision file (at commit or before commit) with local working-tree file.
//! 7. Create a binary-safe patch from selected commit files (`git diff --binary`).
//! 8. Read a file's repository version at any revision (`git show <rev>:<path>`).

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::commit::ensure_ordinary_commit_with_dirs;
use crate::diff::{ComputedDiff, DiffOptions, parse_unified_diff};
use crate::error::{CoreError, CoreResult};
use crate::git_cli::{GitCommand, empty_tree_oid};
use crate::platform::resolve_nofollow_leaf;
use crate::runtime::repo_write_lock;
use crate::worktree::resolve_git_dirs;

static SURGICAL_IDX_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempIndexGuard(PathBuf);

impl TempIndexGuard {
    fn new_in(git_dir: &Path) -> Self {
        let seq = SURGICAL_IDX_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        Self(git_dir.join(format!("gitrust-surgical-{pid}-{seq}.idx")))
    }

    fn path_str(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let lock = PathBuf::from(format!("{}.lock", self.0.display()));
        let _ = std::fs::remove_file(lock);
    }
}

/// Result of applying or reverse-applying selected file changes into the working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyCommitFilesOutcome {
    pub had_conflicts: bool,
    pub summary: String,
}

/// Result of extracting selected file changes from a commit into a new commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractCommitFilesOutcome {
    pub rewritten_original_oid: String,
    pub extracted_commit_oid: String,
    pub new_head_oid: String,
}

/// Result of dropping selected file changes from a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropCommitFilesOutcome {
    Dropped { new_head_oid: String },
    RebaseConflict { details: String },
}

fn git_err(command: &str, detail: impl Into<String>) -> CoreError {
    CoreError::GitCommandFailed {
        command: command.to_string(),
        exit_code: Some(1),
        stderr: detail.into(),
    }
}

fn validate_rel_path(path: &str) -> CoreResult<()> {
    if path.trim().is_empty() {
        return Err(CoreError::invalid_input("File path cannot be empty"));
    }
    crate::platform::validate_worktree_relative_path(path).map(|_| ())
}

fn is_valid_oid(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn resolve_full_oid(worktree_root: &Path, git_dir: &Path, rev: &str) -> CoreResult<String> {
    let trimmed = rev.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Err(CoreError::invalid_input(format!(
            "Invalid Git revision: `{rev}`"
        )));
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
    let oid = out.stdout_lossy().trim().to_string();
    if !is_valid_oid(&oid) {
        return Err(CoreError::invalid_input(format!(
            "Could not resolve commit revision `{rev}`"
        )));
    }
    Ok(oid)
}

fn commit_parents(worktree_root: &Path, git_dir: &Path, oid: &str) -> CoreResult<Vec<String>> {
    let out = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(["show", "-s", "--format=%P", oid])
        .run_checked()?;
    Ok(out
        .stdout_lossy()
        .split_whitespace()
        .map(str::to_string)
        .collect())
}

fn revision_has_file(
    worktree_root: &Path,
    git_dir: &Path,
    rev: &str,
    path: &str,
) -> CoreResult<bool> {
    let out = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(["cat-file", "-e", &format!("{rev}:{path}")])
        .output()?;
    Ok(out.success())
}

fn resolve_base_ref_for_commit(
    worktree_root: &Path,
    git_dir: &Path,
    commit_oid: &str,
    explicit_parent: Option<&str>,
) -> CoreResult<String> {
    if let Some(parent) = explicit_parent
        && !parent.trim().is_empty()
    {
        return Ok(parent.trim().to_string());
    }
    let parents = commit_parents(worktree_root, git_dir, commit_oid)?;
    match parents.into_iter().next() {
        Some(parent) => Ok(parent),
        None => empty_tree_oid(worktree_root, git_dir),
    }
}

struct RawCommitMeta {
    tree_oid: String,
    author_name: String,
    author_email: String,
    author_date: String,
    committer_name: String,
    committer_email: String,
    committer_date: String,
    message: Vec<u8>,
}

fn read_raw_commit_meta(
    worktree_root: &Path,
    git_dir: &Path,
    oid: &str,
) -> CoreResult<RawCommitMeta> {
    let out = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args([
            "log",
            "-1",
            "-z",
            "--no-show-signature",
            "--no-color",
            "--date=raw",
            "--format=%T%x00%an%x00%ae%x00%ad%x00%cn%x00%ce%x00%cd%x00%B",
            oid,
            "--",
        ])
        .run_checked()?;
    let stripped = out.stdout.strip_suffix(b"\0").unwrap_or(&out.stdout);
    let mut parts = stripped.splitn(8, |&b| b == 0);
    let mut next_str = || -> CoreResult<String> {
        let bytes = parts
            .next()
            .ok_or_else(|| git_err("git log", "Incomplete commit metadata"))?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    };
    let tree_oid = next_str()?;
    let author_name = next_str()?;
    let author_email = next_str()?;
    let author_date = next_str()?;
    let committer_name = next_str()?;
    let committer_email = next_str()?;
    let committer_date = next_str()?;
    let message = parts
        .next()
        .ok_or_else(|| git_err("git log", "Missing commit message in metadata"))?
        .to_vec();
    if !is_valid_oid(&tree_oid) {
        return Err(git_err("git log", format!("Invalid tree OID: {tree_oid}")));
    }
    Ok(RawCommitMeta {
        tree_oid,
        author_name,
        author_email,
        author_date,
        committer_name,
        committer_email,
        committer_date,
        message,
    })
}

fn commit_tree_with_meta(
    worktree_root: &Path,
    git_dir: &Path,
    tree_oid: &str,
    parent_oid: Option<&str>,
    meta: &RawCommitMeta,
    message_override: Option<&[u8]>,
) -> CoreResult<String> {
    let mut cmd = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .args(["commit-tree", tree_oid]);
    if let Some(parent) = parent_oid {
        cmd = cmd.args(["-p", parent]);
    }
    cmd = cmd
        .env("GIT_AUTHOR_NAME", &meta.author_name)
        .env("GIT_AUTHOR_EMAIL", &meta.author_email)
        .env("GIT_AUTHOR_DATE", &meta.author_date)
        .env("GIT_COMMITTER_NAME", &meta.committer_name)
        .env("GIT_COMMITTER_EMAIL", &meta.committer_email)
        .env("GIT_COMMITTER_DATE", &meta.committer_date);
    let msg = message_override.unwrap_or(&meta.message);
    let out = cmd.stdin_bytes(msg.to_vec()).run_checked()?;
    let oid = out.stdout_lossy().trim().to_string();
    if !is_valid_oid(&oid) {
        return Err(git_err(
            "git commit-tree",
            format!("git commit-tree returned invalid OID: {oid}"),
        ));
    }
    Ok(oid)
}

#[allow(clippy::too_many_lines)]
fn build_tree_without_selected_paths(
    worktree_root: &Path,
    git_dir: &Path,
    commit_oid: &str,
    parent_oid: Option<&str>,
    affected_paths: &[String],
) -> CoreResult<String> {
    let tmp_guard = TempIndexGuard::new_in(git_dir);
    let tmp_index_str = tmp_guard.path_str();

    let mk_index_cmd = || {
        GitCommand::in_repo(worktree_root)
            .anchored_git_dir(git_dir)
            .env("GIT_INDEX_FILE", &tmp_index_str)
            .args(["-c", "core.splitIndex=false"])
    };

    mk_index_cmd()
        .args(["read-tree", commit_oid])
        .run_checked()?;

    let mut index_info_lines = Vec::<u8>::new();
    let mut to_remove_set = BTreeSet::<String>::new();

    for chunk in affected_paths.chunks(200) {
        let mut commit_cmd = GitCommand::in_repo(worktree_root)
            .anchored_git_dir(git_dir)
            .read_only()
            .args([
                "--literal-pathspecs",
                "ls-tree",
                "--full-tree",
                "-r",
                "-z",
                commit_oid,
                "--",
            ]);
        for path in chunk {
            commit_cmd = commit_cmd.arg(path);
        }
        let commit_ls = commit_cmd.run_checked()?;
        for entry in commit_ls
            .stdout
            .split(|&b| b == 0)
            .filter(|e| !e.is_empty())
        {
            if entry.starts_with(b"160000 ") {
                return Err(CoreError::invalid_input(
                    "Extracting or dropping submodule entries is not supported",
                ));
            }
            if let Some(tab) = entry.iter().position(|&b| b == b'\t') {
                let p = String::from_utf8_lossy(&entry[tab + 1..]).into_owned();
                to_remove_set.insert(p);
            }
        }

        if let Some(parent) = parent_oid {
            let mut parent_cmd = GitCommand::in_repo(worktree_root)
                .anchored_git_dir(git_dir)
                .read_only()
                .args([
                    "--literal-pathspecs",
                    "ls-tree",
                    "--full-tree",
                    "-r",
                    "-z",
                    parent,
                    "--",
                ]);
            for path in chunk {
                parent_cmd = parent_cmd.arg(path);
            }
            let parent_ls = parent_cmd.run_checked()?;
            for entry in parent_ls
                .stdout
                .split(|&b| b == 0)
                .filter(|e| !e.is_empty())
            {
                if entry.starts_with(b"160000 ") {
                    return Err(CoreError::invalid_input(
                        "Extracting or dropping submodule entries is not supported",
                    ));
                }
                if let Some(tab) = entry.iter().position(|&b| b == b'\t') {
                    let header = &entry[..tab];
                    let entry_path = &entry[tab + 1..];
                    let mut fields = header.split(|&b| b == b' ');
                    let Some(mode) = fields.next() else {
                        continue;
                    };
                    let _kind = fields.next();
                    let Some(oid) = fields.next() else {
                        continue;
                    };
                    index_info_lines.extend_from_slice(mode);
                    index_info_lines.push(b' ');
                    index_info_lines.extend_from_slice(oid);
                    index_info_lines.push(b'\t');
                    index_info_lines.extend_from_slice(entry_path);
                    index_info_lines.push(0);
                }
            }
        }
    }

    if !to_remove_set.is_empty() {
        let mut args = vec![
            "update-index".to_string(),
            "--force-remove".to_string(),
            "--".to_string(),
        ];
        args.extend(to_remove_set);
        mk_index_cmd().args(args).run_checked()?;
    }

    if !index_info_lines.is_empty() {
        mk_index_cmd()
            .args(["update-index", "-z", "--index-info"])
            .stdin_bytes(index_info_lines)
            .run_checked()?;
    }

    let write_out = mk_index_cmd().arg("write-tree").run_checked()?;
    let tree_oid = write_out.stdout_lossy().trim().to_string();
    if !is_valid_oid(&tree_oid) {
        return Err(git_err(
            "git write-tree",
            format!("git write-tree returned invalid OID: {tree_oid}"),
        ));
    }
    Ok(tree_oid)
}

fn validate_editable_ancestor_chain(
    worktree_root: &Path,
    git_dir: &Path,
    commit_oid: &str,
    head_oid: &str,
    selected_paths: &[String],
) -> CoreResult<(Option<String>, Vec<String>)> {
    if selected_paths.is_empty() {
        return Err(CoreError::invalid_input("No files selected"));
    }
    for p in selected_paths {
        validate_rel_path(p)?;
    }

    let parents = commit_parents(worktree_root, git_dir, commit_oid)?;
    if parents.len() > 1 {
        return Err(CoreError::invalid_input(
            "Cannot extract or drop individual files from a merge commit",
        ));
    }

    let anc = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(["merge-base", "--is-ancestor", commit_oid, head_oid])
        .output()?;
    if !anc.success() {
        return Err(CoreError::invalid_input(
            "Commit must be on the current HEAD history chain",
        ));
    }

    let mut descendants = Vec::new();
    if commit_oid != head_oid {
        let out = GitCommand::in_repo(worktree_root)
            .anchored_git_dir(git_dir)
            .read_only()
            .args([
                "rev-list",
                "--reverse",
                "--parents",
                &format!("{commit_oid}..{head_oid}"),
            ])
            .run_checked()?;
        for line in out.stdout_lossy().lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.is_empty() {
                continue;
            }
            if parts.len() > 2 {
                return Err(CoreError::invalid_input(
                    "Merge commits exist between target commit and HEAD; cannot rewrite linearly",
                ));
            }
            descendants.push(parts[0].to_string());
        }
    }
    Ok((parents.into_iter().next(), descendants))
}

/// Extracts selected file changes from `commit_sha` into a brand-new commit immediately
/// following it, using an isolated temporary `GIT_INDEX_FILE` + `write-tree` + `commit-tree`
/// without touching the working tree or real index.
pub fn extract_commit_files_to_new_commit(
    repo_root: &Path,
    commit_sha: &str,
    paths: &[String],
    new_message: &str,
) -> CoreResult<ExtractCommitFilesOutcome> {
    let trimmed_msg = new_message.trim();
    if trimmed_msg.is_empty() {
        return Err(CoreError::invalid_input(
            "New commit message cannot be empty",
        ));
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let repo_lock = repo_write_lock(&dirs.common_dir);
    let _guard = repo_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ensure_ordinary_commit_with_dirs(&dirs)?;

    let head_oid = resolve_full_oid(&dirs.worktree_root, &dirs.git_dir, "HEAD")?;
    let commit_oid = resolve_full_oid(&dirs.worktree_root, &dirs.git_dir, commit_sha)?;
    let (parent_oid, descendants) = validate_editable_ancestor_chain(
        &dirs.worktree_root,
        &dirs.git_dir,
        &commit_oid,
        &head_oid,
        paths,
    )?;

    let target_meta = read_raw_commit_meta(&dirs.worktree_root, &dirs.git_dir, &commit_oid)?;
    let remaining_tree_oid = build_tree_without_selected_paths(
        &dirs.worktree_root,
        &dirs.git_dir,
        &commit_oid,
        parent_oid.as_deref(),
        paths,
    )?;
    if remaining_tree_oid == target_meta.tree_oid {
        return Err(CoreError::invalid_input(
            "Selected files have no changes to extract in this commit",
        ));
    }
    if let Some(ref parent) = parent_oid {
        let parent_meta = read_raw_commit_meta(&dirs.worktree_root, &dirs.git_dir, parent)?;
        if remaining_tree_oid == parent_meta.tree_oid {
            return Err(CoreError::invalid_input(
                "Extracting all files from a commit would leave the original commit empty",
            ));
        }
    }

    let first_commit = commit_tree_with_meta(
        &dirs.worktree_root,
        &dirs.git_dir,
        &remaining_tree_oid,
        parent_oid.as_deref(),
        &target_meta,
        None,
    )?;
    let mut msg_bytes = trimmed_msg.as_bytes().to_vec();
    msg_bytes.push(b'\n');
    let second_commit = commit_tree_with_meta(
        &dirs.worktree_root,
        &dirs.git_dir,
        &target_meta.tree_oid,
        Some(&first_commit),
        &target_meta,
        Some(&msg_bytes),
    )?;

    let mut prev = second_commit.clone();
    for desc_oid in &descendants {
        let desc_meta = read_raw_commit_meta(&dirs.worktree_root, &dirs.git_dir, desc_oid)?;
        prev = commit_tree_with_meta(
            &dirs.worktree_root,
            &dirs.git_dir,
            &desc_meta.tree_oid,
            Some(&prev),
            &desc_meta,
            None,
        )?;
    }

    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args([
            "update-ref",
            "-m",
            "gitrust: extract selected commit changes",
            "HEAD",
            &prev,
            &head_oid,
        ])
        .run_checked()?;

    Ok(ExtractCommitFilesOutcome {
        rewritten_original_oid: first_commit,
        extracted_commit_oid: second_commit,
        new_head_oid: prev,
    })
}

/// Drops selected file changes from `commit_sha`.
/// - On `HEAD`: rewrites `HEAD` atomically and syncs only the affected paths (refuses if dirty).
/// - On an earlier ancestor: requires a clean working tree and replays descendants with
///   `git rebase --onto`.
#[allow(clippy::too_many_lines)]
pub fn drop_commit_files_from_commit(
    repo_root: &Path,
    commit_sha: &str,
    paths: &[String],
) -> CoreResult<DropCommitFilesOutcome> {
    let dirs = resolve_git_dirs(repo_root)?;
    let repo_lock = repo_write_lock(&dirs.common_dir);
    let _guard = repo_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ensure_ordinary_commit_with_dirs(&dirs)?;

    let head_oid = resolve_full_oid(&dirs.worktree_root, &dirs.git_dir, "HEAD")?;
    let commit_oid = resolve_full_oid(&dirs.worktree_root, &dirs.git_dir, commit_sha)?;
    let (parent_oid, descendants) = validate_editable_ancestor_chain(
        &dirs.worktree_root,
        &dirs.git_dir,
        &commit_oid,
        &head_oid,
        paths,
    )?;

    if commit_oid == head_oid {
        let mut args = vec![
            "status".to_string(),
            "--porcelain=v1".to_string(),
            "-z".to_string(),
            "--".to_string(),
        ];
        args.extend(paths.iter().cloned());
        let dirty = GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .read_only()
            .args(args)
            .run_checked()?;
        if !dirty.stdout.is_empty() {
            return Err(CoreError::invalid_input(
                "Selected file(s) have uncommitted local changes; commit, stash, or discard them first",
            ));
        }
    } else {
        let dirty = GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .read_only()
            .args(["status", "--porcelain=v1", "-z"])
            .run_checked()?;
        if !dirty.stdout.is_empty() {
            return Err(CoreError::invalid_input(
                "Commit or stash working tree changes before rewriting an earlier commit",
            ));
        }
    }

    let target_meta = read_raw_commit_meta(&dirs.worktree_root, &dirs.git_dir, &commit_oid)?;
    let remaining_tree_oid = build_tree_without_selected_paths(
        &dirs.worktree_root,
        &dirs.git_dir,
        &commit_oid,
        parent_oid.as_deref(),
        paths,
    )?;
    if remaining_tree_oid == target_meta.tree_oid {
        return Err(CoreError::invalid_input(
            "Selected files have no changes to drop in this commit",
        ));
    }

    let new_target_commit = commit_tree_with_meta(
        &dirs.worktree_root,
        &dirs.git_dir,
        &remaining_tree_oid,
        parent_oid.as_deref(),
        &target_meta,
        None,
    )?;

    if descendants.is_empty() {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args([
                "update-ref",
                "-m",
                "gitrust: drop selected commit changes",
                "HEAD",
                &new_target_commit,
                &head_oid,
            ])
            .run_checked()?;

        let mut existing_in_target: HashSet<String> = HashSet::new();
        for chunk in paths.chunks(200) {
            let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .read_only()
                .args([
                    "--literal-pathspecs",
                    "ls-tree",
                    "--full-tree",
                    "-r",
                    "-z",
                    "--name-only",
                    &new_target_commit,
                    "--",
                ]);
            for path in chunk {
                cmd = cmd.arg(path);
            }
            let out = cmd.run_checked()?;
            for slice in out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
                existing_in_target.insert(String::from_utf8_lossy(slice).into_owned());
            }
        }

        let mut to_restore: Vec<&str> = Vec::new();
        let mut to_remove: Vec<&str> = Vec::new();
        for path in paths {
            if existing_in_target.contains(path.as_str()) {
                to_restore.push(path.as_str());
            } else {
                to_remove.push(path.as_str());
            }
        }

        for chunk in to_restore.chunks(200) {
            let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .args([
                    "--literal-pathspecs",
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--",
                ]);
            for path in chunk {
                cmd = cmd.arg(path);
            }
            cmd.run_checked()?;
        }

        for chunk in to_remove.chunks(200) {
            let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .args(["--literal-pathspecs", "rm", "-f", "--ignore-unmatch", "--"]);
            for path in chunk {
                cmd = cmd.arg(path);
            }
            cmd.run_checked()?;
        }
        for path in to_remove {
            if let Ok(abs) = resolve_nofollow_leaf(&dirs.worktree_root, path)
                && abs.is_file()
            {
                let _ = std::fs::remove_file(abs);
            }
        }

        return Ok(DropCommitFilesOutcome::Dropped {
            new_head_oid: new_target_commit,
        });
    }

    let rebase_out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["rebase", "--onto", &new_target_commit, &commit_oid])
        .output()?;
    if rebase_out.success() {
        let updated_head = resolve_full_oid(&dirs.worktree_root, &dirs.git_dir, "HEAD")?;
        return Ok(DropCommitFilesOutcome::Dropped {
            new_head_oid: updated_head,
        });
    }
    let details = rebase_out.stderr_lossy().trim().to_string();
    Ok(DropCommitFilesOutcome::RebaseConflict { details })
}

/// 3 & 4. Cherry-picks (`reverse = false`) or reverts (`reverse = true`) selected file changes
/// from `commit_sha` into the working tree via `git apply --3way [--reverse]`.
pub fn apply_commit_file_changes(
    repo_root: &Path,
    commit_sha: &str,
    paths: &[String],
    reverse: bool,
    explicit_parent: Option<&str>,
) -> CoreResult<ApplyCommitFilesOutcome> {
    if paths.is_empty() {
        return Err(CoreError::invalid_input("No files selected"));
    }
    for p in paths {
        validate_rel_path(p)?;
    }

    let dirs = resolve_git_dirs(repo_root)?;
    let repo_lock = repo_write_lock(&dirs.common_dir);
    let _guard = repo_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ensure_ordinary_commit_with_dirs(&dirs)?;

    let patch_bytes = create_patch_from_commit_files_inner(
        &dirs.worktree_root,
        &dirs.git_dir,
        commit_sha,
        paths,
        explicit_parent,
    )?;
    if patch_bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(CoreError::invalid_input(
            "Selected files have no applicable diff in this commit",
        ));
    }

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["apply", "--3way"]);
    if reverse {
        cmd = cmd.arg("--reverse");
    }
    let out = cmd.stdin_bytes(patch_bytes).output()?;
    if out.success() {
        let verb = if reverse { "Reverted" } else { "Cherry-picked" };
        return Ok(ApplyCommitFilesOutcome {
            had_conflicts: false,
            summary: format!("{verb} {} file change(s) into working tree", paths.len()),
        });
    }

    let stderr = out.stderr_lossy();
    let unmerged = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["ls-files", "-u"])
        .run_stdout_string()
        .unwrap_or_default();
    if !unmerged.trim().is_empty() || stderr.contains("with conflicts") {
        return Ok(ApplyCommitFilesOutcome {
            had_conflicts: true,
            summary: "Applied with merge conflicts — resolve in Conflict Resolver".to_string(),
        });
    }

    Err(git_err(
        "git apply --3way",
        format!("git apply failed: {}", stderr.trim()),
    ))
}

/// Overwrites the working-tree version of `path` with its content at `rev`
/// (or removes it from the working tree if it did not exist in `rev`).
pub fn checkout_file_from_revision(repo_root: &Path, rev: &str, path: &str) -> CoreResult<String> {
    validate_rel_path(path)?;
    let dirs = resolve_git_dirs(repo_root)?;
    let repo_lock = repo_write_lock(&dirs.common_dir);
    let _guard = repo_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ensure_ordinary_commit_with_dirs(&dirs)?;

    let commit_oid = resolve_full_oid(&dirs.worktree_root, &dirs.git_dir, rev)?;
    let short: String = commit_oid.chars().take(7).collect();
    let abs = resolve_nofollow_leaf(&dirs.worktree_root, path)?;
    if revision_has_file(&dirs.worktree_root, &dirs.git_dir, &commit_oid, path)? {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args([
                "restore",
                &format!("--source={commit_oid}"),
                "--worktree",
                "--",
                path,
            ])
            .run_checked()?;
        Ok(format!("Restored `{path}` from {short}"))
    } else {
        if abs.exists() {
            if abs.is_dir() {
                return Err(CoreError::invalid_input(format!(
                    "Target path is a directory: {path}"
                )));
            }
            std::fs::remove_file(&abs)
                .map_err(|e| CoreError::io(format!("removing `{path}`"), e))?;
        }
        Ok(format!("Removed `{path}` (did not exist in {short})"))
    }
}

/// Compares a file at `commit_sha` (or immediately before it when `before_commit == true`)
/// against the current local working-tree file.
pub fn compare_revision_file_with_local(
    repo_root: &Path,
    commit_sha: &str,
    path: &str,
    before_commit: bool,
    opts: DiffOptions,
) -> CoreResult<ComputedDiff> {
    validate_rel_path(path)?;
    let dirs = resolve_git_dirs(repo_root)?;
    let base_rev = if before_commit {
        resolve_base_ref_for_commit(&dirs.worktree_root, &dirs.git_dir, commit_sha, None)?
    } else {
        commit_sha.to_string()
    };

    let context_arg = if opts.full_context {
        "--unified=999999"
    } else {
        "--unified=3"
    };
    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args([
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--find-renames",
            context_arg,
        ]);
    if opts.ignore_whitespace {
        cmd = cmd.arg("-w");
    }
    let out = cmd
        .args([&base_rev, "--", path])
        .run_stdout_capped(opts.max_file_bytes)?;
    Ok(parse_unified_diff(path, &out.stdout, opts))
}

fn create_patch_from_commit_files_inner(
    worktree_root: &Path,
    git_dir: &Path,
    commit_sha: &str,
    paths: &[String],
    explicit_parent: Option<&str>,
) -> CoreResult<Vec<u8>> {
    let base = resolve_base_ref_for_commit(worktree_root, git_dir, commit_sha, explicit_parent)?;
    let mut args = vec![
        "diff".to_string(),
        "--no-color".to_string(),
        "--no-ext-diff".to_string(),
        "--binary".to_string(),
        "--full-index".to_string(),
        base,
        commit_sha.to_string(),
        "--".to_string(),
    ];
    args.extend(paths.iter().cloned());
    Ok(GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(args)
        .run_checked()?
        .stdout)
}

/// 7. Generates a binary-safe unified patch for selected files of `commit_sha`.
pub fn create_patch_from_commit_files(
    repo_root: &Path,
    commit_sha: &str,
    paths: &[String],
    explicit_parent: Option<&str>,
) -> CoreResult<String> {
    if paths.is_empty() {
        return Err(CoreError::invalid_input(
            "No files selected for patch export",
        ));
    }
    for p in paths {
        validate_rel_path(p)?;
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let bytes = create_patch_from_commit_files_inner(
        &dirs.worktree_root,
        &dirs.git_dir,
        commit_sha,
        paths,
        explicit_parent,
    )?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// 8. Reads a file's repository version at revision `rev` (capped at `max_bytes`).
pub fn read_file_at_revision(
    repo_root: &Path,
    rev: &str,
    path: &str,
    max_bytes: usize,
) -> CoreResult<String> {
    validate_rel_path(path)?;
    let dirs = resolve_git_dirs(repo_root)?;
    let out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["show", &format!("{rev}:{path}")])
        .run_stdout_capped(max_bytes)?;
    if !out.success() {
        return Err(git_err(
            "git show",
            format!("File `{path}` does not exist at revision `{rev}`"),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = GitCommand::in_repo(dir)
            .args(args.iter().copied())
            .run_checked()
            .expect("git command should succeed");
        out.stdout_lossy().trim().to_string()
    }

    fn mk_temp_repo() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "gitrust-history-ops-test-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-b", "main"]);
        git(&dir, &["config", "user.name", "Tester"]);
        git(&dir, &["config", "user.email", "tester@example.com"]);
        git(&dir, &["config", "core.autocrlf", "false"]);
        dir
    }

    #[test]
    fn extract_drop_patch_checkout_and_read_revision_work() {
        let root = mk_temp_repo();
        fs::write(root.join("a.txt"), "a1\n").unwrap();
        fs::write(root.join("b.txt"), "b1\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "base"]);

        fs::write(root.join("a.txt"), "a1\na2\n").unwrap();
        fs::write(root.join("b.txt"), "b1\nb2\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "both changes"]);
        let head = git(&root, &["rev-parse", "HEAD"]);

        // 7 & 8: Patch + read revision
        let patch = create_patch_from_commit_files(&root, &head, &["a.txt".to_string()], None)
            .expect("patch");
        assert!(patch.contains("a.txt"));
        assert!(!patch.contains("b.txt"));
        let rev_content =
            read_file_at_revision(&root, &head, "a.txt", 64 * 1024).expect("read rev");
        assert_eq!(rev_content, "a1\na2\n");

        // 1: Extract b.txt into a separate commit without touching working tree
        fs::write(root.join("untracked.txt"), "keep-me\n").unwrap();
        let extracted =
            extract_commit_files_to_new_commit(&root, &head, &["b.txt".to_string()], "extracted b")
                .expect("extract");
        assert_eq!(
            read_file_at_revision(&root, &extracted.rewritten_original_oid, "b.txt", 64 * 1024)
                .unwrap(),
            "b1\n"
        );
        assert_eq!(
            read_file_at_revision(&root, &extracted.extracted_commit_oid, "b.txt", 64 * 1024)
                .unwrap(),
            "b1\nb2\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("untracked.txt")).unwrap(),
            "keep-me\n"
        );
        fs::remove_file(root.join("untracked.txt")).unwrap();

        // 6: Compare with local after local edit
        fs::write(root.join("a.txt"), "a1\na2\nlocal\n").unwrap();
        let cmp = compare_revision_file_with_local(
            &root,
            &extracted.new_head_oid,
            "a.txt",
            false,
            DiffOptions::default(),
        )
        .expect("compare");
        assert!(cmp.additions >= 1);

        // 5: Checkout file from revision restores local edit
        checkout_file_from_revision(&root, &extracted.new_head_oid, "a.txt").expect("checkout");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a1\na2\n");

        // 4 & 3: Revert selected file change into working tree, then cherry-pick it back
        let rev_out = apply_commit_file_changes(
            &root,
            &extracted.extracted_commit_oid,
            &["b.txt".to_string()],
            true,
            None,
        )
        .expect("revert file");
        assert!(!rev_out.had_conflicts);
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "b1\n");

        let cp_out = apply_commit_file_changes(
            &root,
            &extracted.extracted_commit_oid,
            &["b.txt".to_string()],
            false,
            None,
        )
        .expect("cherry-pick file");
        assert!(!cp_out.had_conflicts);
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "b1\nb2\n");

        // 2: Drop a.txt from a new two-file HEAD commit
        fs::write(root.join("a.txt"), "a1\na2\na3\n").unwrap();
        fs::write(root.join("b.txt"), "b1\nb2\nb3\n").unwrap();
        git(&root, &["add", "a.txt", "b.txt"]);
        git(&root, &["commit", "-m", "edit both again"]);
        let latest = git(&root, &["rev-parse", "HEAD"]);
        let dropped =
            drop_commit_files_from_commit(&root, &latest, &["a.txt".to_string()]).expect("drop");
        assert!(matches!(dropped, DropCommitFilesOutcome::Dropped { .. }));
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a1\na2\n");
        assert_eq!(
            fs::read_to_string(root.join("b.txt")).unwrap(),
            "b1\nb2\nb3\n"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn checkout_file_from_revision_rejects_invalid_rev_without_deleting_local_file() {
        let root = std::env::temp_dir().join(format!(
            "gitrust_history_ops_invalid_rev_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "user.email", "test@gitrust.dev"]);
        git(&root, &["config", "user.name", "GitRust Test"]);

        fs::write(root.join("keep.txt"), "initial\n").unwrap();
        git(&root, &["add", "keep.txt"]);
        git(&root, &["commit", "-m", "initial"]);
        let first_oid = git(&root, &["rev-parse", "HEAD"]);

        fs::write(root.join("later.txt"), "precious local content\n").unwrap();
        git(&root, &["add", "later.txt"]);
        git(&root, &["commit", "-m", "add later"]);

        // Invalid, misspelled, empty, or flag-like revisions must fail AND preserve local files.
        for bad_rev in [
            "",
            "   ",
            "not-a-real-rev",
            "deadbeef00000000",
            "--staged",
            "-n",
        ] {
            let err = checkout_file_from_revision(&root, bad_rev, "later.txt");
            assert!(err.is_err(), "expected error for invalid rev `{bad_rev}`");
            assert_eq!(
                fs::read_to_string(root.join("later.txt")).unwrap(),
                "precious local content\n",
                "local file must NOT be deleted when rev `{bad_rev}` is invalid"
            );
        }

        // Valid commit where `later.txt` genuinely did not exist removes it as documented.
        checkout_file_from_revision(&root, &first_oid, "later.txt")
            .expect("valid commit without file should succeed");
        assert!(!root.join("later.txt").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_commit_file_changes_preserves_non_utf8_binary_bytes() {
        let root = mk_temp_repo();
        let base_bytes = b"prefix\ncaf\xe9 \x80 v1\n".to_vec();
        let v2_bytes = b"prefix\ncaf\xe9 \xff \xfe v2\n".to_vec();
        fs::write(root.join("raw.dat"), &base_bytes).unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "v1"]);

        fs::write(root.join("raw.dat"), &v2_bytes).unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "v2"]);
        let c2 = git(&root, &["rev-parse", "HEAD"]);

        // Revert v2 back into working tree -> must match exact non-UTF-8 base_bytes (no U+FFFD!).
        let rev_outcome =
            apply_commit_file_changes(&root, &c2, &["raw.dat".to_string()], true, None)
                .expect("reverse apply non-UTF-8 patch");
        assert!(!rev_outcome.had_conflicts);
        assert_eq!(fs::read(root.join("raw.dat")).unwrap(), base_bytes);

        let _ = fs::remove_dir_all(&root);
    }
}
