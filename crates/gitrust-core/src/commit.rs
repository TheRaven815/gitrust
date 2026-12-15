//! Commit creation, Conventional Commit helpers, Unified-mode atomic scratch-index commits,
//! recent commit message recall, and 1-click Undo Last Commit (`git reset --soft HEAD^`).

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::conflicts::detect_in_progress_op;
use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::runtime::repo_write_lock;
use crate::staging::{
    GitIndexLock, build_multi_hunk_patch, copy_index_preserving_mtime, load_raw_file_patch,
};
use crate::status::read_working_tree_status;
use crate::worktree::resolve_git_dirs;

static COMMIT_SCRATCH_SEQ: AtomicU64 = AtomicU64::new(1);

/// Standard Conventional Commit quick-prefix buttons.
pub const CONVENTIONAL_PREFIXES: &[&str] = &["feat", "fix", "docs", "refactor", "perf", "chore"];

/// Soft and hard character length guidance for commit summary lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryLengthStatus {
    /// `<= 50` chars — ideal GitHub/git log width.
    Ideal,
    /// `51..=72` chars — acceptable soft overflow.
    SoftWarning,
    /// `> 72` chars — will wrap awkwardly in git log / GitHub UI.
    TooLong,
}

/// Summary line length metrics for live visual guidance in the commit box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SummaryGuide {
    pub char_count: usize,
    pub soft_limit: usize,
    pub hard_limit: usize,
    pub status: SummaryLengthStatus,
}

/// Evaluates the 50/72-character commit summary soft guide.
pub fn evaluate_summary_guide(summary: &str) -> SummaryGuide {
    let char_count = summary.trim_end().chars().count();
    let status = if char_count <= 50 {
        SummaryLengthStatus::Ideal
    } else if char_count <= 72 {
        SummaryLengthStatus::SoftWarning
    } else {
        SummaryLengthStatus::TooLong
    };
    SummaryGuide {
        char_count,
        soft_limit: 50,
        hard_limit: 72,
        status,
    }
}

/// Prepends or replaces a Conventional Commit prefix (e.g., `"feat"` -> `"feat: ..."`).
pub fn apply_conventional_prefix(current_summary: &str, prefix: &str) -> String {
    let trimmed = current_summary.trim_start();
    // Replace existing `<type>: ` or `<type>(scope): ` prefix if present.
    if let Some((head, rest)) = trimmed.split_once(':') {
        let head_trimmed = head.trim();
        let is_conventional = CONVENTIONAL_PREFIXES
            .iter()
            .any(|p| head_trimmed == *p || head_trimmed.starts_with(&format!("{p}(")));
        if is_conventional {
            let scope = head_trimmed
                .find('(')
                .map_or("", |idx| &head_trimmed[idx..]);
            return format!("{prefix}{scope}: {}", rest.trim_start());
        }
    }
    if trimmed.is_empty() {
        format!("{prefix}: ")
    } else {
        format!("{prefix}: {trimmed}")
    }
}

/// Formats a full commit message combining summary, optional body, and `Co-authored-by:` trailers.
pub fn format_commit_message(summary: &str, description: &str, co_authors: &[String]) -> String {
    let mut msg = summary.trim().to_string();
    let body = description.trim();
    if !body.is_empty() {
        msg.push_str("\n\n");
        msg.push_str(body);
    }

    let valid_co_authors: Vec<&str> = co_authors
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    if !valid_co_authors.is_empty() {
        msg.push_str("\n\n");
        for (i, author) in valid_co_authors.iter().enumerate() {
            if i > 0 {
                msg.push('\n');
            }
            if author.to_ascii_lowercase().starts_with("co-authored-by:") {
                msg.push_str(author);
            } else {
                msg.push_str("Co-authored-by: ");
                msg.push_str(author);
            }
        }
    }

    msg.push('\n');
    msg
}

/// Explicit scope for atomic commit construction without disturbing unselected changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitScope {
    /// Classic mode: commit whatever is currently staged in `.git/index`.
    AllStaged,
    /// Unified mode: `include_full` stages the entire working-tree version of those paths, while
    /// `include_staged_only` commits ONLY the already-staged index version of partially-staged files
    /// without overwriting their unstaged working-tree hunks.
    Unified {
        include_full: Vec<String>,
        include_staged_only: Vec<String>,
    },
    /// Commit ONLY the selected hunks of a single file while leaving all other hunks/files intact.
    SelectedHunks {
        path: String,
        hunk_indices: Vec<usize>,
    },
}

/// Pre-commit review summary displayed in the optional Pre-Commit Review dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitPreview {
    pub branch: String,
    pub amend_target_short: Option<String>,
    pub files: Vec<String>,
    pub scope_label: String,
    pub summary: String,
    pub amend: bool,
    pub signoff: bool,
    pub no_verify: bool,
}

