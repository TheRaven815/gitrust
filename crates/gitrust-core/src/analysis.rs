//! Multi-commit net analysis (`git log --stdin` + `git diff-tree --stdin`), File History,
//! line-by-line Git Blame, Revision Compare, Project Files tree + inline gutter diff +
//! single-hunk revert, and `pulldown-cmark` Markdown rendering AST.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::diff::{ComputedDiff, DiffOptions, parse_unified_diff};
use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::history::{
    CommitFileChange, CommitRecord, parse_multi_commit_raw_numstat_z, parse_nul_git_log,
    parse_raw_numstat_z,
};
use crate::platform::{
    is_reparse_or_symlink_dir, resolve_existing_inside_root, resolve_nofollow_leaf,
};
use crate::staging::{RawPatchHunk, parse_raw_file_patch};

/// Maximum stdout bytes buffered when running `git blame --porcelain` (16 MiB).
const MAX_BLAME_STDOUT_BYTES: usize = 16 * 1024 * 1024;

/// Maximum lines parsed from `git blame` output to guard against huge generated files.
const MAX_BLAME_LINES: usize = 15_000;

/// Ignored directories when listing workspace project files.
const IGNORED_PROJECT_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    ".nuxt",
    "dist",
    "build",
];

/// Combined net summary across multiple selected commits computed via single-process stdin
/// pipelines (`git log --stdin` + `git diff-tree --stdin`).
#[derive(Debug, Clone, Default)]
pub struct MultiCommitSummary {
    pub commits: Vec<CommitRecord>,
    pub files: Vec<CommitFileChange>,
    pub total_additions: u32,
    pub total_deletions: u32,
}

/// Single annotated source line parsed from `git blame --line-porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    pub line_no: usize,
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub author_time: i64,
    pub summary: String,
    pub content: String,
    /// `true` when this line starts a new contiguous commit group for cleaner gutter styling.
    pub is_group_start: bool,
}

/// Endpoint for Revision Compare: either a named commit/branch/tag ref or the live working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompareTarget {
    Ref(String),
    WorkingTree,
}

impl CompareTarget {
    pub fn display_label(&self) -> &str {
        match self {
            Self::Ref(r) => r.as_str(),
            Self::WorkingTree => "Working Tree",
        }
    }
}

/// Comparison summary between two [`CompareTarget`] endpoints.
#[derive(Debug, Clone)]
pub struct CompareSummary {
    pub left: CompareTarget,
    pub right: CompareTarget,
    pub files: Vec<CommitFileChange>,
    pub commits_between: Vec<CommitRecord>,
    pub total_additions: u32,
    pub total_deletions: u32,
}

/// Flat entry inside the Project Files explorer tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFileEntry {
    pub rel_path: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub size_bytes: u64,
}

/// Inline Git diff marker displayed in the Project File editor gutter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GutterMarkerKind {
    Added,
    Modified,
    Deleted,
}

/// Hunk descriptor for inline editor gutter display and single-hunk revert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorGutterHunk {
    pub hunk_index: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub kind: GutterMarkerKind,
    pub header: String,
    pub patch: RawPatchHunk,
}

/// Complete inline Git gutter diff state for an open project file.
#[derive(Debug, Clone, Default)]
pub struct FileGutterDiff {
    /// 1-based line number -> gutter marker.
    pub line_markers: BTreeMap<usize, (GutterMarkerKind, usize)>,
    pub hunks: Vec<EditorGutterHunk>,
}

/// Structured Markdown block parsed via `pulldown-cmark` for native preview rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownDocBlock {
    Heading { level: u8, text: String },
    Paragraph(String),
    CodeBlock { language: String, code: String },
    ListItem { ordered: bool, text: String },
    BlockQuote(String),
    HorizontalRule,
}

/// Loads the net tree change for a contiguous first-parent selection, or aggregate statistics
/// for disjoint commits for which no single base describes the selection.
pub fn load_multi_commit_summary(
    repo_root: &Path,
    shas: &[String],
) -> CoreResult<MultiCommitSummary> {
    if shas.is_empty() {
        return Ok(MultiCommitSummary::default());
    }

    let stdin_payload = format!("{}\n", shas.join("\n"));

    let log = GitCommand::in_repo(repo_root)
        .read_only()
        .args([
            "log",
            "--no-walk=unsorted",
            "--stdin",
            "--format=%H%x00%P%x00%an%x00%as%x00%at%x00%D%x00%s%x1e",
        ])
        .stdin_bytes(stdin_payload.as_bytes().to_vec())
        .run_stdout_string()?;
    let commits = parse_nul_git_log(&log);
    if let Some((base, tip)) = contiguous_range_base(repo_root, &commits)? {
        let files = diff_files(repo_root, &[base, tip])?;
        return Ok(summarize_commits(commits, files));
    }
    let combined = GitCommand::in_repo(repo_root)
        .read_only()
        .args([
            "log",
            "--no-walk=unsorted",
            "--stdin",
            "--root",
            "-m",
            "--first-parent",
            "-z",
            "-M",
            "--no-ext-diff",
            "--no-textconv",
            "--raw",
            "--numstat",
            "--format=",
        ])
        .stdin_bytes(stdin_payload.as_bytes().to_vec())
        .run_checked()?;

    let files = parse_multi_commit_raw_numstat_z(&combined.stdout);
    Ok(summarize_commits(commits, files))
}

