//! Commit creation, Conventional Commit helpers, Unified-mode atomic scratch-index commits,
//! recent commit message recall, and 1-click Undo Last Commit (`git reset --soft HEAD^`).

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::runtime::repo_write_lock;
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
    /// When `Some`, executes an atomic Unified-View commit containing ONLY these paths without
    /// altering unchecked files in the working tree or leaking temporary index state on failure.
    pub unified_selected_paths: Option<Vec<String>>,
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
/// `--no-verify`, `Co-authored-by` trailers, and atomic Unified-View selective commits.
pub fn create_commit(repo_root: &Path, req: &CommitRequest) -> CoreResult<CommitResult> {
    if req.summary.trim().is_empty() {
        return Err(CoreError::invalid_input("commit summary cannot be empty"));
    }

    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let full_message = format_commit_message(&req.summary, &req.description, &req.co_authors);

    if let Some(selected_paths) = &req.unified_selected_paths {
        if selected_paths.is_empty() && !req.amend {
            return Err(CoreError::invalid_input(
                "select at least one file to commit",
            ));
        }

        // Atomic Unified commit using an isolated scratch index seeded from HEAD (or HEAD^ for amend).
        let seq = COMMIT_SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
        let scratch = dirs
            .git_dir
            .join(format!("gitrust-commit-index.{}.{seq}", std::process::id()));

        let base_ref = if req.amend { "HEAD^" } else { "HEAD" };
        let has_base = GitCommand::in_repo(&dirs.worktree_root)
            .args(["rev-parse", "--verify", base_ref])
            .output()?
            .success();

        let run_result = (|| -> CoreResult<()> {
            if has_base {
                GitCommand::in_repo(&dirs.worktree_root)
                    .index_file(&scratch)
                    .args(["read-tree", base_ref])
                    .run_checked()?;
            }
            if !selected_paths.is_empty() {
                GitCommand::in_repo(&dirs.worktree_root)
                    .index_file(&scratch)
                    .args(["add", "--all", "--"])
                    .args(selected_paths)
                    .run_checked()?;
            }

            let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
                .index_file(&scratch)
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

            // Synchronize the real index for the committed paths so they become clean while
            // leaving any unselected working tree edits intact.
            if !selected_paths.is_empty() {
                let _ = GitCommand::in_repo(&dirs.worktree_root)
                    .args(["reset", "-q", "HEAD", "--"])
                    .args(selected_paths)
                    .output();
            } else if req.amend {
                let _ = GitCommand::in_repo(&dirs.worktree_root)
                    .args(["reset", "-q", "HEAD"])
                    .output();
            }
            Ok(())
        })();

        let _ = std::fs::remove_file(&scratch);
        run_result?;
    } else {
        let mut cmd = GitCommand::in_repo(&dirs.worktree_root).args(["commit", "-F", "-"]);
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

    let sha = GitCommand::in_repo(&dirs.worktree_root)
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
}
