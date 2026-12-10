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
use crate::history::{CommitFileChange, CommitRecord, parse_nul_git_log};
use crate::platform::{
    is_reparse_or_symlink_dir, resolve_existing_inside_root, resolve_nofollow_leaf,
};
use crate::staging::{RawPatchHunk, discard_hunk, parse_raw_file_patch};
use crate::status::FileStatusKind;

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
        .args([
            "log",
            "--no-walk=unsorted",
            "--stdin",
            "--root",
            "-m",
            "--first-parent",
            "--raw",
            "--numstat",
            "--format=",
        ])
        .stdin_bytes(stdin_payload.as_bytes().to_vec())
        .run_stdout_string()?;

    let mut file_map: BTreeMap<String, CommitFileChange> = BTreeMap::new();

    for line in combined.lines() {
        if line.is_empty() {
            continue;
        }
        // `--raw` line: `:100644 100644 <old> <new> <status>\t<path>[\t<new_path>]`
        if line.starts_with(':')
            && let Some((meta_part, path_part)) = line.split_once('\t')
        {
            let status_tok = meta_part.split_whitespace().last().unwrap_or("M");
            let status = parse_status_char(status_tok.chars().next().unwrap_or('M'));
            let mut paths = path_part.split('\t');
            let (old, clean_path) = match (paths.next(), paths.next()) {
                (Some(old), Some(new_p)) => (Some(old.to_owned()), new_p),
                (Some(p), None) => (None, p),
                _ => continue,
            };
            if !clean_path.is_empty() {
                file_map
                    .entry(clean_path.to_string())
                    .and_modify(|e| {
                        e.status = status;
                        if old.is_some() {
                            e.old_path.clone_from(&old);
                        }
                    })
                    .or_insert_with(|| CommitFileChange {
                        path: clean_path.to_string(),
                        old_path: old,
                        status,
                        additions: 0,
                        deletions: 0,
                    });
            }
            continue;
        }

        // `--numstat` line: `<add>\t<del>\t<path>`
        let mut parts = line.splitn(3, '\t');
        let Some(add_s) = parts.next() else { continue };
        let Some(del_s) = parts.next() else { continue };
        let Some(path) = parts.next() else { continue };
        let clean_path = path.trim();
        if clean_path.is_empty() {
            continue;
        }
        let add = add_s.parse::<u32>().unwrap_or(0);
        let del = del_s.parse::<u32>().unwrap_or(0);
        let entry = file_map
            .entry(clean_path.to_string())
            .or_insert_with(|| CommitFileChange {
                path: clean_path.to_string(),
                old_path: None,
                status: FileStatusKind::Modified,
                additions: 0,
                deletions: 0,
            });
        entry.additions = entry.additions.saturating_add(add);
        entry.deletions = entry.deletions.saturating_add(del);
    }

    Ok(summarize_commits(commits, file_map.into_values().collect()))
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
    let mut records = diff.stdout.split(|byte| *byte == 0).peekable();
    let mut files = Vec::new();
    while records
        .peek()
        .is_some_and(|record| record.starts_with(b":"))
    {
        let header = String::from_utf8_lossy(records.next().unwrap_or_default());
        let status = parse_status_char(
            header
                .split_whitespace()
                .last()
                .and_then(|code| code.chars().next())
                .unwrap_or('M'),
        );
        let Some(path) = records.next() else {
            break;
        };
        let mut path = String::from_utf8_lossy(path).into_owned();
        let old_path = if matches!(status, FileStatusKind::Renamed | FileStatusKind::Copied) {
            let Some(destination) = records.next() else {
                break;
            };
            Some(std::mem::replace(
                &mut path,
                String::from_utf8_lossy(destination).into_owned(),
            ))
        } else {
            None
        };
        files.push(CommitFileChange {
            path,
            old_path,
            status,
            additions: 0,
            deletions: 0,
        });
    }
    let mut by_path = HashMap::new();
    while let Some(record) = records.next().filter(|record| !record.is_empty()) {
        let record = String::from_utf8_lossy(record);
        let mut fields = record.splitn(3, '\t');
        let adds = fields
            .next()
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(0);
        let dels = fields
            .next()
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(0);
        let Some(path) = fields.next() else {
            continue;
        };
        let path = if path.is_empty() {
            records.next(); // source of a rename or copy
            let Some(destination) = records.next() else {
                break;
            };
            String::from_utf8_lossy(destination).into_owned()
        } else {
            path.to_owned()
        };
        by_path.insert(path, (adds, dels));
    }
    for file in &mut files {
        if let Some(&(adds, dels)) = by_path.get(&file.path) {
            file.additions = adds;
            file.deletions = dels;
        }
    }
    Ok(files)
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
/// the Git index/HEAD so the Project File editor can show gutter markers and revert single hunks.
#[allow(clippy::too_many_lines)]
pub fn load_file_gutter_diff(repo_root: &Path, rel_path: &str) -> CoreResult<FileGutterDiff> {
    let git = GitCommand::in_repo(repo_root).read_only();
    let has_head = git
        .clone()
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?
        .success();
    let mut diff = git
        .clone()
        .args(["diff", "-U0", "--no-ext-diff", "--no-textconv"]);
    if has_head {
        diff = diff.arg("HEAD");
    } else {
        diff = diff.arg("--cached");
    }
    let raw = diff
        .args(["--", rel_path])
        .run_stdout_capped(4 * 1024 * 1024)?;
    if raw.stdout_truncated {
        return Ok(FileGutterDiff::default());
    }
    let mut raw_patch = parse_raw_file_patch(&raw.stdout);
    if raw_patch.is_none()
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
            .starts_with(rel_path.as_bytes())
        && let Ok(text) = read_project_file(repo_root, rel_path, 2 * 1024 * 1024)
        && !text.is_empty()
    {
        let count = text.lines().count();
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

/// Inverts a Git hunk in the editor buffer only after verifying the exact postimage.
pub fn rollback_hunk_in_text(text: &str, hunk: &EditorGutterHunk) -> CoreResult<String> {
    use crate::staging::RawPatchLineKind::{Added, Context, NoNewline, Removed};
    let patch = &hunk.patch;
    let mut paths = text.split_inclusive('\n');
    let line_index = if patch.new_count == 0 {
        patch.new_start
    } else {
        patch.new_start.saturating_sub(1)
    };
    let start = paths.by_ref().take(line_index).map(str::len).sum::<usize>();
    let actual: String = paths.take(patch.new_count).collect();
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
    let mut output = text.to_string();
    output.replace_range(start..start + actual.len(), &normalized(&before)?);
    Ok(output)
}

/// Reverts a single unstaged hunk inside `rel_path` directly from the Project File editor gutter.
pub fn revert_editor_hunk(repo_root: &Path, rel_path: &str, hunk_index: usize) -> CoreResult<()> {
    discard_hunk(repo_root, rel_path, hunk_index, None)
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

const fn parse_status_char(ch: char) -> FileStatusKind {
    match ch {
        'A' => FileStatusKind::Added,
        'D' => FileStatusKind::Deleted,
        'R' => FileStatusKind::Renamed,
        'C' => FileStatusKind::Copied,
        'T' => FileStatusKind::TypeChanged,
        'U' => FileStatusKind::Conflicted,
        _ => FileStatusKind::Modified,
    }
}