fn summarize_commits(
    commits: Vec<CommitRecord>,
    files: Vec<CommitFileChange>,
) -> MultiCommitSummary {
    let total_additions = files.iter().map(|f| f.additions).sum();
    let total_deletions = files.iter().map(|f| f.deletions).sum();

    MultiCommitSummary {
        commits,
        files,
        total_additions,
        total_deletions,
    }
}

fn contiguous_range_base(
    repo: &Path,
    commits: &[CommitRecord],
) -> CoreResult<Option<(String, String)>> {
    let by_oid: HashMap<_, _> = commits
        .iter()
        .map(|commit| (commit.sha.as_str(), commit))
        .collect();
    let first_parents: HashSet<_> = commits
        .iter()
        .filter_map(|commit| commit.parents.first().map(String::as_str))
        .collect();
    let mut tips = commits
        .iter()
        .filter(|commit| !first_parents.contains(commit.sha.as_str()));
    let Some(tip) = tips.next() else {
        return Ok(None);
    };
    if tips.next().is_some() {
        return Ok(None);
    }
    let mut current = tip;
    let mut length = 1;
    while let Some(parent) = current
        .parents
        .first()
        .and_then(|oid| by_oid.get(oid.as_str()))
    {
        current = parent;
        length += 1;
    }
    if length != commits.len() {
        return Ok(None);
    }
    let base = match current.parents.first() {
        Some(parent) => parent.clone(),
        None => GitCommand::in_repo(repo)
            .args(["hash-object", "-t", "tree", "--stdin"])
            .stdin_bytes(Vec::new())
            .run_stdout_string()?
            .trim()
            .to_string(),
    };
    Ok(Some((base, tip.sha.clone())))
}

fn diff_files(repo: &Path, revisions: &[String]) -> CoreResult<Vec<CommitFileChange>> {
    let command = GitCommand::in_repo(repo).read_only().args([
        "diff",
        "-z",
        "-M",
        "--no-ext-diff",
        "--no-textconv",
    ]);
    let diff = command
        .args(["--raw", "--numstat"])
        .args(revisions)
        .arg("--")
        .run_checked()?;
    Ok(parse_raw_numstat_z(&diff.stdout))
}

/// Loads the combined diff for `file_path` across multiple selected commits (`shas`).
pub fn load_multi_commit_file_diff(
    repo_root: &Path,
    shas: &[String],
    file_path: &str,
    opts: &DiffOptions,
) -> CoreResult<ComputedDiff> {
    if shas.is_empty() {
        return Ok(parse_unified_diff(file_path, b"", *opts));
    }

    let unified = if opts.full_context {
        "--unified=999999"
    } else {
        "--unified=3"
    };

    let stdin_payload = format!("{}\n", shas.join("\n"));
    let log = GitCommand::in_repo(repo_root)
        .read_only()
        .args([
            "log",
            "--no-walk=unsorted",
            "--stdin",
            "--format=%H%x00%P%x00%an%x00%as%x00%at%x00%D%x00%s%x1e",
        ])
        .stdin_bytes(stdin_payload.as_bytes().to_vec())
        .run_stdout_string()?;
    if let Some((base, tip)) = contiguous_range_base(repo_root, &parse_nul_git_log(&log))? {
        let revisions = [base, tip];
        let files = diff_files(repo_root, &revisions)?;
        let mut git = GitCommand::in_repo(repo_root).read_only().args([
            "diff",
            "-M",
            "--no-ext-diff",
            "--no-textconv",
            unified,
        ]);
        if opts.ignore_whitespace {
            git = git.arg("-w");
        }
        git = git.args(&revisions).args(["--", file_path]);
        if let Some(previous) = files
            .iter()
            .find(|file| file.path == file_path)
            .and_then(|file| file.old_path.as_deref())
        {
            git = git.arg(previous);
        }
        let raw = git.run_stdout_capped(opts.max_file_bytes.saturating_add(1))?;
        return Ok(parse_unified_diff(file_path, &raw.stdout, *opts));
    }

    // Disjoint selections have no single meaningful base; show their individual patches.
    let mut cmd = GitCommand::in_repo(repo_root).args([
        "diff-tree",
        "--stdin",
        "--root",
        "-p",
        "-m",
        "--first-parent",
        "--no-commit-id",
        unified,
    ]);
    if opts.ignore_whitespace {
        cmd = cmd.arg("-w");
    }
    let raw = cmd
        .args(["--", file_path])
        .stdin_bytes(stdin_payload.into_bytes())
        .run_stdout_capped(opts.max_file_bytes.saturating_add(1))?;

    Ok(parse_unified_diff(file_path, &raw.stdout, *opts))
}