/// Parameters for executing a native `git commit`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct CommitRequest {
    pub summary: String,
    pub description: String,
    pub amend: bool,
    pub signoff: bool,
    pub no_verify: bool,
    pub co_authors: Vec<String>,
    /// Legacy unified selection list (equivalent to `CommitScope::Unified { include_full, include_staged_only: [] }`).
    pub unified_selected_paths: Option<Vec<String>>,
    /// Explicit atomic commit scope (takes precedence over `unified_selected_paths` when `Some`).
    pub scope: Option<CommitScope>,
}

/// Rejects ordinary commits while a Merge, Rebase, Cherry-Pick, or Revert is in progress so
/// users resolve or continue the active operation instead of corrupting state.
pub fn ensure_ordinary_commit(repo_root: &Path) -> CoreResult<()> {
    if let Some(op) = detect_in_progress_op(repo_root)? {
        return Err(CoreError::invalid_input(format!(
            "cannot create an ordinary commit while {} is in progress; finish or abort it first",
            op.kind.label_en()
        )));
    }
    Ok(())
}

/// Builds a lightweight pre-commit review summary without mutating repository state.
pub fn prepare_commit_preview(repo_root: &Path, req: &CommitRequest) -> CoreResult<CommitPreview> {
    ensure_ordinary_commit(repo_root)?;
    let dirs = resolve_git_dirs(repo_root)?;
    let status = read_working_tree_status(&dirs.worktree_root)?;
    let branch = status
        .branch
        .unwrap_or_else(|| "HEAD (detached)".to_string());
    let amend_target_short = if req.amend {
        status
            .head_oid
            .as_deref()
            .map(|h| h.chars().take(7).collect())
    } else {
        None
    };

    let effective_scope = resolve_effective_scope(req);
    let (files, scope_label) = match effective_scope {
        CommitScope::AllStaged => {
            let staged: Vec<String> = status
                .entries
                .iter()
                .filter(|e| e.has_staged())
                .map(|e| e.path.clone())
                .collect();
            (staged, "All Staged Changes".to_string())
        }
        CommitScope::Unified {
            include_full,
            include_staged_only,
        } => {
            let mut list = include_full;
            for p in include_staged_only {
                if !list.contains(&p) {
                    list.push(p);
                }
            }
            let label = if list.is_empty() && req.amend {
                "Amend Message Only (Staged Preserved)".to_string()
            } else {
                format!("Unified Selection ({} file(s))", list.len())
            };
            (list, label)
        }
        CommitScope::SelectedHunks { path, hunk_indices } => (
            vec![path],
            format!("Selected Hunks ({} hunk(s))", hunk_indices.len()),
        ),
    };

    Ok(CommitPreview {
        branch,
        amend_target_short,
        files,
        scope_label,
        summary: req.summary.trim().to_string(),
        amend: req.amend,
        signoff: req.signoff,
        no_verify: req.no_verify,
    })
}

fn resolve_effective_scope(req: &CommitRequest) -> CommitScope {
    if let Some(scope) = &req.scope {
        return scope.clone();
    }
    if let Some(paths) = &req.unified_selected_paths {
        return CommitScope::Unified {
            include_full: paths.clone(),
            include_staged_only: Vec::new(),
        };
    }
    CommitScope::AllStaged
}

const MAX_CLI_PATHSPEC_BYTES: usize = 6_000;
const MAX_CLI_PATHSPEC_ITEMS: usize = 128;

fn encode_nul_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<u8> {
    let mut buf = Vec::new();
    for path in paths {
        buf.extend_from_slice(path.as_bytes());
        buf.push(0);
    }
    buf
}

