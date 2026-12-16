//! High-performance Split & Unified Diff Engine with inline word-level diff, cubic-bezier
//! bridge bands, overview ruler markers, full-context / ignore-whitespace toggles, binary &
//! large-file guards, and image diff loading.

use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

use crate::error::CoreResult;
use crate::git_cli::GitCommand;
use crate::staging::fingerprint_bytes;
use crate::status::FileStatusKind;
use crate::worktree::{ResolvedGitDirs, resolve_git_dirs};

/// Default maximum bytes to load for a single file diff before engaging the large-file guard.
pub const DEFAULT_MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;
/// Default maximum diff rows parsed before engaging safe truncation.
pub const DEFAULT_MAX_DIFF_LINES: usize = 10_000;
/// Maximum file size eligible for full-context (`--unified=999999`) expansion.
pub const MAX_FULL_CONTEXT_BYTES: usize = 512 * 1024;
/// Maximum paired changed lines in a single contiguous block eligible for inline LCS word diff.
pub const MAX_WORD_DIFF_BLOCK_PAIRS: usize = 500;

/// Presentation mode for the diff viewer.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffViewMode {
    #[default]
    Split,
    Unified,
}

/// Options controlling diff generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffOptions {
    pub mode: DiffViewMode,
    pub full_context: bool,
    pub ignore_whitespace: bool,
    pub max_file_bytes: usize,
    pub max_lines: usize,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            mode: DiffViewMode::Split,
            full_context: false,
            ignore_whitespace: false,
            max_file_bytes: DEFAULT_MAX_DIFF_BYTES,
            max_lines: DEFAULT_MAX_DIFF_LINES,
        }
    }
}

/// Semantic change tone (3-tone palette: Modified blue, Added green, Deleted rose/red).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffTone {
    Context,
    Modified,
    Added,
    Deleted,
}

/// Inline word/token emphasis span within a single diff line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineSpan {
    pub start_byte: usize,
    pub end_byte: usize,
    pub emphasized: bool,
}

/// Single line inside a unified diff presentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedDiffRow {
    pub hunk_index: usize,
    pub block_index: Option<usize>,
    pub tone: DiffTone,
    pub is_hunk_header: bool,
    pub old_line_no: Option<usize>,
    pub new_line_no: Option<usize>,
    pub text: Arc<str>,
    pub inline_spans: Vec<InlineSpan>,
}

/// Single paired row inside a side-by-side Split diff presentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitDiffRow {
    pub hunk_index: usize,
    pub block_index: Option<usize>,
    pub is_hunk_header: bool,
    pub hunk_header_text: Option<Arc<str>>,
    pub left_line_no: Option<usize>,
    pub left_text: Arc<str>,
    pub left_tone: DiffTone,
    pub left_spans: Vec<InlineSpan>,
    pub right_line_no: Option<usize>,
    pub right_text: Arc<str>,
    pub right_tone: DiffTone,
    pub right_spans: Vec<InlineSpan>,
}

/// Vector cubic-bezier bridge band connecting changed left/right spans in Split diff view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BridgeBand {
    pub start_row: usize,
    pub end_row_exclusive: usize,
    pub tone: DiffTone,
    pub hunk_index: usize,
    pub block_index: usize,
}

/// Interactive overview diff ruler marker positioned along `[0.0, 1.0]` on the right gutter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverviewMarker {
    pub ratio_start: f32,
    pub ratio_end: f32,
    pub target_row: usize,
    pub tone: DiffTone,
}

/// Parsed hunk summary for navigation and per-hunk actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunkMeta {
    pub hunk_index: usize,
    pub header: String,
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub split_start_row: usize,
    pub unified_start_row: usize,
    pub block_count: usize,
}

/// Visual image diff payload for side-by-side / overlay preview (`PNG`, `JPG`, `WebP`, `GIF`, `SVG`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageDiffData {
    pub extension: String,
    pub old_bytes: Option<Vec<u8>>,
    pub new_bytes: Option<Vec<u8>>,
}

/// Complete computed diff model ready for immediate Frame-1 rendering and async syntax highlighting.
#[derive(Debug, Clone)]
pub struct ComputedDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub is_binary: bool,
    pub is_truncated: bool,
    pub truncated_reason: Option<String>,
    pub image_diff: Option<ImageDiffData>,
    pub hunks: Vec<DiffHunkMeta>,
    pub unified_rows: Vec<UnifiedDiffRow>,
    pub split_rows: Vec<SplitDiffRow>,
    pub bridge_bands: Vec<BridgeBand>,
    pub overview_markers: Vec<OverviewMarker>,
    pub additions: usize,
    pub deletions: usize,
    pub raw_diff_fingerprint: u64,
}

impl ComputedDiff {
    /// Returns overview markers scaled accurately for either `Split` or `Unified` row counts.
    pub fn overview_markers_for_mode(&self, mode: DiffViewMode) -> Vec<OverviewMarker> {
        match mode {
            DiffViewMode::Split => self.overview_markers.clone(),
            DiffViewMode::Unified => {
                let total = self.unified_rows.len().max(1) as f32;
                let mut markers = Vec::new();
                let mut i = 0usize;
                while i < self.unified_rows.len() {
                    let row = &self.unified_rows[i];
                    if row.is_hunk_header || row.tone == DiffTone::Context {
                        i += 1;
                        continue;
                    }
                    let start = i;
                    let tone = row.tone;
                    while i < self.unified_rows.len()
                        && !self.unified_rows[i].is_hunk_header
                        && self.unified_rows[i].tone != DiffTone::Context
                    {
                        i += 1;
                    }
                    markers.push(OverviewMarker {
                        ratio_start: start as f32 / total,
                        ratio_end: (i as f32 / total).max((start as f32 + 1.0) / total),
                        target_row: start,
                        tone,
                    });
                }
                markers
            }
        }
    }

    /// Returns the number of omitted unchanged lines between hunk `hunk_idx - 1` and `hunk_idx`.
    pub fn omitted_lines_before_hunk(&self, hunk_idx: usize) -> Option<usize> {
        let cur = self.hunks.get(hunk_idx)?;
        if hunk_idx == 0 {
            return (cur.new_start > 1).then_some(cur.new_start - 1);
        }
        let prev = self.hunks.get(hunk_idx - 1)?;
        let prev_end = prev.new_start + prev.new_count;
        cur.new_start.checked_sub(prev_end).filter(|&n| n > 0)
    }

    /// Returns the row index of the next or previous hunk for `↑`/`↓` hunk navigation.
    pub fn jump_hunk_row(
        &self,
        current_row: usize,
        mode: DiffViewMode,
        forward: bool,
    ) -> Option<usize> {
        let rows: Vec<usize> = self
            .hunks
            .iter()
            .map(|h| match mode {
                DiffViewMode::Split => h.split_start_row,
                DiffViewMode::Unified => h.unified_start_row,
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        if forward {
            rows.into_iter().find(|&r| r > current_row)
        } else {
            rows.into_iter().rev().find(|&r| r < current_row)
        }
    }

    /// Formats a range of rows as plain text for clipboard copy (`Ctrl+C`).
    pub fn extract_selected_text(
        &self,
        start_row: usize,
        end_row_inclusive: usize,
        mode: DiffViewMode,
        right_side: bool,
    ) -> String {
        let mut lines: Vec<&str> = Vec::new();
        match mode {
            DiffViewMode::Unified => {
                let end = end_row_inclusive.min(self.unified_rows.len().saturating_sub(1));
                for row in self.unified_rows.get(start_row..=end).unwrap_or(&[]) {
                    if !row.is_hunk_header {
                        lines.push(&row.text);
                    }
                }
            }
            DiffViewMode::Split => {
                let end = end_row_inclusive.min(self.split_rows.len().saturating_sub(1));
                for row in self.split_rows.get(start_row..=end).unwrap_or(&[]) {
                    if !row.is_hunk_header {
                        let (line_no, text) = if right_side {
                            (row.right_line_no, row.right_text.as_ref())
                        } else {
                            (row.left_line_no, row.left_text.as_ref())
                        };
                        if line_no.is_some() {
                            lines.push(text);
                        }
                    }
                }
            }
        }
        lines.join("\n")
    }
}

/// Returns `true` if `path` has a previewable raster or vector image extension.
pub fn is_image_path(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "svg")
    )
}