/// Loads commit history for a single file path (following renames via `--follow`).
pub fn load_file_history(
    repo_root: &Path,
    file_path: &str,
    limit: usize,
) -> CoreResult<Vec<CommitRecord>> {
    let max_arg = format!("--max-count={}", limit.max(1));
    let stdout = GitCommand::in_repo(repo_root)
        .args([
            "log",
            "--follow",
            &max_arg,
            "--format=%H%x00%P%x00%an%x00%as%x00%at%x00%D%x00%s%x1e",
            "--",
            file_path,
        ])
        .run_stdout_string()?;
    Ok(parse_nul_git_log(&stdout))
}

/// Loads line-by-line Git Blame annotations via `git blame --porcelain` with streaming memory
/// (16 MiB) and line-count (15,000 lines) caps.
pub fn load_file_blame(
    repo_root: &Path,
    file_path: &str,
    rev: Option<&str>,
) -> CoreResult<Vec<BlameLine>> {
    let mut cmd = GitCommand::in_repo(repo_root)
        .read_only()
        .args(["blame", "--porcelain"]);
    if let Some(r) = rev.map(str::trim).filter(|s| !s.is_empty()) {
        cmd = cmd.arg(r);
    }
    let out = cmd
        .args(["--", file_path])
        .run_stdout_capped(MAX_BLAME_STDOUT_BYTES)?;
    Ok(parse_blame_porcelain(&out.stdout_lossy()))
}

/// Parses `git blame --porcelain` (and `--line-porcelain`) output into [`BlameLine`] entries,
/// caching per-commit metadata so compact `--porcelain` output works without repeating headers.
pub fn parse_blame_porcelain(stdout: &str) -> Vec<BlameLine> {
    let mut lines = Vec::new();
    let mut commit_meta: HashMap<String, (String, i64, String)> = HashMap::new();
    let mut cur_sha = String::new();
    let mut cur_line_no = 0_usize;
    let mut cur_author = String::new();
    let mut cur_time = 0_i64;
    let mut cur_summary = String::new();
    let mut prev_sha = String::new();

    for raw in stdout.lines() {
        if let Some(content) = raw.strip_prefix('\t') {
            if lines.len() >= MAX_BLAME_LINES {
                break;
            }
            if !cur_sha.is_empty() {
                if !cur_author.is_empty() || cur_time != 0 || !cur_summary.is_empty() {
                    commit_meta.insert(
                        cur_sha.clone(),
                        (cur_author.clone(), cur_time, cur_summary.clone()),
                    );
                } else if let Some((a, t, s)) = commit_meta.get(&cur_sha) {
                    cur_author.clone_from(a);
                    cur_time = *t;
                    cur_summary.clone_from(s);
                }
            }
            let short_sha: String = cur_sha.chars().take(7).collect();
            let is_group_start = cur_sha != prev_sha;
            prev_sha.clone_from(&cur_sha);
            lines.push(BlameLine {
                line_no: if cur_line_no == 0 {
                    lines.len() + 1
                } else {
                    cur_line_no
                },
                sha: cur_sha.clone(),
                short_sha,
                author: cur_author.clone(),
                author_time: cur_time,
                summary: cur_summary.clone(),
                content: content.to_string(),
                is_group_start,
            });
            continue;
        }

        if let Some(author) = raw.strip_prefix("author ") {
            cur_author = author.trim().to_string();
        } else if let Some(ts) = raw.strip_prefix("author-time ") {
            cur_time = ts.trim().parse::<i64>().unwrap_or(0);
        } else if let Some(sum) = raw.strip_prefix("summary ") {
            cur_summary = sum.trim().to_string();
        } else {
            let mut parts = raw.split_whitespace();
            if let (Some(sha), Some(_orig_ln), Some(final_ln)) =
                (parts.next(), parts.next(), parts.next())
                && sha.len() >= 40
                && sha.bytes().all(|b| b.is_ascii_hexdigit())
            {
                cur_sha = sha.to_string();
                cur_line_no = final_ln.parse::<usize>().unwrap_or(0);
                if let Some((a, t, s)) = commit_meta.get(&cur_sha) {
                    cur_author.clone_from(a);
                    cur_time = *t;
                    cur_summary.clone_from(s);
                } else {
                    cur_author.clear();
                    cur_time = 0;
                    cur_summary.clear();
                }
            }
        }
    }

    lines
}