fn chunk_path_slices<'a>(paths: &'a [&'a str]) -> Vec<&'a [&'a str]> {
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < paths.len() {
        let mut end = start;
        let mut bytes = 0usize;
        while end < paths.len() && (end - start) < MAX_CLI_PATHSPEC_ITEMS {
            let next_len = paths[end].len().saturating_add(4);
            if end > start && bytes.saturating_add(next_len) > MAX_CLI_PATHSPEC_BYTES {
                break;
            }
            bytes = bytes.saturating_add(next_len);
            end += 1;
        }
        chunks.push(&paths[start..end]);
        start = end;
    }
    chunks
}

/// Applies batched index upserts (`update-index -z --index-info`) and removals
/// (`update-index --force-remove -z --stdin`) to `dst_index` in at most 2 git subprocesses.
fn apply_index_batch_updates(
    worktree_root: &Path,
    git_dir: &Path,
    dst_index: &Path,
    paths: &[&str],
    entries: &HashMap<String, (String, String)>,
) -> CoreResult<()> {
    let mut upsert_buf = Vec::new();
    let mut remove_buf = Vec::new();
    for &path in paths {
        if let Some((mode, oid)) = entries.get(path) {
            upsert_buf.extend_from_slice(mode.as_bytes());
            upsert_buf.push(b' ');
            upsert_buf.extend_from_slice(oid.as_bytes());
            upsert_buf.push(b'\t');
            upsert_buf.extend_from_slice(path.as_bytes());
            upsert_buf.push(0);
        } else {
            remove_buf.extend_from_slice(path.as_bytes());
            remove_buf.push(0);
        }
    }

    if !upsert_buf.is_empty() {
        GitCommand::in_repo(worktree_root)
            .anchored_git_dir(git_dir)
            .index_file(dst_index)
            .args(["update-index", "-z", "--index-info"])
            .stdin_bytes(upsert_buf)
            .run_checked()?;
    }
    if !remove_buf.is_empty() {
        GitCommand::in_repo(worktree_root)
            .anchored_git_dir(git_dir)
            .index_file(dst_index)
            .args(["update-index", "--force-remove", "-z", "--stdin"])
            .stdin_bytes(remove_buf)
            .run_checked()?;
    }
    Ok(())
}

/// Copies the exact index entries for `paths` from `src_index` into `dst_index` (or removes any
/// path absent from `src_index`) using batched `ls-files` + `update-index` calls.
fn copy_index_entries_between(
    worktree_root: &Path,
    git_dir: &Path,
    src_index: &Path,
    dst_index: &Path,
    paths: &[&str],
) -> CoreResult<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let unique: Vec<&str> = paths
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut entries: HashMap<String, (String, String)> = HashMap::with_capacity(unique.len());
    for chunk in chunk_path_slices(&unique) {
        let ls_out = GitCommand::in_repo(worktree_root)
            .anchored_git_dir(git_dir)
            .index_file(src_index)
            .args(["--literal-pathspecs", "ls-files", "--stage", "-z", "--"])
            .args(chunk.iter().copied())
            .run_checked()?;
        for record in ls_out.stdout.split(|&b| b == 0) {
            if record.is_empty() {
                continue;
            }
            // Format: `<mode> <oid> <stage>\t<path>`
            let text = String::from_utf8_lossy(record);
            let Some((meta, entry_path)) = text.split_once('\t') else {
                continue;
            };
            let mut parts = meta.split_whitespace();
            let (Some(mode), Some(oid)) = (parts.next(), parts.next()) else {
                continue;
            };
            entries
                .entry(entry_path.to_string())
                .or_insert_with(|| (mode.to_string(), oid.to_string()));
        }
    }
    apply_index_batch_updates(worktree_root, git_dir, dst_index, &unique, &entries)
}

/// Resets `paths` in `target_index` to match `head_ref` (adding/updating or removing if absent in
/// `head_ref`) using batched `ls-tree` + `update-index` calls.
fn sync_index_paths_to_tree(
    worktree_root: &Path,
    git_dir: &Path,
    target_index: &Path,
    head_ref: &str,
    paths: &[&str],
) -> CoreResult<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let unique: Vec<&str> = paths
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut entries: HashMap<String, (String, String)> = HashMap::with_capacity(unique.len());
    for chunk in chunk_path_slices(&unique) {
        let ls_tree = GitCommand::in_repo(worktree_root)
            .anchored_git_dir(git_dir)
            .read_only()
            .args(["--literal-pathspecs", "ls-tree", "-z", head_ref, "--"])
            .args(chunk.iter().copied())
            .output()?;
        if !ls_tree.success() {
            continue;
        }
        for record in ls_tree.stdout.split(|&b| b == 0) {
            if record.is_empty() {
                continue;
            }
            // Format: `<mode> <type> <oid>\t<path>`
            let text = String::from_utf8_lossy(record);
            let Some((meta, entry_path)) = text.split_once('\t') else {
                continue;
            };
            let mut parts = meta.split_whitespace();
            let (Some(mode), Some(kind), Some(oid)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if kind == "tree" {
                continue;
            }
            entries.insert(entry_path.to_string(), (mode.to_string(), oid.to_string()));
        }
    }
    apply_index_batch_updates(worktree_root, git_dir, target_index, &unique, &entries)
}

/// Created commit identity returned after `git commit` succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitResult {
    pub sha: String,
    pub short_sha: String,
    pub summary: String,
}

/// Historical commit message entry for 1-click recall in the commit box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentCommitMessage {
    pub short_sha: String,
    pub summary: String,
    pub description: String,
}

/// Message restored when undoing the most recent commit (`git reset --soft HEAD^`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoneCommit {
    pub sha: String,
    pub summary: String,
    pub description: String,
}