enum ImageSource<'a> {
    None,
    GitSpec(String),
    WorktreeFile(&'a Path),
}

enum BoundedBlob {
    Missing,
    TooLarge,
    Loaded(Vec<u8>),
}

fn read_fs_file_capped(full_path: &Path, max_bytes: usize) -> BoundedBlob {
    if let Ok(meta) = std::fs::metadata(full_path)
        && meta.len() > max_bytes as u64
    {
        return BoundedBlob::TooLarge;
    }
    let Ok(file) = std::fs::File::open(full_path) else {
        return BoundedBlob::Missing;
    };
    let cap = (max_bytes as u64).saturating_add(1);
    let mut buf = Vec::new();
    if file.take(cap).read_to_end(&mut buf).is_err() {
        return BoundedBlob::Missing;
    }
    if buf.len() > max_bytes {
        BoundedBlob::TooLarge
    } else {
        BoundedBlob::Loaded(buf)
    }
}

fn read_git_blob_capped(
    dirs: &ResolvedGitDirs,
    spec: &str,
    max_bytes: usize,
) -> CoreResult<BoundedBlob> {
    let out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["show", spec])
        .output_capped(max_bytes)?;
    if out.stdout_truncated {
        return Ok(BoundedBlob::TooLarge);
    }
    if out.success() {
        Ok(BoundedBlob::Loaded(out.stdout))
    } else {
        Ok(BoundedBlob::Missing)
    }
}

fn read_image_source_capped(
    dirs: &ResolvedGitDirs,
    source: ImageSource<'_>,
    max_bytes: usize,
) -> CoreResult<BoundedBlob> {
    match source {
        ImageSource::None => Ok(BoundedBlob::Missing),
        ImageSource::GitSpec(spec) => read_git_blob_capped(dirs, &spec, max_bytes),
        ImageSource::WorktreeFile(path) => Ok(read_fs_file_capped(path, max_bytes)),
    }
}

fn load_image_diff(
    dirs: &ResolvedGitDirs,
    path: &str,
    old_source: ImageSource<'_>,
    new_source: ImageSource<'_>,
    max_bytes: usize,
) -> CoreResult<ComputedDiff> {
    let old_bytes = match read_image_source_capped(dirs, old_source, max_bytes)? {
        BoundedBlob::TooLarge => {
            return Ok(truncated_diff(
                path,
                format!(
                    "Image exceeds preview size limit ({:.2} MiB)",
                    max_bytes as f64 / (1024.0 * 1024.0)
                ),
            ));
        }
        BoundedBlob::Loaded(bytes) => Some(bytes),
        BoundedBlob::Missing => None,
    };
    let new_bytes = match read_image_source_capped(dirs, new_source, max_bytes)? {
        BoundedBlob::TooLarge => {
            return Ok(truncated_diff(
                path,
                format!(
                    "Image exceeds preview size limit ({:.2} MiB)",
                    max_bytes as f64 / (1024.0 * 1024.0)
                ),
            ));
        }
        BoundedBlob::Loaded(bytes) => Some(bytes),
        BoundedBlob::Missing => None,
    };
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    Ok(ComputedDiff {
        path: path.to_string(),
        old_path: None,
        is_binary: true,
        is_truncated: false,
        truncated_reason: None,
        image_diff: Some(ImageDiffData {
            extension: ext,
            old_bytes,
            new_bytes,
        }),
        hunks: Vec::new(),
        unified_rows: Vec::new(),
        split_rows: Vec::new(),
        bridge_bands: Vec::new(),
        overview_markers: Vec::new(),
        additions: 0,
        deletions: 0,
        raw_diff_fingerprint: 0,
    })
}

/// Loads a working-tree or staged diff for `path`, handling untracked files, binary files,
/// oversized files, and previewable images cleanly.
#[allow(clippy::too_many_lines)]
pub fn load_working_diff(
    repo_root: &Path,
    path: &str,
    status: FileStatusKind,
    staged: bool,
    opts: DiffOptions,
) -> CoreResult<ComputedDiff> {
    let dirs = resolve_git_dirs(repo_root)?;
    let full_path = dirs.worktree_root.join(path);

    // Image diff preview path (PNG/JPG/WebP/GIF/SVG) with bounded reads to avoid OOM.
    if is_image_path(path) {
        let old_source = if status == FileStatusKind::Untracked {
            ImageSource::None
        } else if staged {
            ImageSource::GitSpec(format!("HEAD:{path}"))
        } else {
            ImageSource::GitSpec(format!(":0:{path}"))
        };
        let new_source = if staged {
            ImageSource::GitSpec(format!(":0:{path}"))
        } else {
            ImageSource::WorktreeFile(&full_path)
        };
        return load_image_diff(&dirs, path, old_source, new_source, opts.max_file_bytes);
    }

    // Untracked files or untracked nested repository directories.
    // Apply the whole-file size guard only here (untracked files have no smaller delta);
    // tracked/staged diffs are bounded by `run_stdout_capped(opts.max_file_bytes)` on the
    // diff output itself so small edits inside >2 MiB tracked files still render normally.
    if status == FileStatusKind::Untracked && !staged {
        if full_path.is_dir() {
            let note = if full_path.join(".git").exists() {
                format!(
                    "diff --git a/{path} b/{path}\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,1 @@\n+Untracked nested Git repository directory: {path}\n"
                )
            } else {
                format!(
                    "diff --git a/{path} b/{path}\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,1 @@\n+Untracked directory: {path}\n"
                )
            };
            return Ok(parse_unified_diff(path, note.as_bytes(), opts));
        }
        let bytes = match read_fs_file_capped(&full_path, opts.max_file_bytes) {
            BoundedBlob::TooLarge => {
                let len = std::fs::metadata(&full_path).map_or(0, |m| m.len());
                return Ok(truncated_diff(
                    path,
                    format!(
                        "File exceeds diff size limit ({:.2} MiB > {:.2} MiB)",
                        len as f64 / (1024.0 * 1024.0),
                        opts.max_file_bytes as f64 / (1024.0 * 1024.0)
                    ),
                ));
            }
            BoundedBlob::Loaded(bytes) => bytes,
            BoundedBlob::Missing => Vec::new(),
        };
        if is_likely_binary(&bytes) {
            return Ok(binary_diff(path));
        }
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let mut synthetic = format!(
            "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
            lines.len()
        );
        for line in lines {
            synthetic.push('+');
            synthetic.push_str(line);
            synthetic.push('\n');
        }
        return Ok(parse_unified_diff(path, synthetic.as_bytes(), opts));
    }

    // Respect safe size cap for `--unified=999999` full-context expansion.
    let allow_full_context = opts.full_context
        && std::fs::metadata(&full_path)
            .map_or(true, |m| (m.len() as usize) <= MAX_FULL_CONTEXT_BYTES);

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only();
    if status == FileStatusKind::Conflicted {
        let context_arg = if allow_full_context {
            "--unified=999999"
        } else {
            "-U3"
        };
        cmd = cmd.args([
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--find-renames",
            context_arg,
            "--cc",
        ]);
    } else {
        // Use the exact same deterministic Git flags as `staging::load_raw_file_patch` so
        // `ComputedDiff.raw_diff_fingerprint`, hunk indices, and block indices match 1:1
        // regardless of user `~/.gitconfig` (`diff.algorithm`, `diff.suppressBlankEmpty`, etc.).
        cmd = cmd
            .args(crate::staging::DETERMINISTIC_WORKING_DIFF_ARGS)
            .arg(if allow_full_context {
                "--unified=999999"
            } else {
                "-U3"
            });
        if staged {
            cmd = cmd.arg("--cached");
        }
    }
    if opts.ignore_whitespace {
        cmd = cmd.arg("-w");
    }
    let out = cmd
        .args(["--", path])
        .run_stdout_capped(opts.max_file_bytes)?;
    if out.stdout_truncated {
        return Ok(truncated_diff(
            path,
            format!(
                "Diff output exceeded {:.2} MiB safety cap",
                opts.max_file_bytes as f64 / (1024.0 * 1024.0)
            ),
        ));
    }

    Ok(parse_unified_diff(path, &out.stdout, opts))
}