/// Compares any two revisions (`Ref` or `WorkingTree`) and returns changed files plus commits
/// between them (when both endpoints are refs).
pub fn compare_revisions(
    repo_root: &Path,
    left: &CompareTarget,
    right: &CompareTarget,
) -> CoreResult<CompareSummary> {
    let mut diff_args: Vec<String> = Vec::new();
    let mut commits_between = Vec::new();

    match (left, right) {
        (CompareTarget::Ref(a), CompareTarget::Ref(b)) => {
            diff_args.push(a.clone());
            diff_args.push(b.clone());
            let range = format!("{a}..{b}");
            if let Ok(log_out) = GitCommand::in_repo(repo_root)
                .args([
                    "log",
                    "--max-count=100",
                    "--format=%H%x00%P%x00%an%x00%as%x00%at%x00%D%x00%s%x1e",
                    &range,
                ])
                .run_stdout_string()
            {
                commits_between = parse_nul_git_log(&log_out);
            }
        }
        (CompareTarget::Ref(a), CompareTarget::WorkingTree) => {
            diff_args.push(a.clone());
        }
        (CompareTarget::WorkingTree, CompareTarget::Ref(b)) => {
            diff_args.push("-R".to_string());
            diff_args.push(b.clone());
        }
        (CompareTarget::WorkingTree, CompareTarget::WorkingTree) => {
            return Ok(CompareSummary {
                left: left.clone(),
                right: right.clone(),
                files: Vec::new(),
                commits_between: Vec::new(),
                total_additions: 0,
                total_deletions: 0,
            });
        }
    }

    let files = diff_files(repo_root, &diff_args)?;
    let total_additions = files.iter().map(|f| f.additions).sum();
    let total_deletions = files.iter().map(|f| f.deletions).sum();

    Ok(CompareSummary {
        left: left.clone(),
        right: right.clone(),
        files,
        commits_between,
        total_additions,
        total_deletions,
    })
}

/// Loads the diff of a single `file_path` between `left` and `right` [`CompareTarget`] endpoints.
pub fn load_compare_file_diff(
    repo_root: &Path,
    left: &CompareTarget,
    right: &CompareTarget,
    file_path: &str,
    opts: &DiffOptions,
) -> CoreResult<ComputedDiff> {
    let unified = if opts.full_context {
        "--unified=999999"
    } else {
        "--unified=3"
    };

    let mut cmd = GitCommand::in_repo(repo_root).args(["diff", unified]);
    if opts.ignore_whitespace {
        cmd = cmd.arg("-w");
    }
    match (left, right) {
        (CompareTarget::Ref(a), CompareTarget::Ref(b)) => {
            cmd = cmd.args([a.as_str(), b.as_str()]);
        }
        (CompareTarget::Ref(a), CompareTarget::WorkingTree) => {
            cmd = cmd.arg(a.as_str());
        }
        (CompareTarget::WorkingTree, CompareTarget::Ref(b)) => {
            cmd = cmd.args(["-R", b.as_str()]);
        }
        (CompareTarget::WorkingTree, CompareTarget::WorkingTree) => {
            return Ok(parse_unified_diff(file_path, b"", *opts));
        }
    }

    let raw = cmd.args(["--", file_path]).run_stdout_string()?;
    Ok(parse_unified_diff(file_path, raw.as_bytes(), *opts))
}

/// Walks the repository directory tree (skipping `.git`, `target`, `node_modules`, and junctions)
/// to populate the Project Files explorer tab.
pub fn list_project_files(
    repo_root: &Path,
    max_entries: usize,
) -> CoreResult<Vec<ProjectFileEntry>> {
    let mut out = Vec::new();
    walk_project_dir(repo_root, repo_root, 0, max_entries.max(1), &mut out);
    Ok(out)
}