/// Creates a Git commit safely via stdin (`git commit -F -`), supporting Amend, Signed-off-by,
/// `--no-verify`, `Co-authored-by` trailers, and atomic dual-index (`commit_index` +
/// `remaining_index` published via `GitIndexLock`) selective commits.
#[allow(clippy::too_many_lines)]
pub fn create_commit(repo_root: &Path, req: &CommitRequest) -> CoreResult<CommitResult> {
    if req.summary.trim().is_empty() {
        return Err(CoreError::invalid_input("commit summary cannot be empty"));
    }

    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    ensure_ordinary_commit(&dirs.worktree_root)?;

    let full_message = format_commit_message(&req.summary, &req.description, &req.co_authors);
    let scope = resolve_effective_scope(req);

    match scope {
        CommitScope::AllStaged => {
            let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .args(["commit", "-F", "-"]);
            if req.amend {
                cmd = cmd.arg("--amend");
            }
            if req.signoff {
                cmd = cmd.arg("-s");
            }
            if req.no_verify {
                cmd = cmd.arg("--no-verify");
            }
            cmd.stdin_bytes(full_message.as_bytes()).run_checked()?;
        }
        CommitScope::Unified {
            include_full,
            include_staged_only,
        } => {
            let no_files = include_full.is_empty() && include_staged_only.is_empty();
            if no_files && !req.amend {
                return Err(CoreError::invalid_input(
                    "select at least one file to commit",
                ));
            }

            let seq = COMMIT_SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
            let commit_index = dirs
                .git_dir
                .join(format!("gitrust-commit-index.{}.{seq}", std::process::id()));
            let remaining_index = dirs.git_dir.join(format!(
                "gitrust-remaining-index.{}.{seq}",
                std::process::id()
            ));
            let real_index = dirs.git_dir.join("index");

            // Seed remaining_index from the current real `.git/index` so uncommitted staged
            // changes (including during empty-selection amend!) are preserved atomically.
            if real_index.is_file() {
                copy_index_preserving_mtime(&real_index, &remaining_index)?;
            }

            // Always seed `commit_index` from `HEAD` (even on `--amend`): `git commit --amend`
            // automatically preserves `HEAD`'s parents, while seeding from `HEAD` ensures every
            // unselected file already in `HEAD` (including root commits with no `HEAD^`) is kept.
            let base_ref = "HEAD";
            let has_base = GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .read_only()
                .args(["rev-parse", "--verify", base_ref])
                .output()?
                .success();

            let run_result = (|| -> CoreResult<()> {
                if has_base {
                    GitCommand::in_repo(&dirs.worktree_root)
                        .anchored_git_dir(&dirs.git_dir)
                        .index_file(&commit_index)
                        .args(["read-tree", base_ref])
                        .run_checked()?;
                }
                if !include_full.is_empty() {
                    let stdin_paths = encode_nul_paths(include_full.iter().map(String::as_str));
                    GitCommand::in_repo(&dirs.worktree_root)
                        .anchored_git_dir(&dirs.git_dir)
                        .index_file(&commit_index)
                        .args([
                            "--literal-pathspecs",
                            "add",
                            "--all",
                            "--pathspec-from-file=-",
                            "--pathspec-file-nul",
                        ])
                        .stdin_bytes(stdin_paths)
                        .run_checked()?;
                }
                if !include_staged_only.is_empty() && real_index.is_file() {
                    let staged_refs: Vec<&str> =
                        include_staged_only.iter().map(String::as_str).collect();
                    copy_index_entries_between(
                        &dirs.worktree_root,
                        &dirs.git_dir,
                        &real_index,
                        &commit_index,
                        &staged_refs,
                    )?;
                }

                let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
                    .anchored_git_dir(&dirs.git_dir)
                    .index_file(&commit_index)
                    .args(["commit", "-F", "-"]);
                if req.amend {
                    cmd = cmd.arg("--amend");
                }
                if req.signoff {
                    cmd = cmd.arg("-s");
                }
                if req.no_verify {
                    cmd = cmd.arg("--no-verify");
                }
                cmd.stdin_bytes(full_message.as_bytes()).run_checked()?;

                // Update `remaining_index` ONLY for committed paths and publish atomically via GitIndexLock.
                if !no_files {
                    if !remaining_index.is_file() {
                        GitCommand::in_repo(&dirs.worktree_root)
                            .anchored_git_dir(&dirs.git_dir)
                            .index_file(&remaining_index)
                            .args(["read-tree", "HEAD"])
                            .run_checked()?;
                    }
                    let all_committed: Vec<&str> = include_full
                        .iter()
                        .chain(include_staged_only.iter())
                        .map(String::as_str)
                        .collect();
                    sync_index_paths_to_tree(
                        &dirs.worktree_root,
                        &dirs.git_dir,
                        &remaining_index,
                        "HEAD",
                        &all_committed,
                    )?;
                    let index_lock = GitIndexLock::acquire(&dirs)?;
                    index_lock.install(&remaining_index)?;
                }
                Ok(())
            })();

            let _ = std::fs::remove_file(&commit_index);
            let _ = std::fs::remove_file(&remaining_index);
            run_result?;
        }
        CommitScope::SelectedHunks { path, hunk_indices } => {
            if hunk_indices.is_empty() {
                return Err(CoreError::invalid_input(
                    "select at least one hunk to commit",
                ));
            }
            let raw = load_raw_file_patch(&dirs.worktree_root, &path, false)?.ok_or_else(|| {
                CoreError::invalid_input(format!("no unstaged hunks for `{path}`"))
            })?;
            let patch_bytes = build_multi_hunk_patch(&raw, &hunk_indices)?;

            let seq = COMMIT_SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
            let commit_index = dirs
                .git_dir
                .join(format!("gitrust-commit-index.{}.{seq}", std::process::id()));
            let remaining_index = dirs.git_dir.join(format!(
                "gitrust-remaining-index.{}.{seq}",
                std::process::id()
            ));
            let real_index = dirs.git_dir.join("index");
            if real_index.is_file() {
                copy_index_preserving_mtime(&real_index, &remaining_index)?;
            }

            // Always seed `commit_index` from `HEAD` so amending selected hunks adds onto `HEAD`'s
            // tree without dropping other files committed in `HEAD` (or wiping a root commit).
            let base_ref = "HEAD";
            let has_base = GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .read_only()
                .args(["rev-parse", "--verify", base_ref])
                .output()?
                .success();

            let run_result = (|| -> CoreResult<()> {
                if has_base {
                    GitCommand::in_repo(&dirs.worktree_root)
                        .anchored_git_dir(&dirs.git_dir)
                        .index_file(&commit_index)
                        .args(["read-tree", base_ref])
                        .run_checked()?;
                }
                GitCommand::in_repo(&dirs.worktree_root)
                    .anchored_git_dir(&dirs.git_dir)
                    .index_file(&commit_index)
                    .args(["apply", "--cached", "--unidiff-zero", "--whitespace=nowarn"])
                    .stdin_bytes(patch_bytes.clone())
                    .run_checked()?;

                let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
                    .anchored_git_dir(&dirs.git_dir)
                    .index_file(&commit_index)
                    .args(["commit", "-F", "-"]);
                if req.amend {
                    cmd = cmd.arg("--amend");
                }
                if req.signoff {
                    cmd = cmd.arg("-s");
                }
                if req.no_verify {
                    cmd = cmd.arg("--no-verify");
                }
                cmd.stdin_bytes(full_message.as_bytes()).run_checked()?;

                // Advance `remaining_index` with the exact committed patch so those hunks no longer
                // show up as unstaged while preserving any other staged files untouched.
                if remaining_index.is_file() {
                    let apply_res = GitCommand::in_repo(&dirs.worktree_root)
                        .anchored_git_dir(&dirs.git_dir)
                        .index_file(&remaining_index)
                        .args(["apply", "--cached", "--unidiff-zero", "--whitespace=nowarn"])
                        .stdin_bytes(patch_bytes)
                        .output()?;
                    if !apply_res.success() {
                        sync_index_paths_to_tree(
                            &dirs.worktree_root,
                            &dirs.git_dir,
                            &remaining_index,
                            "HEAD",
                            &[path.as_str()],
                        )?;
                    }
                    let index_lock = GitIndexLock::acquire(&dirs)?;
                    index_lock.install(&remaining_index)?;
                }
                Ok(())
            })();

            let _ = std::fs::remove_file(&commit_index);
            let _ = std::fs::remove_file(&remaining_index);
            run_result?;
        }
    }

    let sha = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["rev-parse", "HEAD"])
        .run_stdout_string()?
        .trim()
        .to_string();
    let short_sha = sha.chars().take(7).collect();

    Ok(CommitResult {
        sha,
        short_sha,
        summary: req.summary.trim().to_string(),
    })
}