/// Loads the diff for a single file inside a historical commit (`git show <sha> -- <path>`).
pub fn load_commit_file_diff(
    repo_root: &Path,
    commit_sha: &str,
    path: &str,
    opts: DiffOptions,
) -> CoreResult<ComputedDiff> {
    let dirs = resolve_git_dirs(repo_root)?;

    if is_image_path(path) {
        return load_image_diff(
            &dirs,
            path,
            ImageSource::GitSpec(format!("{commit_sha}^:{path}")),
            ImageSource::GitSpec(format!("{commit_sha}:{path}")),
            opts.max_file_bytes,
        );
    }

    let context_arg = if opts.full_context {
        "--unified=999999"
    } else {
        "--unified=3"
    };
    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args([
            "show",
            "--format=",
            "--no-color",
            "--no-ext-diff",
            "--find-renames",
            context_arg,
        ]);
    if opts.ignore_whitespace {
        cmd = cmd.arg("-w");
    }
    let out = cmd
        .args([commit_sha, "--", path])
        .run_stdout_capped(opts.max_file_bytes)?;
    if out.stdout_truncated {
        return Ok(truncated_diff(
            path,
            format!(
                "Commit diff exceeded {:.2} MiB safety cap",
                opts.max_file_bytes as f64 / (1024.0 * 1024.0)
            ),
        ));
    }

    if out.stdout.is_empty() {
        // For merge commits, default `git show` (`--cc`) omits files that cleanly matched one
        // parent without conflict resolution. Fall back to `-m --first-parent` so inspecting such
        // files still renders a meaningful diff against parent 1.
        let mut fallback_cmd = GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .read_only()
            .args([
                "show",
                "--format=",
                "--no-color",
                "--no-ext-diff",
                "--find-renames",
                "--first-parent",
                "-m",
                context_arg,
            ]);
        if opts.ignore_whitespace {
            fallback_cmd = fallback_cmd.arg("-w");
        }
        let fallback_out = fallback_cmd
            .args([commit_sha, "--", path])
            .run_stdout_capped(opts.max_file_bytes)?;
        if fallback_out.stdout_truncated {
            return Ok(truncated_diff(
                path,
                format!(
                    "Commit diff exceeded {:.2} MiB safety cap",
                    opts.max_file_bytes as f64 / (1024.0 * 1024.0)
                ),
            ));
        }
        return Ok(parse_unified_diff(path, &fallback_out.stdout, opts));
    }

    Ok(parse_unified_diff(path, &out.stdout, opts))
}

/// Loads the diff for a single file between a specific parent SHA and a commit SHA
/// (used for inspecting merge commits against each parent).
pub fn load_commit_file_diff_against_parent(
    repo_root: &Path,
    parent_sha: &str,
    commit_sha: &str,
    path: &str,
    opts: DiffOptions,
) -> CoreResult<ComputedDiff> {
    let dirs = resolve_git_dirs(repo_root)?;
    if is_image_path(path) {
        return load_image_diff(
            &dirs,
            path,
            ImageSource::GitSpec(format!("{parent_sha}:{path}")),
            ImageSource::GitSpec(format!("{commit_sha}:{path}")),
            opts.max_file_bytes,
        );
    }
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
        .args([parent_sha, commit_sha, "--", path])
        .run_stdout_capped(opts.max_file_bytes)?;
    if out.stdout_truncated {
        return Ok(truncated_diff(
            path,
            format!(
                "Commit diff exceeded {:.2} MiB safety cap",
                opts.max_file_bytes as f64 / (1024.0 * 1024.0)
            ),
        ));
    }
    Ok(parse_unified_diff(path, &out.stdout, opts))
}