fn walk_project_dir(
    base: &Path,
    dir: &Path,
    depth: usize,
    max_entries: usize,
    out: &mut Vec<ProjectFileEntry>,
) {
    if out.len() >= max_entries || depth > 8 || is_reparse_or_symlink_dir(dir) {
        return;
    }

    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };

    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    let mut files: Vec<(String, PathBuf, u64)> = Vec::new();

    for entry in read_dir.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if is_reparse_or_symlink_dir(&path)
                || IGNORED_PROJECT_DIRS
                    .iter()
                    .any(|ign| name.eq_ignore_ascii_case(ign))
            {
                continue;
            }
            dirs.push((name, path));
        } else if path.is_file() {
            let size = entry.metadata().map_or(0, |m| m.len());
            files.push((name, path, size));
        }
    }

    dirs.sort_by_key(|a| a.0.to_ascii_lowercase());
    files.sort_by_key(|a| a.0.to_ascii_lowercase());

    for (name, path) in dirs {
        if out.len() >= max_entries {
            return;
        }
        let rel = path
            .strip_prefix(base)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        out.push(ProjectFileEntry {
            rel_path: rel,
            name,
            depth,
            is_dir: true,
            size_bytes: 0,
        });
        walk_project_dir(base, &path, depth + 1, max_entries, out);
    }

    for (name, path, size_bytes) in files {
        if out.len() >= max_entries {
            return;
        }
        let rel = path
            .strip_prefix(base)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        out.push(ProjectFileEntry {
            rel_path: rel,
            name,
            depth,
            is_dir: false,
            size_bytes,
        });
    }
}

/// Reads a UTF-8 project file with path-traversal/symlink-escape checks and a streaming byte cap
/// (default 2 MiB) so huge files can never trigger OOM before the size check runs.
pub fn read_project_file(repo_root: &Path, rel_path: &str, max_bytes: usize) -> CoreResult<String> {
    let full = resolve_existing_inside_root(repo_root, rel_path)?;
    let file = std::fs::File::open(&full)
        .map_err(|e| CoreError::io(format!("reading project file '{rel_path}'"), e))?;
    let cap = (max_bytes as u64).saturating_add(1);
    let mut bytes = Vec::with_capacity(max_bytes.min(64 * 1024));
    file.take(cap)
        .read_to_end(&mut bytes)
        .map_err(|e| CoreError::io(format!("reading project file '{rel_path}'"), e))?;
    if bytes.len() > max_bytes {
        return Err(CoreError::invalid_input(format!(
            "file '{rel_path}' exceeds {} KiB viewer limit",
            max_bytes / 1024
        )));
    }
    if bytes[..bytes.len().min(4096)].contains(&0) {
        return Err(CoreError::invalid_input(format!(
            "file '{rel_path}' appears to be binary"
        )));
    }
    String::from_utf8(bytes)
        .map_err(|_| CoreError::invalid_input(format!("file '{rel_path}' is not valid UTF-8")))
}

/// Saves edited content back to `rel_path` inside `repo_root`, rejecting path traversal, `.git`
/// writes, and symlink/junction targets.
pub fn write_project_file(repo_root: &Path, rel_path: &str, content: &str) -> CoreResult<()> {
    let dirs = crate::worktree::resolve_git_dirs(repo_root)?;
    let lock = crate::runtime::repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let full = resolve_nofollow_leaf(repo_root, rel_path)?;
    std::fs::write(&full, content.as_bytes())
        .map_err(|e| CoreError::io(format!("saving project file '{rel_path}'"), e))
}

/// Computes inline Git gutter change markers (Added / Modified / Deleted) for `rel_path` against
/// the Git index (`index..worktree`) so the Project File editor gutter and single-hunk revert
/// share the exact same diff base and hunk indices (including in unborn repositories).
#[allow(clippy::too_many_lines)]
pub fn load_file_gutter_diff(repo_root: &Path, rel_path: &str) -> CoreResult<FileGutterDiff> {
    let dirs = crate::worktree::resolve_git_dirs(repo_root)?;
    let git = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only();
    let raw = git
        .clone()
        .args([
            "diff",
            "-U0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--",
            rel_path,
        ])
        .run_stdout_capped(4 * 1024 * 1024)?;
    if raw.stdout_truncated {
        return Ok(FileGutterDiff::default());
    }
    let mut raw_patch = parse_raw_file_patch(&raw.stdout);
    let normalized_rel = rel_path.replace('\\', "/");
    if raw_patch.is_none()
        && !normalized_rel.is_empty()
        && git
            .args([
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                rel_path,
            ])
            .run_stdout_capped(8192)?
            .stdout
            .split(|&b| b == 0)
            .any(|entry| entry == normalized_rel.as_bytes())
        && let Ok(text) = read_project_file(&dirs.worktree_root, rel_path, 2 * 1024 * 1024)
        && !text.is_empty()
    {
        let count = text.split_inclusive('\n').count();
        let mut patch =
            format!("diff --git a/file b/file\n--- /dev/null\n+++ b/file\n@@ -0,0 +1,{count} @@\n");
        for line in text.split_inclusive('\n') {
            patch.push('+');
            patch.push_str(line);
        }
        if !text.ends_with('\n') {
            patch.push_str("\n\\ No newline at end of file\n");
        }
        raw_patch = parse_raw_file_patch(patch.as_bytes());
    }
    let Some(raw_patch) = raw_patch else {
        return Ok(FileGutterDiff::default());
    };
    let mut gutter = FileGutterDiff::default();

    for (hunk_idx, hunk) in raw_patch.hunks.iter().enumerate() {
        let mut has_add = false;
        let mut has_del = false;
        let mut new_ln = hunk.new_start;
        let mut changed_new_lines = Vec::new();

        for line in &hunk.lines {
            match line.kind {
                crate::staging::RawPatchLineKind::Context => {
                    new_ln += 1;
                }
                crate::staging::RawPatchLineKind::Added => {
                    has_add = true;
                    changed_new_lines.push(new_ln);
                    new_ln += 1;
                }
                crate::staging::RawPatchLineKind::Removed => {
                    has_del = true;
                }
                crate::staging::RawPatchLineKind::NoNewline => {}
            }
        }

        let kind = match (has_add, has_del) {
            (true, true) => GutterMarkerKind::Modified,
            (true, false) => GutterMarkerKind::Added,
            (false, true) => GutterMarkerKind::Deleted,
            (false, false) => continue,
        };

        if changed_new_lines.is_empty() {
            let anchor = hunk.new_start.max(1);
            gutter.line_markers.insert(anchor, (kind, hunk_idx));
        } else {
            for ln in changed_new_lines {
                gutter.line_markers.insert(ln, (kind, hunk_idx));
            }
        }

        gutter.hunks.push(EditorGutterHunk {
            hunk_index: hunk_idx,
            new_start: hunk.new_start,
            new_count: hunk.new_count,
            kind,
            header: format!(
                "@@ -{},{} +{},{} @@",
                hunk.old_start, hunk.old_count, hunk.new_start, hunk.new_count
            ),
            patch: hunk.clone(),
        });
    }

    Ok(gutter)
}