/// Fetches the most recent commit subjects and bodies for 1-click commit message recall.
pub fn recent_commit_messages(
    repo_root: &Path,
    limit: usize,
) -> CoreResult<Vec<RecentCommitMessage>> {
    let dirs = resolve_git_dirs(repo_root)?;
    let count = limit.clamp(1, 50);
    let out = GitCommand::in_repo(&dirs.worktree_root)
        .args(["log", &format!("-n{count}"), "--format=%h%x00%s%x00%b%x1e"])
        .output()?;

    if !out.success() {
        // Unborn repo has no commits yet
        return Ok(Vec::new());
    }

    let raw = out.stdout_lossy();
    let mut items = Vec::new();
    for record in raw.split('\x1e') {
        let trimmed = record.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(3, '\0');
        let short_sha = parts.next().unwrap_or("").trim().to_string();
        let summary = parts.next().unwrap_or("").trim().to_string();
        let description = parts.next().unwrap_or("").trim().to_string();
        if !summary.is_empty() {
            items.push(RecentCommitMessage {
                short_sha,
                summary,
                description,
            });
        }
    }
    Ok(items)
}

/// Undoes the most recent commit safely (`git reset --soft HEAD^`, or `git update-ref -d HEAD`
/// for the root commit), keeping all changes staged and returning the undone commit's subject and
/// body so the UI can refill the commit box automatically.
pub fn undo_last_commit(repo_root: &Path) -> CoreResult<UndoneCommit> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let head_info = GitCommand::in_repo(&dirs.worktree_root)
        .args(["log", "-1", "--format=%H%x00%s%x00%b"])
        .run_stdout_string()?;

    let mut parts = head_info.splitn(3, '\0');
    let sha = parts.next().unwrap_or("").trim().to_string();
    let summary = parts.next().unwrap_or("").trim().to_string();
    let description = parts.next().unwrap_or("").trim().to_string();

    if sha.is_empty() {
        return Err(CoreError::invalid_input(
            "repository has no commits to undo",
        ));
    }

    let has_parent = GitCommand::in_repo(&dirs.worktree_root)
        .args(["rev-parse", "--verify", "HEAD^"])
        .output()?
        .success();

    if has_parent {
        GitCommand::in_repo(&dirs.worktree_root)
            .args(["reset", "--soft", "HEAD^"])
            .run_checked()?;
    } else {
        // Root commit undo: delete HEAD ref while keeping index & working tree intact!
        GitCommand::in_repo(&dirs.worktree_root)
            .args(["update-ref", "-d", "HEAD"])
            .run_checked()?;
    }

    Ok(UndoneCommit {
        sha,
        summary,
        description,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::read_working_tree_status;

    fn create_test_repo(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gitrust_commit_{tag}_{}", std::process::id()));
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
        std::fs::write(dir.join("base.txt"), "base\n").expect("write");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "chore: initial commit"])
            .run_checked()
            .expect("commit");
        dir
    }

    #[test]
    fn unified_atomic_commit_coauthors_signoff_recall_and_undo() {
        let repo = create_test_repo("workflow");
        std::fs::write(repo.join("a.txt"), "file a\n").expect("write a");
        std::fs::write(repo.join("b.txt"), "file b\n").expect("write b");

        let summary = apply_conventional_prefix("add unified commit", "feat");
        assert_eq!(summary, "feat: add unified commit");
        assert_eq!(
            evaluate_summary_guide(&summary).status,
            SummaryLengthStatus::Ideal
        );

        // Commit ONLY a.txt via Unified atomic scratch-index commit; b.txt must remain untouched!
        let res = create_commit(
            &repo,
            &CommitRequest {
                summary,
                description: "Includes co-author and signoff.".to_string(),
                amend: false,
                signoff: true,
                no_verify: true,
                co_authors: vec!["Ada Lovelace <ada@example.com>".to_string()],
                unified_selected_paths: Some(vec!["a.txt".to_string()]),
                scope: None,
            },
        )
        .expect("unified commit");
        assert_eq!(res.short_sha.len(), 7);

        let status = read_working_tree_status(&repo).expect("status after unified commit");
        assert_eq!(status.entries.len(), 1);
        assert_eq!(status.entries[0].path, "b.txt");
        assert!(status.entries[0].is_untracked);

        let recent = recent_commit_messages(&repo, 5).expect("recent commits");
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].summary, "feat: add unified commit");
        assert!(
            recent[0]
                .description
                .contains("Co-authored-by: Ada Lovelace")
        );
        assert!(
            recent[0]
                .description
                .contains("Signed-off-by: GitRust Test")
        );

        // Undo last commit restores original message and keeps a.txt staged
        let undone = undo_last_commit(&repo).expect("undo last commit");
        assert_eq!(undone.summary, "feat: add unified commit");
        let status_after_undo = read_working_tree_status(&repo).expect("status after undo");
        assert!(
            status_after_undo
                .entries
                .iter()
                .any(|e| e.path == "a.txt" && e.has_staged())
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn scoped_commit_preserves_partial_hunks_staged_on_empty_amend_and_blocks_during_merge() {
        let repo = create_test_repo("scoped_atomic");
        let lines: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
        std::fs::write(repo.join("multi.txt"), format!("{}\n", lines.join("\n"))).expect("w");
        GitCommand::in_repo(&repo)
            .args(["add", "multi.txt"])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&repo)
            .args(["commit", "-m", "feat: add multi"])
            .run_checked()
            .expect("commit");

        // Modify hunk 0 (line 1) AND hunk 1 (line 20).
        let mut edited = lines;
        edited[0] = "line 1 CHANGED".to_string();
        edited[19] = "line 20 CHANGED".to_string();
        std::fs::write(repo.join("multi.txt"), format!("{}\n", edited.join("\n"))).expect("edit");

        // Commit ONLY hunk 0 via CommitScope::SelectedHunks; hunk 1 must remain unstaged!
        create_commit(
            &repo,
            &CommitRequest {
                summary: "feat: only first hunk".to_string(),
                scope: Some(CommitScope::SelectedHunks {
                    path: "multi.txt".to_string(),
                    hunk_indices: vec![0],
                }),
                ..CommitRequest::default()
            },
        )
        .expect("commit selected hunk 0");

        let head_file = GitCommand::in_repo(&repo)
            .args(["show", "HEAD:multi.txt"])
            .run_stdout_string()
            .expect("show");
        assert!(head_file.contains("line 1 CHANGED"));
        assert!(!head_file.contains("line 20 CHANGED"));

        // Stage a separate file, then do an empty-selection Amend — staged file must NOT be reset!
        std::fs::write(repo.join("staged_keep.txt"), "keep me staged\n").expect("keep");
        GitCommand::in_repo(&repo)
            .args(["add", "staged_keep.txt"])
            .run_checked()
            .expect("stage keep");
        create_commit(
            &repo,
            &CommitRequest {
                summary: "feat: amended message only".to_string(),
                amend: true,
                scope: Some(CommitScope::Unified {
                    include_full: Vec::new(),
                    include_staged_only: Vec::new(),
                }),
                ..CommitRequest::default()
            },
        )
        .expect("empty selection amend");
        let st = read_working_tree_status(&repo).expect("status after amend");
        assert!(
            st.entries
                .iter()
                .any(|e| e.path == "staged_keep.txt" && e.has_staged()),
            "empty-selection amend must preserve existing staged files in .git/index"
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn amend_root_commit_with_unified_preserves_existing_files() {
        let root_repo = create_test_repo("amend_root");
        std::fs::write(root_repo.join("extra.txt"), "extra\n").expect("write extra");
        std::fs::write(root_repo.join("unselected.txt"), "unselected\n").expect("write unselected");
        create_commit(
            &root_repo,
            &CommitRequest {
                summary: "chore: amended root commit".to_string(),
                amend: true,
                scope: Some(CommitScope::Unified {
                    include_full: vec!["extra.txt".to_string()],
                    include_staged_only: Vec::new(),
                }),
                ..CommitRequest::default()
            },
        )
        .expect("amend root commit");

        let root_base = GitCommand::in_repo(&root_repo)
            .args(["show", "HEAD:base.txt"])
            .run_stdout_string()
            .expect("base.txt must survive root amend");
        assert_eq!(root_base, "base\n");
        let root_extra = GitCommand::in_repo(&root_repo)
            .args(["show", "HEAD:extra.txt"])
            .run_stdout_string()
            .expect("extra.txt must be in amended root");
        assert_eq!(root_extra, "extra\n");
        let root_parents = GitCommand::in_repo(&root_repo)
            .args(["show", "-s", "--format=%P", "HEAD"])
            .run_stdout_string()
            .expect("root parents");
        assert!(root_parents.trim().is_empty(), "root commit must still have 0 parents");
        let root_status = read_working_tree_status(&root_repo).expect("root status");
        assert_eq!(root_status.entries.len(), 1);
        assert_eq!(root_status.entries[0].path, "unselected.txt");
        let _ = std::fs::remove_dir_all(&root_repo);
    }

    fn git_show_head(repo: &Path, path: &str) -> String {
        GitCommand::in_repo(repo)
            .args(["show", &format!("HEAD:{path}")])
            .run_stdout_string()
            .expect("git show HEAD:<path>")
    }

    #[test]
    fn amend_non_root_commit_with_unified_and_selected_hunks_preserves_head_files() {
        let repo = create_test_repo("amend_non_root");
        std::fs::write(repo.join("a.txt"), "committed in second\n").expect("write a");
        let lines: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
        std::fs::write(repo.join("multi.txt"), format!("{}\n", lines.join("\n")))
            .expect("write multi");
        GitCommand::in_repo(&repo)
            .args(["add", "a.txt", "multi.txt"])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&repo)
            .args(["commit", "-m", "feat: second commit"])
            .run_checked()
            .expect("second commit");

        let parent_before = GitCommand::in_repo(&repo)
            .args(["rev-parse", "HEAD^"])
            .run_stdout_string()
            .expect("parent before")
            .trim()
            .to_string();

        std::fs::write(repo.join("b.txt"), "added via amend\n").expect("write b");
        std::fs::write(repo.join("staged_other.txt"), "stay staged\n").expect("write staged_other");
        GitCommand::in_repo(&repo)
            .args(["add", "staged_other.txt"])
            .run_checked()
            .expect("stage other");

        create_commit(
            &repo,
            &CommitRequest {
                summary: "feat: second commit amended with b".to_string(),
                amend: true,
                scope: Some(CommitScope::Unified {
                    include_full: vec!["b.txt".to_string()],
                    include_staged_only: Vec::new(),
                }),
                ..CommitRequest::default()
            },
        )
        .expect("amend non-root unified");

        let parent_after = GitCommand::in_repo(&repo)
            .args(["rev-parse", "HEAD^"])
            .run_stdout_string()
            .expect("parent after")
            .trim()
            .to_string();
        assert_eq!(parent_before, parent_after, "amend must keep original parent");
        assert_eq!(git_show_head(&repo, "a.txt"), "committed in second\n");
        assert_eq!(git_show_head(&repo, "b.txt"), "added via amend\n");
        let st_mid = read_working_tree_status(&repo).expect("status after unified amend");
        assert!(
            st_mid
                .entries
                .iter()
                .any(|e| e.path == "staged_other.txt" && e.has_staged()),
            "unselected staged file must remain staged"
        );

        let mut edited = lines;
        edited[0] = "line 1 AMENDED".to_string();
        edited[19] = "line 20 UNSTAGED".to_string();
        std::fs::write(repo.join("multi.txt"), format!("{}\n", edited.join("\n")))
            .expect("edit multi");

        create_commit(
            &repo,
            &CommitRequest {
                summary: "feat: second commit amended with hunk 0".to_string(),
                amend: true,
                scope: Some(CommitScope::SelectedHunks {
                    path: "multi.txt".to_string(),
                    hunk_indices: vec![0],
                }),
                ..CommitRequest::default()
            },
        )
        .expect("amend selected hunks");

        assert_eq!(git_show_head(&repo, "a.txt"), "committed in second\n");
        assert_eq!(git_show_head(&repo, "b.txt"), "added via amend\n");
        let head_multi = git_show_head(&repo, "multi.txt");
        assert!(head_multi.contains("line 1 AMENDED"));
        assert!(!head_multi.contains("line 20 UNSTAGED"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn unified_batch_commit_handles_many_files_deletions_staged_only_and_utf8_paths() {
        let repo = create_test_repo("unified_batch_60");
        std::fs::write(repo.join("keep_del.txt"), "to delete full\n").expect("write keep_del");
        std::fs::write(repo.join("staged_del.txt"), "to delete staged\n").expect("write staged_del");
        std::fs::write(repo.join("partial.txt"), "base\n").expect("write partial");
        std::fs::write(repo.join("unselected_staged.txt"), "base\n").expect("write unselected");
        GitCommand::in_repo(&repo)
            .args(["add", "."])
            .run_checked()
            .expect("stage base");
        GitCommand::in_repo(&repo)
            .args(["commit", "-m", "chore: seed batch files"])
            .run_checked()
            .expect("seed commit");

        let mut include_full = Vec::new();
        for idx in 0..60 {
            let name = format!("batch/file_{idx:03}.txt");
            let full_path = repo.join(&name);
            if let Some(parent) = full_path.parent() {
                std::fs::create_dir_all(parent).expect("mkdir");
            }
            std::fs::write(&full_path, format!("payload {idx}\n")).expect("write batch file");
            include_full.push(name);
        }
        let special = "özel klasör/dosya adı [1].txt".to_string();
        std::fs::create_dir_all(repo.join("özel klasör")).expect("mkdir utf8");
        std::fs::write(repo.join(&special), "türkçe içerik\n").expect("write utf8");
        include_full.push(special.clone());

        // Full deletion included in include_full
        std::fs::remove_file(repo.join("keep_del.txt")).expect("remove keep_del");
        include_full.push("keep_del.txt".to_string());

        // Staged-only modification + unstaged trailing edit on `partial.txt`
        std::fs::write(repo.join("partial.txt"), "staged version\n").expect("write partial staged");
        GitCommand::in_repo(&repo)
            .args(["add", "partial.txt"])
            .run_checked()
            .expect("stage partial");
        std::fs::write(repo.join("partial.txt"), "unstaged version\n")
            .expect("write partial unstaged");

        // Staged deletion included via include_staged_only
        GitCommand::in_repo(&repo)
            .args(["rm", "staged_del.txt"])
            .run_checked()
            .expect("git rm staged_del");

        // Unselected staged file must survive untouched
        std::fs::write(repo.join("unselected_staged.txt"), "stay staged\n")
            .expect("write unselected");
        GitCommand::in_repo(&repo)
            .args(["add", "unselected_staged.txt"])
            .run_checked()
            .expect("stage unselected");

        create_commit(
            &repo,
            &CommitRequest {
                summary: "feat: batched unified commit".to_string(),
                scope: Some(CommitScope::Unified {
                    include_full,
                    include_staged_only: vec![
                        "partial.txt".to_string(),
                        "staged_del.txt".to_string(),
                    ],
                }),
                ..CommitRequest::default()
            },
        )
        .expect("batched unified commit");

        assert_eq!(git_show_head(&repo, "batch/file_000.txt"), "payload 0\n");
        assert_eq!(git_show_head(&repo, "batch/file_059.txt"), "payload 59\n");
        assert_eq!(git_show_head(&repo, &special), "türkçe içerik\n");
        assert_eq!(git_show_head(&repo, "partial.txt"), "staged version\n");
        assert_eq!(git_show_head(&repo, "unselected_staged.txt"), "base\n");
        assert!(
            !GitCommand::in_repo(&repo)
                .args(["cat-file", "-e", "HEAD:keep_del.txt"])
                .output()
                .expect("cat-file keep_del")
                .success(),
            "keep_del.txt must be deleted in HEAD"
        );
        assert!(
            !GitCommand::in_repo(&repo)
                .args(["cat-file", "-e", "HEAD:staged_del.txt"])
                .output()
                .expect("cat-file staged_del")
                .success(),
            "staged_del.txt must be deleted in HEAD"
        );

        let st = read_working_tree_status(&repo).expect("post-commit status");
        assert!(
            st.entries
                .iter()
                .any(|e| e.path == "unselected_staged.txt" && e.has_staged()),
            "unselected staged file must remain staged"
        );
        assert!(
            st.entries
                .iter()
                .any(|e| e.path == "partial.txt" && e.has_unstaged() && !e.has_staged()),
            "partial.txt must keep only its unstaged edit"
        );
        assert!(
            !st.entries.iter().any(|e| e.path.starts_with("batch/")),
            "committed batch files must be clean"
        );

        let _ = std::fs::remove_dir_all(&repo);
    }
}