/// Parses raw unified diff bytes into paired Split rows, Unified rows, inline word-level spans,
/// cubic-bezier bridge bands, and overview ruler markers.
#[allow(clippy::too_many_lines)]
pub fn parse_unified_diff(path: &str, raw: &[u8], opts: DiffOptions) -> ComputedDiff {
    let raw_diff_fingerprint = fingerprint_bytes(raw);
    if raw.is_empty() {
        return empty_diff(path, raw_diff_fingerprint);
    }

    let text = String::from_utf8_lossy(raw);

    let mut old_path: Option<String> = None;
    let mut hunks = Vec::new();
    let mut unified_rows = Vec::new();
    let mut split_rows = Vec::new();
    let mut bridge_bands = Vec::new();
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut is_truncated = false;
    let mut truncated_reason = None;

    let lines: Vec<&str> = text.lines().collect();
    let empty_text: Arc<str> = Arc::from("");
    let mut word_diff_scratch = WordDiffScratch::default();
    let mut removed_block: Vec<(usize, Arc<str>)> = Vec::new();
    let mut added_block: Vec<(usize, Arc<str>)> = Vec::new();
    let mut inline_pairs: Vec<(Vec<InlineSpan>, Vec<InlineSpan>)> = Vec::new();
    let mut idx = 0usize;

    while idx < lines.len() && parse_hunk_header(lines[idx]).is_none() {
        let header_line = lines[idx];
        if (header_line.starts_with("Binary files ") && header_line.ends_with(" differ"))
            || header_line == "GIT binary patch"
        {
            return binary_diff(path);
        }
        if let Some(p) = header_line.strip_prefix("rename from ") {
            old_path = Some(p.trim().to_string());
        }
        idx += 1;
    }

    while idx < lines.len() {
        let header = lines[idx];
        let Some(parsed_header) = parse_hunk_header(header) else {
            idx += 1;
            continue;
        };
        if split_rows.len() >= opts.max_lines {
            is_truncated = true;
            truncated_reason = Some(format!(
                "Diff truncated at {} rows for interactive responsiveness",
                opts.max_lines
            ));
            break;
        }
        let parent_count = parsed_header.parent_count;
        let old_start = parsed_header.old_start;
        let old_count = parsed_header.old_count;
        let new_start = parsed_header.new_start;
        let new_count = parsed_header.new_count;

        let hunk_index = hunks.len();
        let split_start_row = split_rows.len();
        let unified_start_row = unified_rows.len();
        let header_arc: Arc<str> = Arc::from(header);

        unified_rows.push(UnifiedDiffRow {
            hunk_index,
            block_index: None,
            tone: DiffTone::Context,
            is_hunk_header: true,
            old_line_no: None,
            new_line_no: None,
            text: Arc::clone(&header_arc),
            inline_spans: Vec::new(),
        });
        split_rows.push(SplitDiffRow {
            hunk_index,
            block_index: None,
            is_hunk_header: true,
            hunk_header_text: Some(header_arc),
            left_line_no: None,
            left_text: Arc::clone(&empty_text),
            left_tone: DiffTone::Context,
            left_spans: Vec::new(),
            right_line_no: None,
            right_text: Arc::clone(&empty_text),
            right_tone: DiffTone::Context,
            right_spans: Vec::new(),
        });

        idx += 1;
        let mut parent_lns = parsed_header.parent_starts;
        let mut new_ln = new_start;
        let mut block_count = 0usize;

        while idx < lines.len()
            && parse_hunk_header(lines[idx]).is_none()
            && !is_file_diff_header(lines[idx])
        {
            if split_rows.len() >= opts.max_lines {
                is_truncated = true;
                truncated_reason = Some(format!(
                    "Diff truncated at {} rows for interactive responsiveness",
                    opts.max_lines
                ));
                break;
            }

            let line = lines[idx];
            if line.starts_with("\\ No newline") {
                idx += 1;
                continue;
            }

            match classify_hunk_line(line, parent_count) {
                Some(HunkLineKind::Context(ctx)) => {
                    let old_ln = parent_lns[0];
                    let ctx_arc: Arc<str> = Arc::from(ctx);
                    unified_rows.push(UnifiedDiffRow {
                        hunk_index,
                        block_index: None,
                        tone: DiffTone::Context,
                        is_hunk_header: false,
                        old_line_no: Some(old_ln),
                        new_line_no: Some(new_ln),
                        text: Arc::clone(&ctx_arc),
                        inline_spans: Vec::new(),
                    });
                    split_rows.push(SplitDiffRow {
                        hunk_index,
                        block_index: None,
                        is_hunk_header: false,
                        hunk_header_text: None,
                        left_line_no: Some(old_ln),
                        left_text: Arc::clone(&ctx_arc),
                        left_tone: DiffTone::Context,
                        left_spans: Vec::new(),
                        right_line_no: Some(new_ln),
                        right_text: ctx_arc,
                        right_tone: DiffTone::Context,
                        right_spans: Vec::new(),
                    });
                    for ln in &mut parent_lns {
                        *ln += 1;
                    }
                    new_ln += 1;
                    idx += 1;
                    continue;
                }
                Some(HunkLineKind::Removed { .. } | HunkLineKind::Added { .. }) => {}
                None => {
                    idx += 1;
                    continue;
                }
            }

            // Collect contiguous change block of `-` and `+` lines (including combined-diff
            // multi-column prefixes) so we can pair them for Split alignment, inline word diff,
            // and cubic-bezier bridge bands. Enforce `opts.max_lines` inside the block too so a
            // single huge block cannot blow past the row budget.
            let block_index = block_count;
            block_count += 1;
            let remaining_rows = opts.max_lines.saturating_sub(split_rows.len());
            removed_block.clear();
            added_block.clear();

            while idx < lines.len()
                && parse_hunk_header(lines[idx]).is_none()
                && !is_file_diff_header(lines[idx])
            {
                let cur = lines[idx];
                if cur.starts_with("\\ No newline") {
                    idx += 1;
                    continue;
                }
                match classify_hunk_line(cur, parent_count) {
                    Some(HunkLineKind::Removed { text, prefix }) => {
                        if removed_block.len() >= remaining_rows {
                            is_truncated = true;
                            truncated_reason = Some(format!(
                                "Diff truncated at {} rows for interactive responsiveness",
                                opts.max_lines
                            ));
                            break;
                        }
                        let old_ln = if prefix[0] == b'-' {
                            parent_lns[0]
                        } else {
                            prefix
                                .iter()
                                .position(|&b| b == b'-')
                                .map_or(parent_lns[0], |p| parent_lns[p])
                        };
                        for (p, &b) in prefix.iter().enumerate() {
                            if b == b'-' {
                                parent_lns[p] += 1;
                            }
                        }
                        removed_block.push((old_ln, Arc::from(text)));
                        deletions += 1;
                        idx += 1;
                    }
                    Some(HunkLineKind::Added { text, prefix }) => {
                        if added_block.len() >= remaining_rows {
                            is_truncated = true;
                            truncated_reason = Some(format!(
                                "Diff truncated at {} rows for interactive responsiveness",
                                opts.max_lines
                            ));
                            break;
                        }
                        for (p, &b) in prefix.iter().enumerate() {
                            if b == b' ' {
                                parent_lns[p] += 1;
                            }
                        }
                        added_block.push((new_ln, Arc::from(text)));
                        new_ln += 1;
                        additions += 1;
                        idx += 1;
                    }
                    Some(HunkLineKind::Context(_)) | None => break,
                }
            }

            let pair_count = removed_block.len().min(added_block.len());
            inline_pairs.clear();
            if pair_count <= MAX_WORD_DIFF_BLOCK_PAIRS {
                inline_pairs.reserve(pair_count);
                for i in 0..pair_count {
                    inline_pairs.push(compute_inline_word_diff_with_scratch(
                        &removed_block[i].1,
                        &added_block[i].1,
                        &mut word_diff_scratch,
                    ));
                }
            }

            // Emit unified rows for the block (sharing `Arc<str>` text without copying)
            for (i, (ln, txt)) in removed_block.iter().enumerate() {
                let spans = inline_pairs
                    .get(i)
                    .map_or_else(Vec::new, |(l, _)| l.clone());
                unified_rows.push(UnifiedDiffRow {
                    hunk_index,
                    block_index: Some(block_index),
                    tone: DiffTone::Deleted,
                    is_hunk_header: false,
                    old_line_no: Some(*ln),
                    new_line_no: None,
                    text: Arc::clone(txt),
                    inline_spans: spans,
                });
            }
            for (i, (ln, txt)) in added_block.iter().enumerate() {
                let spans = inline_pairs
                    .get(i)
                    .map_or_else(Vec::new, |(_, r)| r.clone());
                unified_rows.push(UnifiedDiffRow {
                    hunk_index,
                    block_index: Some(block_index),
                    tone: DiffTone::Added,
                    is_hunk_header: false,
                    old_line_no: None,
                    new_line_no: Some(*ln),
                    text: Arc::clone(txt),
                    inline_spans: spans,
                });
            }

            // Emit paired split rows + bridge band descriptor
            let band_start = split_rows.len();
            let block_tone = match (!removed_block.is_empty(), !added_block.is_empty()) {
                (true, true) => DiffTone::Modified,
                (false, true) => DiffTone::Added,
                (true, false) => DiffTone::Deleted,
                (false, false) => DiffTone::Context,
            };

            let max_rows = removed_block.len().max(added_block.len());
            for i in 0..max_rows {
                let (left_spans, right_spans) = if let Some(pair) = inline_pairs.get_mut(i) {
                    (std::mem::take(&mut pair.0), std::mem::take(&mut pair.1))
                } else {
                    (Vec::new(), Vec::new())
                };
                let (left_line_no, left_text, left_tone, left_spans) =
                    if let Some((ln, txt)) = removed_block.get(i) {
                        let tone = if i < pair_count {
                            DiffTone::Modified
                        } else {
                            DiffTone::Deleted
                        };
                        (Some(*ln), Arc::clone(txt), tone, left_spans)
                    } else {
                        (None, Arc::clone(&empty_text), DiffTone::Context, Vec::new())
                    };

                let (right_line_no, right_text, right_tone, right_spans) =
                    if let Some((ln, txt)) = added_block.get(i) {
                        let tone = if i < pair_count {
                            DiffTone::Modified
                        } else {
                            DiffTone::Added
                        };
                        (Some(*ln), Arc::clone(txt), tone, right_spans)
                    } else {
                        (None, Arc::clone(&empty_text), DiffTone::Context, Vec::new())
                    };

                split_rows.push(SplitDiffRow {
                    hunk_index,
                    block_index: Some(block_index),
                    is_hunk_header: false,
                    hunk_header_text: None,
                    left_line_no,
                    left_text,
                    left_tone,
                    left_spans,
                    right_line_no,
                    right_text,
                    right_tone,
                    right_spans,
                });
            }

            if max_rows > 0 {
                bridge_bands.push(BridgeBand {
                    start_row: band_start,
                    end_row_exclusive: band_start + max_rows,
                    tone: block_tone,
                    hunk_index,
                    block_index,
                });
            }

            if is_truncated {
                break;
            }
        }

        hunks.push(DiffHunkMeta {
            hunk_index,
            header: header.to_string(),
            old_start,
            old_count,
            new_start,
            new_count,
            split_start_row,
            unified_start_row,
            block_count,
        });

        if is_truncated {
            break;
        }
    }

    let total_rows = split_rows.len().max(1) as f32;
    let overview_markers = bridge_bands
        .iter()
        .map(|band| OverviewMarker {
            ratio_start: band.start_row as f32 / total_rows,
            ratio_end: (band.end_row_exclusive as f32 / total_rows)
                .max((band.start_row as f32 + 0.8) / total_rows),
            target_row: band.start_row,
            tone: band.tone,
        })
        .collect();

    ComputedDiff {
        path: path.to_string(),
        old_path,
        is_binary: false,
        is_truncated,
        truncated_reason,
        image_diff: None,
        hunks,
        unified_rows,
        split_rows,
        bridge_bands,
        overview_markers,
        additions,
        deletions,
        raw_diff_fingerprint,
    }
}

#[derive(Default)]
struct WordDiffScratch {
    dp: Vec<u16>,
    old_matched: Vec<bool>,
    new_matched: Vec<bool>,
}