/// Inverts a Git hunk in the editor buffer only after verifying the exact postimage,
/// preserving the buffer's line-ending style (`\r\n` vs `\n`).
pub fn rollback_hunk_in_text(text: &str, hunk: &EditorGutterHunk) -> CoreResult<String> {
    use crate::staging::RawPatchLineKind::{Added, Context, NoNewline, Removed};
    let patch = &hunk.patch;
    let mut lines = text.split_inclusive('\n');
    let line_index = if patch.new_count == 0 {
        patch.new_start
    } else {
        patch.new_start.saturating_sub(1)
    };
    let mut skipped_lines = 0usize;
    let mut start = 0usize;
    for line in lines.by_ref().take(line_index) {
        start += line.len();
        skipped_lines += 1;
    }
    if skipped_lines < line_index {
        return Err(CoreError::invalid_input(
            "the editor no longer matches this hunk; reopen the file to refresh its gutter",
        ));
    }
    let actual: String = lines.take(patch.new_count).collect();
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut last = None;
    for line in &patch.lines {
        let value = &line.raw_bytes[1..];
        match line.kind {
            Context => {
                before.extend(value);
                after.extend(value);
            }
            Added => after.extend(value),
            Removed => before.extend(value),
            NoNewline => {
                if matches!(last, Some(Context | Removed)) && before.last() == Some(&b'\n') {
                    before.pop();
                }
                if matches!(last, Some(Context | Added)) && after.last() == Some(&b'\n') {
                    after.pop();
                }
            }
        }
        last = Some(line.kind);
    }
    let normalized = |value: &[u8]| -> CoreResult<String> {
        let text = std::str::from_utf8(value)
            .map_err(|_| CoreError::invalid_input("hunk is not UTF-8"))?;
        Ok(text.replace("\r\n", "\n"))
    };
    if normalized(&after)? != actual.replace("\r\n", "\n") {
        return Err(CoreError::invalid_input(
            "the editor no longer matches this hunk; reopen the file to refresh its gutter",
        ));
    }
    let uses_crlf = if actual.contains("\r\n") {
        true
    } else if actual.contains('\n') {
        false
    } else {
        text.contains("\r\n")
    };
    let before_lf = normalized(&before)?;
    let replacement = if uses_crlf {
        before_lf.replace('\n', "\r\n")
    } else {
        before_lf
    };
    let mut output = text.to_string();
    output.replace_range(start..start + actual.len(), &replacement);
    Ok(output)
}

/// Reverts a single unstaged hunk inside `rel_path` directly from the Project File editor gutter,
/// using the exact `-U0` index-vs-worktree hunk returned by [`load_file_gutter_diff`].
pub fn revert_editor_hunk(repo_root: &Path, rel_path: &str, hunk_index: usize) -> CoreResult<()> {
    let dirs = crate::worktree::resolve_git_dirs(repo_root)?;
    let lock = crate::runtime::repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let gutter = load_file_gutter_diff(&dirs.worktree_root, rel_path)?;
    let hunk = gutter
        .hunks
        .into_iter()
        .find(|h| h.hunk_index == hunk_index)
        .ok_or_else(|| {
            CoreError::invalid_input(format!(
                "gutter hunk index {hunk_index} out of range for '{rel_path}'"
            ))
        })?;
    let full = resolve_nofollow_leaf(&dirs.worktree_root, rel_path)?;
    let current = std::fs::read_to_string(&full)
        .map_err(|e| CoreError::io(format!("reading project file '{rel_path}'"), e))?;
    let reverted = rollback_hunk_in_text(&current, &hunk)?;
    std::fs::write(&full, reverted.as_bytes())
        .map_err(|e| CoreError::io(format!("reverting project file '{rel_path}'"), e))
}

/// Parses Markdown text into structured [`MarkdownDocBlock`] elements using `pulldown-cmark`.
#[allow(clippy::too_many_lines)]
pub fn parse_markdown_document(markdown: &str) -> Vec<MarkdownDocBlock> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(markdown, options);
    let mut blocks = Vec::new();
    let mut cur_text = String::new();
    let mut heading_level: Option<u8> = None;
    let mut code_lang: Option<String> = None;
    let mut in_blockquote = false;
    let mut in_list_item = false;
    let mut list_ordered_stack: Vec<bool> = Vec::new();

    for event in parser {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                cur_text.clear();
                heading_level = Some(match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                });
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(level) = heading_level.take() {
                    let trimmed = cur_text.trim().to_string();
                    if !trimmed.is_empty() {
                        blocks.push(MarkdownDocBlock::Heading {
                            level,
                            text: trimmed,
                        });
                    }
                    cur_text.clear();
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                cur_text.clear();
                let lang = match kind {
                    pulldown_cmark::CodeBlockKind::Fenced(l) => l.to_string(),
                    pulldown_cmark::CodeBlockKind::Indented => String::new(),
                };
                code_lang = Some(lang);
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(language) = code_lang.take() {
                    blocks.push(MarkdownDocBlock::CodeBlock {
                        language,
                        code: cur_text.trim_end_matches('\n').to_string(),
                    });
                    cur_text.clear();
                }
            }
            Event::Start(Tag::List(start)) => {
                list_ordered_stack.push(start.is_some());
            }
            Event::End(TagEnd::List(_)) => {
                list_ordered_stack.pop();
            }
            Event::Start(Tag::Item) => {
                cur_text.clear();
                in_list_item = true;
            }
            Event::End(TagEnd::Item) => {
                in_list_item = false;
                let trimmed = cur_text.trim().to_string();
                if !trimmed.is_empty() {
                    let ordered = list_ordered_stack.last().copied().unwrap_or(false);
                    blocks.push(MarkdownDocBlock::ListItem {
                        ordered,
                        text: trimmed,
                    });
                }
                cur_text.clear();
            }
            Event::Start(Tag::BlockQuote(_)) => {
                cur_text.clear();
                in_blockquote = true;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                in_blockquote = false;
                let trimmed = cur_text.trim().to_string();
                if !trimmed.is_empty() {
                    blocks.push(MarkdownDocBlock::BlockQuote(trimmed));
                }
                cur_text.clear();
            }
            Event::Start(Tag::Paragraph) => {
                if !in_list_item && !in_blockquote {
                    cur_text.clear();
                }
            }
            Event::End(TagEnd::Paragraph) => {
                if !in_list_item && !in_blockquote && heading_level.is_none() && code_lang.is_none()
                {
                    let trimmed = cur_text.trim().to_string();
                    if !trimmed.is_empty() {
                        blocks.push(MarkdownDocBlock::Paragraph(trimmed));
                    }
                    cur_text.clear();
                } else if !cur_text.is_empty() && !cur_text.ends_with('\n') {
                    cur_text.push(' ');
                }
            }
            Event::Rule => {
                blocks.push(MarkdownDocBlock::HorizontalRule);
            }
            Event::Text(text) => {
                cur_text.push_str(&text);
            }
            Event::Code(code) => {
                cur_text.push('`');
                cur_text.push_str(&code);
                cur_text.push('`');
            }
            Event::SoftBreak => {
                cur_text.push(' ');
            }
            Event::HardBreak => {
                cur_text.push('\n');
            }
            Event::TaskListMarker(checked) => {
                cur_text.push_str(if checked { "[x] " } else { "[ ] " });
            }
            _ => {}
        }
    }

    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_temp_repo(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gitrust_analysis_{label}_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        GitCommand::new(Some(&dir))
            .args(["init"])
            .run_checked()
            .expect("git init");
        GitCommand::in_repo(&dir)
            .args(["config", "user.name", "Tester"])
            .run_checked()
            .expect("user.name");
        GitCommand::in_repo(&dir)
            .args(["config", "user.email", "tester@example.com"])
            .run_checked()
            .expect("user.email");
        GitCommand::in_repo(&dir)
            .args(["config", "core.autocrlf", "false"])
            .run_checked()
            .expect("autocrlf");
        dir
    }

    #[test]
    fn gutter_diff_aligns_index_hunks_preserves_crlf_and_avoids_prefix_false_positives() {
        let repo = init_temp_repo("gutter_align");

        // 1. Unborn repo: stage a file then edit in worktree -> must diff index..worktree (not --cached).
        std::fs::write(repo.join("unborn.txt"), "alpha\nbeta\ngamma\n").expect("write unborn");
        GitCommand::in_repo(&repo)
            .args(["add", "unborn.txt"])
            .run_checked()
            .expect("stage unborn");
        std::fs::write(repo.join("unborn.txt"), "alpha\nbeta_wt\ngamma\n").expect("edit unborn");
        let unborn_gutter = load_file_gutter_diff(&repo, "unborn.txt").expect("unborn gutter");
        assert_eq!(unborn_gutter.hunks.len(), 1);
        assert_eq!(
            rollback_hunk_in_text("alpha\nbeta_wt\ngamma\n", &unborn_gutter.hunks[0])
                .expect("rollback unborn"),
            "alpha\nbeta\ngamma\n"
        );

        // 2. Untracked prefix false positive: `foo/bar.rs` untracked must NOT match `foo`!
        std::fs::create_dir_all(repo.join("foo")).expect("mkdir foo");
        std::fs::write(repo.join("foo/bar.rs"), "fn hi() {}\n").expect("write foo/bar.rs");
        std::fs::write(repo.join("foobar.rs"), "fn other() {}\n").expect("write foobar.rs");
        let prefix_gutter = load_file_gutter_diff(&repo, "foo").expect("prefix gutter");
        assert!(prefix_gutter.hunks.is_empty());
        let exact_gutter = load_file_gutter_diff(&repo, "foobar.rs").expect("exact untracked");
        assert_eq!(exact_gutter.hunks.len(), 1);

        // 3. Committed CRLF file with BOTH staged edit and two close unstaged edits (1 line apart):
        //    -U0 produces 2 unstaged hunks; revert_editor_hunk(1) must revert ONLY hunk 1 and preserve CRLF!
        std::fs::write(
            repo.join("crlf.txt"),
            b"l1\r\nl2\r\nl3\r\nl4\r\nl5\r\nl6\r\nl7\r\n",
        )
        .expect("write crlf base");
        GitCommand::in_repo(&repo)
            .args(["add", "crlf.txt"])
            .run_checked()
            .expect("add crlf");
        GitCommand::in_repo(&repo)
            .args(["commit", "-m", "base"])
            .run_checked()
            .expect("commit");

        // Stage change on l1.
        std::fs::write(
            repo.join("crlf.txt"),
            b"l1_staged\r\nl2\r\nl3\r\nl4\r\nl5\r\nl6\r\nl7\r\n",
        )
        .expect("write staged");
        GitCommand::in_repo(&repo)
            .args(["add", "crlf.txt"])
            .run_checked()
            .expect("stage l1");

        // Unstaged edits on l4 and l6 (1 unchanged line between them -> 2 `-U0` hunks, 1 `-U3` hunk).
        let wt_crlf = "l1_staged\r\nl2\r\nl3\r\nl4_edit\r\nl5\r\nl6_edit\r\nl7\r\n";
        std::fs::write(repo.join("crlf.txt"), wt_crlf.as_bytes()).expect("write wt");

        let gutter = load_file_gutter_diff(&repo, "crlf.txt").expect("crlf gutter");
        assert_eq!(
            gutter.hunks.len(),
            2,
            "staged l1 must not shift unstaged hunks and -U0 must split l4 & l6"
        );

        let rolled = rollback_hunk_in_text(wt_crlf, &gutter.hunks[1]).expect("rollback hunk 1");
        assert_eq!(
            rolled,
            "l1_staged\r\nl2\r\nl3\r\nl4_edit\r\nl5\r\nl6\r\nl7\r\n"
        );
        // Truncated stale buffer must be rejected.
        assert!(rollback_hunk_in_text("l1_staged\r\n", &gutter.hunks[1]).is_err());

        // revert_editor_hunk on disk must match hunk 1 exactly and keep CRLF.
        revert_editor_hunk(&repo, "crlf.txt", 1).expect("revert hunk 1");
        let on_disk = std::fs::read(repo.join("crlf.txt")).expect("read disk");
        assert_eq!(
            on_disk,
            b"l1_staged\r\nl2\r\nl3\r\nl4_edit\r\nl5\r\nl6\r\nl7\r\n"
        );

        let _ = std::fs::remove_dir_all(&repo);
    }
}