/// Computes fast word/token-level inline diff spans for a paired `(old_line, new_line)` change.
///
/// Bounded by a token budget (`<= 256` tokens per side) so huge minified lines degrade cleanly
/// to a single prefix/suffix character diff in O(n) time without stalling Frame 1.
pub fn compute_inline_word_diff(
    old_line: &str,
    new_line: &str,
) -> (Vec<InlineSpan>, Vec<InlineSpan>) {
    let mut scratch = WordDiffScratch::default();
    compute_inline_word_diff_with_scratch(old_line, new_line, &mut scratch)
}

fn compute_inline_word_diff_with_scratch(
    old_line: &str,
    new_line: &str,
    scratch: &mut WordDiffScratch,
) -> (Vec<InlineSpan>, Vec<InlineSpan>) {
    if old_line == new_line {
        return (Vec::new(), Vec::new());
    }

    let old_tokens = tokenize_line(old_line);
    let new_tokens = tokenize_line(new_line);

    // Fast O(n) prefix/suffix fallback for very long lines (e.g., minified bundles)
    if old_tokens.len() > 256 || new_tokens.len() > 256 {
        return prefix_suffix_byte_diff(old_line, new_line);
    }

    let m = old_tokens.len();
    let n = new_tokens.len();
    let stride = n + 1;
    let needed = (m + 1) * stride;
    if scratch.dp.len() < needed {
        scratch.dp.resize(needed, 0);
    }
    let dp = &mut scratch.dp[..needed];
    // Only the bottom boundary row and right boundary column are read before being written;
    // the reverse loop below overwrites every interior cell (i < m, j < n).
    dp[m * stride..needed].fill(0);
    for r in 0..m {
        dp[r * stride + n] = 0;
    }

    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i * stride + j] = if old_tokens[i].2 == new_tokens[j].2 {
                dp[(i + 1) * stride + (j + 1)] + 1
            } else {
                dp[(i + 1) * stride + j].max(dp[i * stride + (j + 1)])
            };
        }
    }

    scratch.old_matched.clear();
    scratch.old_matched.resize(m, false);
    scratch.new_matched.clear();
    scratch.new_matched.resize(n, false);
    let mut i = 0;
    let mut j = 0;
    while i < m && j < n {
        if old_tokens[i].2 == new_tokens[j].2 {
            scratch.old_matched[i] = true;
            scratch.new_matched[j] = true;
            i += 1;
            j += 1;
        } else if dp[(i + 1) * stride + j] >= dp[i * stride + (j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }

    (
        coalesce_spans(&old_tokens, &scratch.old_matched),
        coalesce_spans(&new_tokens, &scratch.new_matched),
    )
}

fn tokenize_line(s: &str) -> Vec<(usize, usize, &str)> {
    let mut tokens = Vec::new();
    let mut chars = s.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        let mut end = start + ch.len_utf8();
        if ch.is_alphanumeric() || ch == '_' {
            while let Some(&(idx, next)) = chars.peek() {
                if next.is_alphanumeric() || next == '_' {
                    end = idx + next.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
        } else if ch.is_whitespace() {
            while let Some(&(idx, next)) = chars.peek() {
                if next.is_whitespace() {
                    end = idx + next.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
        }
        tokens.push((start, end, &s[start..end]));
    }
    tokens
}

fn coalesce_spans(tokens: &[(usize, usize, &str)], matched: &[bool]) -> Vec<InlineSpan> {
    let mut spans: Vec<InlineSpan> = Vec::new();
    for (idx, &(start, end, _)) in tokens.iter().enumerate() {
        let emphasized = !matched[idx];
        if let Some(last) = spans.last_mut()
            && last.emphasized == emphasized
            && last.end_byte == start
        {
            last.end_byte = end;
        } else {
            spans.push(InlineSpan {
                start_byte: start,
                end_byte: end,
                emphasized,
            });
        }
    }
    spans
}

fn prefix_suffix_byte_diff(old_line: &str, new_line: &str) -> (Vec<InlineSpan>, Vec<InlineSpan>) {
    let old_chars: Vec<(usize, char)> = old_line.char_indices().collect();
    let new_chars: Vec<(usize, char)> = new_line.char_indices().collect();

    let mut prefix = 0;
    while prefix < old_chars.len()
        && prefix < new_chars.len()
        && old_chars[prefix].1 == new_chars[prefix].1
    {
        prefix += 1;
    }

    let mut suffix = 0;
    while suffix < (old_chars.len() - prefix)
        && suffix < (new_chars.len() - prefix)
        && old_chars[old_chars.len() - 1 - suffix].1 == new_chars[new_chars.len() - 1 - suffix].1
    {
        suffix += 1;
    }

    let build = |line: &str, chars: &[(usize, char)]| -> Vec<InlineSpan> {
        let start_b = chars.get(prefix).map_or(line.len(), |c| c.0);
        let end_idx = chars.len().saturating_sub(suffix);
        let end_b = chars.get(end_idx).map_or(line.len(), |c| c.0);
        let mut out = Vec::new();
        if start_b > 0 {
            out.push(InlineSpan {
                start_byte: 0,
                end_byte: start_b,
                emphasized: false,
            });
        }
        if end_b > start_b {
            out.push(InlineSpan {
                start_byte: start_b,
                end_byte: end_b,
                emphasized: true,
            });
        }
        if end_b < line.len() {
            out.push(InlineSpan {
                start_byte: end_b,
                end_byte: line.len(),
                emphasized: false,
            });
        }
        out
    };

    (build(old_line, &old_chars), build(new_line, &new_chars))
}

fn is_likely_binary(bytes: &[u8]) -> bool {
    let probe_len = bytes.len().min(8192);
    bytes[..probe_len].contains(&0)
}

fn empty_diff(path: &str, fp: u64) -> ComputedDiff {
    ComputedDiff {
        path: path.to_string(),
        old_path: None,
        is_binary: false,
        is_truncated: false,
        truncated_reason: None,
        image_diff: None,
        hunks: Vec::new(),
        unified_rows: Vec::new(),
        split_rows: Vec::new(),
        bridge_bands: Vec::new(),
        overview_markers: Vec::new(),
        additions: 0,
        deletions: 0,
        raw_diff_fingerprint: fp,
    }
}

fn binary_diff(path: &str) -> ComputedDiff {
    ComputedDiff {
        path: path.to_string(),
        old_path: None,
        is_binary: true,
        is_truncated: false,
        truncated_reason: None,
        image_diff: None,
        hunks: Vec::new(),
        unified_rows: Vec::new(),
        split_rows: Vec::new(),
        bridge_bands: Vec::new(),
        overview_markers: Vec::new(),
        additions: 0,
        deletions: 0,
        raw_diff_fingerprint: 0,
    }
}

fn truncated_diff(path: &str, reason: String) -> ComputedDiff {
    ComputedDiff {
        path: path.to_string(),
        old_path: None,
        is_binary: false,
        is_truncated: true,
        truncated_reason: Some(reason),
        image_diff: None,
        hunks: Vec::new(),
        unified_rows: Vec::new(),
        split_rows: Vec::new(),
        bridge_bands: Vec::new(),
        overview_markers: Vec::new(),
        additions: 0,
        deletions: 0,
        raw_diff_fingerprint: 0,
    }
}

struct ParsedHunkHeader {
    parent_count: usize,
    parent_starts: Vec<usize>,
    old_start: usize,
    old_count: usize,
    new_start: usize,
    new_count: usize,
}

enum HunkLineKind<'a> {
    Context(&'a str),
    Removed { text: &'a str, prefix: &'a [u8] },
    Added { text: &'a str, prefix: &'a [u8] },
}

fn is_file_diff_header(line: &str) -> bool {
    line.starts_with("diff --git ")
        || line.starts_with("diff --cc ")
        || line.starts_with("diff --combined ")
}

fn find_closing_at_marker(rest: &str, at_count: usize) -> Option<usize> {
    let bytes = rest.as_bytes();
    let needed = at_count + 1;
    if bytes.len() < needed {
        return None;
    }
    for pos in 0..=(bytes.len() - needed) {
        if bytes[pos] == b' '
            && bytes[pos + 1..pos + needed].iter().all(|&b| b == b'@')
            && bytes.get(pos + needed).is_none_or(|&b| b == b' ')
        {
            return Some(pos);
        }
    }
    None
}

fn parse_hunk_header(header: &str) -> Option<ParsedHunkHeader> {
    let at_count = header.bytes().take_while(|&b| b == b'@').count();
    if at_count < 2 {
        return None;
    }
    let rest = header[at_count..].strip_prefix(' ')?;
    let end = find_closing_at_marker(rest, at_count)?;
    let coords = &rest[..end];

    let parse_pair = |s: &str| -> Option<(usize, usize)> {
        if let Some((a, b)) = s.split_once(',') {
            Some((a.parse().ok()?, b.parse().ok()?))
        } else {
            Some((s.parse().ok()?, 1))
        }
    };

    let parent_count = at_count - 1;
    let mut parent_ranges = Vec::with_capacity(parent_count);
    let mut new_range: Option<(usize, usize)> = None;

    for token in coords.split_whitespace() {
        if let Some(old_s) = token.strip_prefix('-') {
            if new_range.is_some() {
                return None;
            }
            parent_ranges.push(parse_pair(old_s)?);
        } else {
            let new_s = token.strip_prefix('+')?;
            if new_range.is_some() {
                return None;
            }
            new_range = Some(parse_pair(new_s)?);
        }
    }

    if parent_ranges.len() != parent_count {
        return None;
    }
    let (new_start, new_count) = new_range?;
    let (old_start, old_count) = parent_ranges[0];
    let parent_starts = parent_ranges.into_iter().map(|(s, _)| s).collect();

    Some(ParsedHunkHeader {
        parent_count,
        parent_starts,
        old_start,
        old_count,
        new_start,
        new_count,
    })
}

fn classify_hunk_line(line: &str, parent_count: usize) -> Option<HunkLineKind<'_>> {
    if line.len() < parent_count {
        return line
            .bytes()
            .all(|b| b == b' ')
            .then_some(HunkLineKind::Context(""));
    }
    let prefix = &line.as_bytes()[..parent_count];
    if !prefix.iter().all(|&b| matches!(b, b' ' | b'+' | b'-')) {
        return None;
    }
    // Every byte in `prefix` is ASCII (`' '`, `'+'`, or `'-'`), so `parent_count` is always a
    // valid UTF-8 boundary.
    let text = &line[parent_count..];
    if prefix.iter().all(|&b| b == b' ') {
        Some(HunkLineKind::Context(text))
    } else if prefix.contains(&b'-') {
        Some(HunkLineKind::Removed { text, prefix })
    } else {
        Some(HunkLineKind::Added { text, prefix })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_split_unified_inline_word_diff_bridges_and_hunk_jumps() {
        let sample = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,4 +1,5 @@
 pub fn greet(name: &str) -> String {
-    format!(\"Hello, {name}!\")
+    format!(\"Welcome, {name}!\")
+    // added comment
 }
@@ -20,2 +21,2 @@
-let old_val = 10;
+let new_val = 42;
";
        let diff = parse_unified_diff("src/lib.rs", sample.as_bytes(), DiffOptions::default());
        assert_eq!(diff.hunks.len(), 2);
        assert_eq!(diff.additions, 3);
        assert_eq!(diff.deletions, 2);
        assert_eq!(diff.bridge_bands.len(), 2);
        assert_eq!(diff.overview_markers.len(), 2);

        // Verify inline word diff highlights only changed tokens (`Hello` vs `Welcome`)
        let mod_row = diff
            .split_rows
            .iter()
            .find(|r| r.left_text.contains("Hello"))
            .expect("modified row");
        assert!(mod_row.left_spans.iter().any(|s| s.emphasized));
        assert!(mod_row.right_spans.iter().any(|s| s.emphasized));

        // Verify hunk jump navigation forward & backward
        let next = diff.jump_hunk_row(0, DiffViewMode::Split, true);
        assert_eq!(next, Some(diff.hunks[1].split_start_row));
        let prev = diff.jump_hunk_row(diff.hunks[1].split_start_row, DiffViewMode::Split, false);
        assert_eq!(prev, Some(0));

        // Verify text selection copy
        let copied = diff.extract_selected_text(0, 3, DiffViewMode::Split, true);
        assert!(copied.contains("Welcome"));
    }

    #[test]
    fn recognizes_image_extensions_for_visual_diff() {
        assert!(is_image_path("assets/logo.png"));
        assert!(is_image_path("docs/hero.WEBP"));
        assert!(is_image_path("icons/branch.svg"));
        assert!(!is_image_path("src/main.rs"));
    }

    #[test]
    fn does_not_misclassify_text_diff_mentioning_binary_files_as_binary() {
        let source_diff = "\
diff --git a/src/diff.rs b/src/diff.rs
new file mode 100644
--- /dev/null
+++ b/src/diff.rs
@@ -0,0 +1,3 @@
+fn is_binary_header(line: &str) -> bool {
+    line.starts_with(\"Binary files \") && line.ends_with(\" differ\")
+}
";
        let parsed = parse_unified_diff(
            "src/diff.rs",
            source_diff.as_bytes(),
            DiffOptions::default(),
        );
        assert!(!parsed.is_binary);
        assert_eq!(parsed.additions, 3);
        assert_eq!(parsed.hunks.len(), 1);

        let real_bin =
            b"diff --git a/img.bin b/img.bin\nBinary files a/img.bin and b/img.bin differ\n";
        assert!(parse_unified_diff("img.bin", real_bin, DiffOptions::default()).is_binary);

        let git_bin_patch =
            b"diff --git a/data.bin b/data.bin\nGIT binary patch\nliteral 4\nLcmZQzU|<0R00031\n";
        assert!(parse_unified_diff("data.bin", git_bin_patch, DiffOptions::default()).is_binary);
    }

    #[test]
    fn working_diff_fingerprint_and_blocks_match_raw_file_patch_despite_user_gitconfig() {
        let dir =
            std::env::temp_dir().join(format!("gitrust_diff_fp_match_{}", std::process::id()));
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
        // Enable user-level diff settings that previously broke fingerprint / block parity.
        GitCommand::in_repo(&dir)
            .args(["config", "diff.algorithm", "histogram"])
            .run_checked()
            .expect("histogram");
        GitCommand::in_repo(&dir)
            .args(["config", "diff.suppressBlankEmpty", "true"])
            .run_checked()
            .expect("suppressBlankEmpty");
        GitCommand::in_repo(&dir)
            .args(["config", "diff.noprefix", "true"])
            .run_checked()
            .expect("noprefix");
        GitCommand::in_repo(&dir)
            .args(["config", "diff.mnemonicPrefix", "true"])
            .run_checked()
            .expect("mnemonicPrefix");

        let original =
            "alpha\n\nbeta\ngamma\ndelta\nepsilon\nzeta\neta\ntheta\niota\nkappa\nlambda\n";
        std::fs::write(dir.join("sample.txt"), original).expect("write initial");
        GitCommand::in_repo(&dir)
            .args(["add", "sample.txt"])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "initial"])
            .run_checked()
            .expect("commit");

        let modified =
            "alpha_1\n\nbeta_2\ngamma\ndelta\nepsilon\nzeta\neta\ntheta\niota\nkappa\nlambda_3\n";
        std::fs::write(dir.join("sample.txt"), modified).expect("write modified");

        let computed = load_working_diff(
            &dir,
            "sample.txt",
            FileStatusKind::Modified,
            false,
            DiffOptions::default(),
        )
        .expect("load_working_diff");
        let raw = crate::staging::load_raw_file_patch(&dir, "sample.txt", false)
            .expect("load_raw_file_patch")
            .expect("patch present");

        assert_eq!(
            computed.raw_diff_fingerprint, raw.diff_fingerprint,
            "ComputedDiff and RawFilePatch must produce identical fingerprints"
        );
        assert_eq!(computed.hunks.len(), raw.hunks.len());

        // Staging block 0 with the rendered ComputedDiff fingerprint must succeed (no StaleOwnership).
        crate::staging::stage_block(
            &dir,
            "sample.txt",
            0,
            0,
            None,
            Some(computed.raw_diff_fingerprint),
        )
        .expect("stage_block with ComputedDiff fingerprint");

        // Reload staged diff and verify staged fingerprint parity too.
        let staged_computed = load_working_diff(
            &dir,
            "sample.txt",
            FileStatusKind::Modified,
            true,
            DiffOptions::default(),
        )
        .expect("load staged working diff");
        let staged_raw = crate::staging::load_raw_file_patch(&dir, "sample.txt", true)
            .expect("load staged raw patch")
            .expect("staged patch present");
        assert_eq!(
            staged_computed.raw_diff_fingerprint,
            staged_raw.diff_fingerprint
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_combined_diffs_for_conflicts_and_octopus_merges() {
        let combined = "\
diff --cc conflict.txt
index 1111111,2222222..0000000
--- a/conflict.txt
+++ b/conflict.txt
@@@ -1,3 -1,3 +1,7 @@@
  başlangıç
- eski p1
 -eski p2
--her iki ebeveynden silinen
++<<<<<<< HEAD
 +bizim değişiklik
++=======
+ onların değişikliği
++>>>>>>> feature
  son satır
";
        let diff = parse_unified_diff("conflict.txt", combined.as_bytes(), DiffOptions::default());
        assert_eq!(diff.hunks.len(), 1);
        assert_eq!(diff.deletions, 3);
        assert_eq!(diff.additions, 5);
        assert!(!diff.unified_rows.is_empty());
        assert!(!diff.split_rows.is_empty());
        assert!(!diff.bridge_bands.is_empty());
        assert!(
            diff.unified_rows
                .iter()
                .any(|r| r.tone == DiffTone::Added && r.text.as_ref() == "bizim değişiklik")
        );
        assert!(
            diff.unified_rows
                .iter()
                .any(|r| r.tone == DiffTone::Added && r.text.as_ref() == "onların değişikliği")
        );
        assert!(
            diff.unified_rows
                .iter()
                .any(|r| r.tone == DiffTone::Deleted && r.text.as_ref() == "eski p2")
        );

        // 3-parent octopus merge (`@@@@ ... @@@@`)
        let octopus = "\
diff --combined multi.txt
@@@@ -1,2 -1,2 -1,2 +1,3 @@@@
   header
+++merged-line
   footer
";
        let oct_diff = parse_unified_diff("multi.txt", octopus.as_bytes(), DiffOptions::default());
        assert_eq!(oct_diff.hunks.len(), 1);
        assert_eq!(oct_diff.additions, 1);
        assert!(
            oct_diff
                .unified_rows
                .iter()
                .any(|r| r.tone == DiffTone::Added && r.text.as_ref() == "merged-line")
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn loads_non_empty_diffs_for_conflicted_working_files_and_merge_commits() {
        let dir =
            std::env::temp_dir().join(format!("gitrust_combined_diff_{}", std::process::id()));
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

        std::fs::write(dir.join("conflict.txt"), "top\nbase\nbottom\n").expect("write base");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add base");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "base"])
            .run_checked()
            .expect("commit base");

        GitCommand::in_repo(&dir)
            .args(["checkout", "-b", "feature"])
            .run_checked()
            .expect("branch feature");
        std::fs::write(dir.join("conflict.txt"), "top\nfeature-side\nbottom\n")
            .expect("write feature conflict");
        std::fs::write(dir.join("feature_only.txt"), "clean feature file\n")
            .expect("write feature_only");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add feature");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "feature changes"])
            .run_checked()
            .expect("commit feature");

        GitCommand::in_repo(&dir)
            .args(["checkout", "main"])
            .run_checked()
            .expect("checkout main");
        std::fs::write(dir.join("conflict.txt"), "top\nmain-side\nbottom\n")
            .expect("write main conflict");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add main");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "main changes"])
            .run_checked()
            .expect("commit main");

        // Trigger a real merge conflict.
        let merge_out = GitCommand::in_repo(&dir)
            .args(["merge", "feature"])
            .output()
            .expect("run merge");
        assert!(!merge_out.success(), "expected merge conflict");

        let conflict_diff = load_working_diff(
            &dir,
            "conflict.txt",
            FileStatusKind::Conflicted,
            false,
            DiffOptions::default(),
        )
        .expect("load conflicted working diff");
        assert!(
            !conflict_diff.hunks.is_empty(),
            "conflicted file diff must not be empty"
        );
        assert!(
            conflict_diff
                .unified_rows
                .iter()
                .any(|r| r.text.contains("main-side"))
        );
        assert!(
            conflict_diff
                .unified_rows
                .iter()
                .any(|r| r.text.contains("feature-side"))
        );

        // Resolve with a combined edit and complete the merge commit.
        std::fs::write(
            dir.join("conflict.txt"),
            "top\nmain-side + feature-side\nbottom\n",
        )
        .expect("resolve conflict");
        GitCommand::in_repo(&dir)
            .args(["add", "conflict.txt"])
            .run_checked()
            .expect("stage resolved");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "merge feature"])
            .run_checked()
            .expect("commit merge");
        let merge_sha = GitCommand::in_repo(&dir)
            .args(["rev-parse", "HEAD"])
            .run_stdout_string()
            .expect("rev-parse HEAD")
            .trim()
            .to_string();

        // Conflict-resolved merge file (`git show` emits `@@@` combined diff).
        let merge_conflict_diff =
            load_commit_file_diff(&dir, &merge_sha, "conflict.txt", DiffOptions::default())
                .expect("load merge commit combined diff");
        assert!(
            !merge_conflict_diff.hunks.is_empty(),
            "merge commit combined diff must not be empty"
        );
        assert!(
            merge_conflict_diff
                .unified_rows
                .iter()
                .any(|r| r.text.contains("main-side + feature-side"))
        );

        // Cleanly merged file from parent 2 (falls back to `-m --first-parent`).
        let merge_clean_diff =
            load_commit_file_diff(&dir, &merge_sha, "feature_only.txt", DiffOptions::default())
                .expect("load merge commit clean file diff");
        assert!(
            !merge_clean_diff.hunks.is_empty(),
            "cleanly merged file in merge commit must not be empty"
        );
        assert!(
            merge_clean_diff
                .unified_rows
                .iter()
                .any(|r| r.text.contains("clean feature file"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_unified_diff_enforces_max_lines_inside_single_huge_block() {
        use std::fmt::Write as _;
        let mut raw = String::from(
            "diff --git a/big.rs b/big.rs\n--- a/big.rs\n+++ b/big.rs\n@@ -1,2000 +1,2000 @@\n",
        );
        for i in 0..2000 {
            let _ = writeln!(raw, "-old line {i}");
        }
        for i in 0..2000 {
            let _ = writeln!(raw, "+new line {i}");
        }
        let opts = DiffOptions {
            max_lines: 250,
            ..DiffOptions::default()
        };
        let parsed = parse_unified_diff("big.rs", raw.as_bytes(), opts);
        assert!(parsed.is_truncated);
        assert!(parsed.truncated_reason.is_some());
        assert!(
            parsed.split_rows.len() <= opts.max_lines,
            "split_rows {} exceeded max_lines {}",
            parsed.split_rows.len(),
            opts.max_lines
        );
    }

    #[test]
    fn parse_unified_diff_skips_word_diff_above_pair_threshold_and_shares_arc_text() {
        use std::fmt::Write as _;

        // 1. Small block: computes inline word diff AND shares Arc<str> across unified & split rows.
        let small = "\
diff --git a/a.rs b/a.rs
--- a/a.rs
+++ b/a.rs
@@ -1,3 +1,3 @@
 fn shared_context() {}
-let alpha = 1;
+let beta = 2;
";
        let parsed_small = parse_unified_diff("a.rs", small.as_bytes(), DiffOptions::default());
        let ctx_u = &parsed_small.unified_rows[1];
        let ctx_s = &parsed_small.split_rows[1];
        assert!(Arc::ptr_eq(&ctx_u.text, &ctx_s.left_text));
        assert!(Arc::ptr_eq(&ctx_u.text, &ctx_s.right_text));

        let del_u = &parsed_small.unified_rows[2];
        let add_u = &parsed_small.unified_rows[3];
        let mod_s = &parsed_small.split_rows[2];
        assert!(Arc::ptr_eq(&del_u.text, &mod_s.left_text));
        assert!(Arc::ptr_eq(&add_u.text, &mod_s.right_text));
        assert!(!mod_s.left_spans.is_empty());
        assert!(!mod_s.right_spans.is_empty());

        // 2. Large contiguous block (> MAX_WORD_DIFF_BLOCK_PAIRS): skips LCS word diff.
        let pair_n = MAX_WORD_DIFF_BLOCK_PAIRS + 50;
        let mut huge_block = format!(
            "diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1,{pair_n} +1,{pair_n} @@\n"
        );
        for i in 0..pair_n {
            let _ = writeln!(huge_block, "-let old_var_{i} = {i};");
        }
        for i in 0..pair_n {
            let _ = writeln!(huge_block, "+let new_var_{i} = {};", i + 1);
        }
        let parsed_big = parse_unified_diff("b.rs", huge_block.as_bytes(), DiffOptions::default());
        assert!(!parsed_big.is_truncated);
        assert_eq!(parsed_big.split_rows.len(), pair_n + 1);
        assert!(
            parsed_big
                .split_rows
                .iter()
                .all(|r| r.left_spans.is_empty() && r.right_spans.is_empty()),
            "blocks exceeding MAX_WORD_DIFF_BLOCK_PAIRS should skip inline LCS word diff"
        );
    }

    #[test]
    fn word_diff_scratch_reuse_matches_fresh_computation_across_sizes() {
        let pairs = [
            (
                "fn compute(alpha: usize, beta: usize, gamma: usize) -> usize {",
                "fn compute(alpha: u64, delta: usize, gamma: usize) -> u64 {",
            ),
            ("a b", "a c"),
            (
                "short",
                "much longer line with several distinct tokens here",
            ),
            ("let x = 1;", "let y = 1;"),
        ];
        let mut scratch = WordDiffScratch::default();
        for (old, new) in pairs {
            let reused = compute_inline_word_diff_with_scratch(old, new, &mut scratch);
            let fresh = compute_inline_word_diff(old, new);
            assert_eq!(reused, fresh, "scratch mismatch for ({old:?}, {new:?})");
        }
    }

    #[test]
    fn large_tracked_file_small_edit_loads_while_large_untracked_and_images_truncate() {
        use std::fmt::Write as _;

        let dir = std::env::temp_dir().join(format!(
            "gitrust_diff_size_guards_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let git = |args: &[&str]| {
            let out = GitCommand::in_repo(&dir)
                .args(args)
                .output()
                .expect("git command");
            assert!(
                out.success(),
                "git {:?} failed: {}",
                args,
                out.stderr_lossy()
            );
            out.stdout_lossy().trim().to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);

        // Create a tracked text file larger than our test max_file_bytes cap (4 KiB),
        // plus a small SVG image committed in parent commit.
        let mut big_text = String::new();
        for i in 0..400 {
            let _ = writeln!(big_text, "line_{i:04}_padding_0123456789abcdef");
        }
        std::fs::write(dir.join("big.txt"), &big_text).expect("write big.txt");
        let old_svg =
            b"<svg xmlns='http://www.w3.org/2000/svg'><rect width='10' height='10'/></svg>";
        std::fs::write(dir.join("logo.svg"), old_svg).expect("write old logo.svg");
        git(&["add", "big.txt", "logo.svg"]);
        git(&["commit", "-m", "initial"]);
        let parent_sha = git(&["rev-parse", "HEAD"]);

        let new_svg = b"<svg xmlns='http://www.w3.org/2000/svg'><circle r='8'/></svg>";
        std::fs::write(dir.join("logo.svg"), new_svg).expect("write new logo.svg");
        git(&["add", "logo.svg"]);
        git(&["commit", "-m", "update logo"]);
        let child_sha = git(&["rev-parse", "HEAD"]);

        let opts = DiffOptions {
            max_file_bytes: 4096,
            ..DiffOptions::default()
        };

        // 1. Small 1-line edit in a >4 KiB tracked file must NOT be rejected.
        let edited_text = big_text.replacen("line_0010_", "line_0010_EDITED_", 1);
        std::fs::write(dir.join("big.txt"), &edited_text).expect("write edited big.txt");
        let tracked_diff =
            load_working_diff(&dir, "big.txt", FileStatusKind::Modified, false, opts)
                .expect("tracked working diff");
        assert!(
            !tracked_diff.is_truncated,
            "small diff on large tracked file should not truncate: {:?}",
            tracked_diff.truncated_reason
        );
        assert_eq!(tracked_diff.additions, 1);
        assert_eq!(tracked_diff.deletions, 1);

        // 2. Large untracked file (>4 KiB) MUST still be truncated safely.
        std::fs::write(dir.join("untracked_big.txt"), &big_text).expect("write untracked");
        let untracked_diff = load_working_diff(
            &dir,
            "untracked_big.txt",
            FileStatusKind::Untracked,
            false,
            opts,
        )
        .expect("untracked working diff");
        assert!(untracked_diff.is_truncated);

        // 3. Normal-sized image in `load_commit_file_diff_against_parent` loads image diff.
        let parent_img_diff =
            load_commit_file_diff_against_parent(&dir, &parent_sha, &child_sha, "logo.svg", opts)
                .expect("parent image diff");
        assert!(!parent_img_diff.is_truncated);
        let img = parent_img_diff.image_diff.expect("image_diff present");
        assert_eq!(img.extension, "svg");
        assert_eq!(img.old_bytes.as_deref(), Some(old_svg.as_slice()));
        assert_eq!(img.new_bytes.as_deref(), Some(new_svg.as_slice()));

        // 4. Oversized image in working tree AND commit diff must truncate without OOM.
        let huge_png = vec![0x89u8; 8192];
        std::fs::write(dir.join("huge.png"), &huge_png).expect("write huge.png");
        let huge_wt_img =
            load_working_diff(&dir, "huge.png", FileStatusKind::Untracked, false, opts)
                .expect("huge working image");
        assert!(huge_wt_img.is_truncated);
        assert!(huge_wt_img.image_diff.is_none());

        git(&["add", "huge.png"]);
        git(&["commit", "-m", "add huge png"]);
        let huge_sha = git(&["rev-parse", "HEAD"]);
        let huge_commit_img =
            load_commit_file_diff(&dir, &huge_sha, "huge.png", opts).expect("huge commit image");
        assert!(huge_commit_img.is_truncated);
        assert!(huge_commit_img.image_diff.is_none());

        let huge_parent_img =
            load_commit_file_diff_against_parent(&dir, &child_sha, &huge_sha, "huge.png", opts)
                .expect("huge parent image");
        assert!(huge_parent_img.is_truncated);
        assert!(huge_parent_img.image_diff.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_selected_text_preserves_leading_blank_lines_and_skips_split_fillers() {
        let patch = "\
diff --git a/sample.txt b/sample.txt
index 1111111..2222222 100644
--- a/sample.txt
+++ b/sample.txt
@@ -1,2 +1,4 @@
 
-old
+
+new1
+new2
";
        let diff = parse_unified_diff("sample.txt", patch.as_bytes(), DiffOptions::default());
        // Unified: row 0 is hunk header, row 1 is blank context line, row 2 is `-old`, row 3 is `+` (blank), row 4 is `+new1`.
        let unified_copy = diff.extract_selected_text(1, 4, DiffViewMode::Unified, true);
        assert_eq!(unified_copy, "\nold\n\nnew1");

        // Split: right side has 4 real lines (blank, blank, new1, new2), left side has 2 real lines (blank, old) and 2 filler rows.
        let last_split = diff.split_rows.len().saturating_sub(1);
        let left_copy = diff.extract_selected_text(0, last_split, DiffViewMode::Split, false);
        assert_eq!(left_copy, "\nold");
        let right_copy = diff.extract_selected_text(0, last_split, DiffViewMode::Split, true);
        assert_eq!(right_copy, "\n\nnew1\nnew2");
    }
}
