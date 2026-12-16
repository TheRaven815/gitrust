//! Atomic scratch-index (`GIT_INDEX_FILE`) hunk & single change-block staging, unstaging,
//! working-tree discard, stale-diff protection, and `git merge-file --object-id` partial
//! commit splitting.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::platform::resolve_nofollow_leaf;
use crate::preferences::replace_file_atomic;
use crate::runtime::repo_write_lock;
use crate::worktree::{ResolvedGitDirs, resolve_git_dirs};

static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(1);

/// Copies a Git index file into `dest` while preserving source `mtime` and permissions best-effort
/// so Git's racy-git stat cache is preserved without failing on WSL 9P, SMB, or FAT filesystems.
fn write_index_copy(source: &Path, dest: &mut File) -> io::Result<()> {
    let mut src = File::open(source)?;
    let meta = src.metadata().ok();
    io::copy(&mut src, dest)?;
    if let Some(meta) = meta {
        if let Ok(mtime) = meta.modified() {
            let _ = dest.set_modified(mtime);
        }
        let _ = dest.set_permissions(meta.permissions());
    }
    Ok(())
}

pub(crate) fn copy_index_preserving_mtime(source: &Path, destination: &Path) -> CoreResult<()> {
    let mut dest =
        File::create(destination).map_err(|e| CoreError::io("creating scratch index file", e))?;
    write_index_copy(source, &mut dest)
        .map_err(|e| CoreError::io("copying .git/index preserving mtime", e))
}

/// Safe-Rust RAII guard implementing Git's native `.git/index.lock` protocol (`O_CREAT | O_EXCL`).
///
/// Holding this lock prevents external `git` CLI processes and IDEs from racing against
/// scratch-index staging operations, and publishing atomically renames `index.lock -> index`
/// after `sync_all()` without ever removing `.git/index`.
#[derive(Debug)]
pub struct GitIndexLock {
    real_index: PathBuf,
    lock_path: PathBuf,
    file: Option<File>,
    published: bool,
}

impl GitIndexLock {
    /// Exclusively acquires `<git_dir>/index.lock` via `OpenOptions::create_new(true)`.
    pub fn acquire(dirs: &ResolvedGitDirs) -> CoreResult<Self> {
        let real_index = dirs.git_dir.join("index");
        let lock_path = dirs.git_dir.join("index.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(|err| {
                if err.kind() == io::ErrorKind::AlreadyExists {
                    CoreError::invalid_input(format!(
                        "Git index is locked by another process (`{}`); wait for it to finish or remove the stale lock",
                        lock_path.display()
                    ))
                } else {
                    CoreError::io("acquiring .git/index.lock", err)
                }
            })?;

        Ok(Self {
            real_index,
            lock_path,
            file: Some(file),
            published: false,
        })
    }

    /// Writes `source_index` into `.git/index.lock` (preserving `mtime`), calls `sync_all()`,
    /// closes the file handle, and atomically renames `index.lock -> index`.
    pub fn install(mut self, source_index: &Path) -> CoreResult<()> {
        if !source_index.is_file() {
            return Err(CoreError::invalid_input(
                "scratch index was not created by git",
            ));
        }

        {
            let file = self
                .file
                .as_mut()
                .ok_or_else(|| CoreError::invalid_input("GitIndexLock handle already closed"))?;
            file.rewind()
                .map_err(|e| CoreError::io("rewinding .git/index.lock", e))?;
            file.set_len(0)
                .map_err(|e| CoreError::io("truncating .git/index.lock", e))?;
            write_index_copy(source_index, file)
                .map_err(|e| CoreError::io("writing staged index into .git/index.lock", e))?;
            file.sync_all()
                .map_err(|e| CoreError::io("flushing .git/index.lock", e))?;
        }

        // Close the handle before renaming so Windows never hits ERROR_SHARING_VIOLATION.
        drop(self.file.take());

        replace_file_atomic(&self.lock_path, &self.real_index)
            .map_err(|e| CoreError::io("atomically publishing .git/index.lock -> .git/index", e))?;
        self.published = true;
        Ok(())
    }
}

impl Drop for GitIndexLock {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.published {
            let _ = std::fs::remove_file(&self.lock_path);
        }
    }
}

/// Classification of a single raw byte line inside a unified diff hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawPatchLineKind {
    Context,
    Added,
    Removed,
    NoNewline,
}

/// Exact byte-preserving diff line (retaining original CRLF/LF line endings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPatchLine {
    pub kind: RawPatchLineKind,
    /// Raw bytes including the leading `' '`, `'+'`, `'-'`, or `'\\'` prefix and original EOL.
    pub raw_bytes: Vec<u8>,
}

/// Contiguous range of `-`/`+` lines (and trailing `\ No newline`) inside a [`RawPatchHunk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeBlockRange {
    pub block_index: usize,
    pub start_line: usize,
    pub end_line_exclusive: usize,
}

/// Byte-exact parsed hunk from `git diff`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPatchHunk {
    pub hunk_index: usize,
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub header_suffix: Vec<u8>,
    pub lines: Vec<RawPatchLine>,
    pub blocks: Vec<ChangeBlockRange>,
}

/// Byte-exact parsed single-file unified diff ready for hunk or block patch generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFilePatch {
    pub header_bytes: Vec<u8>,
    pub hunks: Vec<RawPatchHunk>,
    pub diff_fingerprint: u64,
}

/// Result of a `git merge-file --object-id` partial split operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeFileSplitResult {
    pub merged_oid: String,
    pub had_conflicts: bool,
}

/// Computes a fast FNV-1a fingerprint of `.git/index` (or `None` if absent) for TOCTOU checks.
pub(crate) fn index_file_fingerprint(index_path: &Path) -> CoreResult<Option<u64>> {
    if !index_path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(index_path).map_err(|e| CoreError::io("reading .git/index", e))?;
    Ok(Some(fingerprint_bytes(&bytes)))
}

/// RAII guard owning a temporary scratch index copy (`GIT_INDEX_FILE`) AND a real
/// `.git/index.lock` (`GitIndexLock`). Automatically removes the scratch file and lock on drop
/// if not committed.
struct ScratchIndexSession {
    index_lock: Option<GitIndexLock>,
    real_index: PathBuf,
    initial_index_fingerprint: Option<u64>,
    scratch_index: PathBuf,
}

impl ScratchIndexSession {
    fn open(dirs: &ResolvedGitDirs) -> CoreResult<Self> {
        let index_lock = GitIndexLock::acquire(dirs)?;
        let real_index = dirs.git_dir.join("index");
        let initial_index_fingerprint = index_file_fingerprint(&real_index)?;
        let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
        let scratch_index = dirs.git_dir.join(format!(
            "gitrust-scratch-index.{}.{seq}",
            std::process::id()
        ));

        if real_index.is_file() {
            copy_index_preserving_mtime(&real_index, &scratch_index)?;
        }

        Ok(Self {
            index_lock: Some(index_lock),
            real_index,
            initial_index_fingerprint,
            scratch_index,
        })
    }

    fn path(&self) -> &Path {
        &self.scratch_index
    }

    fn verify_real_index_unchanged(&self) -> CoreResult<()> {
        let current = index_file_fingerprint(&self.real_index)?;
        if current != self.initial_index_fingerprint {
            return Err(CoreError::StaleOwnership {
                expected: self.initial_index_fingerprint.unwrap_or(0),
                actual: current.unwrap_or(0),
            });
        }
        Ok(())
    }

    /// Publishes the scratch index into `.git/index` via the held `.git/index.lock` after
    /// verifying that `.git/index` was not concurrently modified while locked.
    fn commit(mut self) -> CoreResult<()> {
        self.verify_real_index_unchanged()?;
        let lock = self
            .index_lock
            .take()
            .ok_or_else(|| CoreError::invalid_input("scratch index already committed"))?;
        let res = lock.install(&self.scratch_index);
        let _ = std::fs::remove_file(&self.scratch_index);
        res
    }
}

impl Drop for ScratchIndexSession {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.scratch_index);
        // `self.index_lock` drops automatically, releasing `.git/index.lock` if uncommitted.
    }
}

/// Computes a fast FNV-1a 64-bit fingerprint over raw diff bytes for stale-preview protection.
pub fn fingerprint_bytes(bytes: &[u8]) -> u64 {
    crate::git_cli::fnv1a64(bytes)
}

/// Shared deterministic `git diff` flags used by both [`crate::diff::load_working_diff`] and
/// [`load_raw_file_patch`] so rendered `ComputedDiff.raw_diff_fingerprint`, hunk indices, and
/// block indices always match the exact patch bytes applied during stage/unstage/discard.
pub(crate) const DETERMINISTIC_WORKING_DIFF_ARGS: &[&str] = &[
    "-c",
    "diff.suppressBlankEmpty=false",
    "-c",
    "diff.noprefix=false",
    "-c",
    "diff.mnemonicPrefix=false",
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--full-index",
    "--diff-algorithm=myers",
    "--ignore-submodules=none",
    "--binary",
];

/// Loads the raw byte-preserving unified diff for a single file (either unstaged working tree
/// vs index, or staged index vs `HEAD`) with deterministic Myers / non-textconv flags.
pub fn load_raw_file_patch(
    repo_root: &Path,
    path: &str,
    staged: bool,
) -> CoreResult<Option<RawFilePatch>> {
    let dirs = resolve_git_dirs(repo_root)?;
    load_raw_file_patch_in_dirs(&dirs, None, path, staged)
}

pub(crate) fn load_raw_file_patch_in_dirs(
    dirs: &ResolvedGitDirs,
    index_file: Option<&Path>,
    path: &str,
    staged: bool,
) -> CoreResult<Option<RawFilePatch>> {
    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only();
    if let Some(idx_path) = index_file {
        cmd = cmd.index_file(idx_path);
    }
    cmd = cmd.args(DETERMINISTIC_WORKING_DIFF_ARGS).arg("-U3");
    if staged {
        cmd = cmd.arg("--cached");
    }
    let out = cmd.args(["--", path]).run_checked()?;
    if out.stdout.is_empty() {
        return Ok(None);
    }
    Ok(parse_raw_file_patch(&out.stdout))
}

/// Parses byte-preserving unified diff output into headers, hunks, and contiguous change blocks.
pub fn parse_raw_file_patch(raw: &[u8]) -> Option<RawFilePatch> {
    if raw.is_empty() {
        return None;
    }

    let lines = split_lines_preserving_eol(raw);
    let mut header_bytes = Vec::new();
    let mut hunks = Vec::new();
    let mut idx = 0;

    while idx < lines.len() && !lines[idx].starts_with(b"@@ ") {
        header_bytes.extend_from_slice(lines[idx]);
        idx += 1;
    }

    if idx >= lines.len() {
        return None;
    }

    while idx < lines.len() {
        let header_line = lines[idx];
        if !header_line.starts_with(b"@@ ") {
            idx += 1;
            continue;
        }
        let Some((old_start, old_count, new_start, new_count, suffix)) =
            parse_hunk_header_bytes(header_line)
        else {
            idx += 1;
            continue;
        };
        idx += 1;

        let mut hunk_lines = Vec::new();
        while idx < lines.len()
            && !lines[idx].starts_with(b"@@ ")
            && !lines[idx].starts_with(b"diff --git ")
        {
            let line = lines[idx];
            let kind = match line.first().copied() {
                Some(b'+') => RawPatchLineKind::Added,
                Some(b'-') => RawPatchLineKind::Removed,
                Some(b'\\') => RawPatchLineKind::NoNewline,
                _ => RawPatchLineKind::Context,
            };
            hunk_lines.push(RawPatchLine {
                kind,
                raw_bytes: line.to_vec(),
            });
            idx += 1;
        }

        let blocks = detect_change_blocks(&hunk_lines);
        hunks.push(RawPatchHunk {
            hunk_index: hunks.len(),
            old_start,
            old_count,
            new_start,
            new_count,
            header_suffix: suffix,
            lines: hunk_lines,
            blocks,
        });
    }

    if hunks.is_empty() {
        return None;
    }

    Some(RawFilePatch {
        header_bytes,
        hunks,
        diff_fingerprint: fingerprint_bytes(raw),
    })
}

fn detect_change_blocks(lines: &[RawPatchLine]) -> Vec<ChangeBlockRange> {
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if matches!(
            lines[i].kind,
            RawPatchLineKind::Added | RawPatchLineKind::Removed
        ) {
            let start = i;
            i += 1;
            while i < lines.len()
                && matches!(
                    lines[i].kind,
                    RawPatchLineKind::Added
                        | RawPatchLineKind::Removed
                        | RawPatchLineKind::NoNewline
                )
            {
                i += 1;
            }
            blocks.push(ChangeBlockRange {
                block_index: blocks.len(),
                start_line: start,
                end_line_exclusive: i,
            });
        } else {
            i += 1;
        }
    }
    blocks
}

/// Builds a byte-preserving unified patch for a single hunk.
pub fn build_hunk_patch(patch: &RawFilePatch, hunk_index: usize) -> CoreResult<Vec<u8>> {
    build_multi_hunk_patch(patch, &[hunk_index])
}

/// Builds a byte-preserving unified patch combining multiple selected hunk indices (sorted & deduplicated).
pub fn build_multi_hunk_patch(patch: &RawFilePatch, hunk_indices: &[usize]) -> CoreResult<Vec<u8>> {
    if hunk_indices.is_empty() {
        return Err(CoreError::invalid_input("select at least one hunk"));
    }
    let mut sorted = hunk_indices.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut out = Vec::with_capacity(patch.header_bytes.len() + sorted.len() * 256);
    out.extend_from_slice(&patch.header_bytes);
    for hunk_index in sorted {
        let hunk = patch.hunks.get(hunk_index).ok_or_else(|| {
            CoreError::invalid_input(format!("hunk index {hunk_index} out of range"))
        })?;
        write_hunk_header(
            &mut out,
            hunk.old_start,
            hunk.old_count,
            hunk.new_start,
            hunk.new_count,
            &hunk.header_suffix,
        );
        for line in &hunk.lines {
            out.extend_from_slice(&line.raw_bytes);
        }
    }
    Ok(out)
}

/// Builds a byte-preserving unified patch for a single contiguous change block inside a hunk.
///
/// - When `for_reverse` is `false` (staging a block from working tree into index), unselected
///   `-` lines become context `' '` lines and unselected `+` lines are omitted.
/// - When `for_reverse` is `true` (unstaging a block via `git apply --cached -R` or discarding
///   a block from working tree via `git apply -R`), unselected `+` lines become context `' '`
///   lines and unselected `-` lines are omitted.
pub fn build_block_patch(
    patch: &RawFilePatch,
    hunk_index: usize,
    block_index: usize,
    for_reverse: bool,
) -> CoreResult<Vec<u8>> {
    let hunk = patch
        .hunks
        .get(hunk_index)
        .ok_or_else(|| CoreError::invalid_input(format!("hunk index {hunk_index} out of range")))?;
    let block = hunk.blocks.get(block_index).ok_or_else(|| {
        CoreError::invalid_input(format!("block index {block_index} out of range"))
    })?;

    let mut body_bytes = Vec::new();
    let mut old_count = 0usize;
    let mut new_count = 0usize;
    let mut last_emitted_kind: Option<RawPatchLineKind> = None;

    for (line_idx, line) in hunk.lines.iter().enumerate() {
        let in_block = line_idx >= block.start_line && line_idx < block.end_line_exclusive;
        if in_block {
            match line.kind {
                RawPatchLineKind::Context => {
                    old_count += 1;
                    new_count += 1;
                    body_bytes.extend_from_slice(&line.raw_bytes);
                    last_emitted_kind = Some(RawPatchLineKind::Context);
                }
                RawPatchLineKind::Removed => {
                    old_count += 1;
                    body_bytes.extend_from_slice(&line.raw_bytes);
                    last_emitted_kind = Some(RawPatchLineKind::Removed);
                }
                RawPatchLineKind::Added => {
                    new_count += 1;
                    body_bytes.extend_from_slice(&line.raw_bytes);
                    last_emitted_kind = Some(RawPatchLineKind::Added);
                }
                RawPatchLineKind::NoNewline => {
                    body_bytes.extend_from_slice(&line.raw_bytes);
                }
            }
            continue;
        }

        // Line is outside the chosen change block.
        match line.kind {
            RawPatchLineKind::Context => {
                old_count += 1;
                new_count += 1;
                body_bytes.extend_from_slice(&line.raw_bytes);
                last_emitted_kind = Some(RawPatchLineKind::Context);
            }
            RawPatchLineKind::Removed if !for_reverse => {
                old_count += 1;
                new_count += 1;
                body_bytes.push(b' ');
                body_bytes.extend_from_slice(&line.raw_bytes[1..]);
                last_emitted_kind = Some(RawPatchLineKind::Context);
            }
            RawPatchLineKind::Added if for_reverse => {
                old_count += 1;
                new_count += 1;
                body_bytes.push(b' ');
                body_bytes.extend_from_slice(&line.raw_bytes[1..]);
                last_emitted_kind = Some(RawPatchLineKind::Context);
            }
            RawPatchLineKind::NoNewline => {
                // Keep `\ No newline at end of file` only when it attaches to a line we emitted.
                if last_emitted_kind.is_some() {
                    body_bytes.extend_from_slice(&line.raw_bytes);
                }
            }
            RawPatchLineKind::Removed | RawPatchLineKind::Added => {
                // Omitted from this partial patch.
                last_emitted_kind = None;
            }
        }
    }

    let mut out = Vec::with_capacity(patch.header_bytes.len() + body_bytes.len() + 64);
    out.extend_from_slice(&patch.header_bytes);
    write_hunk_header(
        &mut out,
        hunk.old_start,
        old_count,
        hunk.new_start,
        new_count,
        &hunk.header_suffix,
    );
    out.extend_from_slice(&body_bytes);
    Ok(out)
}

/// Stages or unstages multiple selected hunks in a single atomic `.git/index.lock` transaction.
pub fn update_index_hunks(
    repo_root: &Path,
    path: &str,
    hunk_indices: &[usize],
    stage: bool,
    expected_head_oid: Option<&str>,
    expected_diff_fingerprint: Option<u64>,
) -> CoreResult<()> {
    apply_index_patch_atomic(
        repo_root,
        path,
        !stage,
        expected_head_oid,
        expected_diff_fingerprint,
        |patch| build_multi_hunk_patch(patch, hunk_indices),
    )
}

/// Stages a single hunk into `.git/index` atomically via a scratch `GIT_INDEX_FILE` copy,
/// guarding against stale previews (`expected_head_oid` and `expected_diff_fingerprint`).
pub fn stage_hunk(
    repo_root: &Path,
    path: &str,
    hunk_index: usize,
    expected_head_oid: Option<&str>,
    expected_diff_fingerprint: Option<u64>,
) -> CoreResult<()> {
    apply_index_patch_atomic(
        repo_root,
        path,
        false,
        expected_head_oid,
        expected_diff_fingerprint,
        |patch| build_hunk_patch(patch, hunk_index),
    )
}

/// Unstages a single hunk from `.git/index` atomically via a scratch `GIT_INDEX_FILE` copy.
pub fn unstage_hunk(
    repo_root: &Path,
    path: &str,
    hunk_index: usize,
    expected_head_oid: Option<&str>,
    expected_diff_fingerprint: Option<u64>,
) -> CoreResult<()> {
    apply_index_patch_atomic(
        repo_root,
        path,
        true,
        expected_head_oid,
        expected_diff_fingerprint,
        |patch| build_hunk_patch(patch, hunk_index),
    )
}

/// Stages a single change block (line group) inside a hunk via scratch index.
pub fn stage_block(
    repo_root: &Path,
    path: &str,
    hunk_index: usize,
    block_index: usize,
    expected_head_oid: Option<&str>,
    expected_diff_fingerprint: Option<u64>,
) -> CoreResult<()> {
    apply_index_patch_atomic(
        repo_root,
        path,
        false,
        expected_head_oid,
        expected_diff_fingerprint,
        |patch| build_block_patch(patch, hunk_index, block_index, false),
    )
}

/// Unstages a single change block (line group) inside a hunk via scratch index.
pub fn unstage_block(
    repo_root: &Path,
    path: &str,
    hunk_index: usize,
    block_index: usize,
    expected_head_oid: Option<&str>,
    expected_diff_fingerprint: Option<u64>,
) -> CoreResult<()> {
    apply_index_patch_atomic(
        repo_root,
        path,
        true,
        expected_head_oid,
        expected_diff_fingerprint,
        |patch| build_block_patch(patch, hunk_index, block_index, true),
    )
}

/// Discards a single hunk from the working tree (`git apply -R`) with stale-diff protection.
pub fn discard_hunk(
    repo_root: &Path,
    path: &str,
    hunk_index: usize,
    expected_diff_fingerprint: Option<u64>,
) -> CoreResult<()> {
    discard_hunk_with_snapshot(repo_root, path, hunk_index, expected_diff_fingerprint).map(|_| ())
}

/// Discards a single hunk from the working tree (`git apply -R`) with stale-diff protection and
/// returns the exact pre-discard file bytes (when the file existed on disk) so the caller can push
/// them onto [`crate::diff_apply::BlockUndoStack`].
pub fn discard_hunk_with_snapshot(
    repo_root: &Path,
    path: &str,
    hunk_index: usize,
    expected_diff_fingerprint: Option<u64>,
) -> CoreResult<Option<Vec<u8>>> {
    apply_worktree_reverse_patch_with_snapshot(
        repo_root,
        path,
        expected_diff_fingerprint,
        |patch| build_hunk_patch(patch, hunk_index),
    )
}

/// Discards a single change block (line group) from the working tree (`git apply -R`).
pub fn discard_block(
    repo_root: &Path,
    path: &str,
    hunk_index: usize,
    block_index: usize,
    expected_diff_fingerprint: Option<u64>,
) -> CoreResult<()> {
    apply_worktree_reverse_patch(repo_root, path, expected_diff_fingerprint, |patch| {
        build_block_patch(patch, hunk_index, block_index, true)
    })
}

/// Safely splits/merges partial changes for a file that has BOTH staged and unstaged edits using
/// `git merge-file --object-id` inside an atomic scratch index (`GIT_INDEX_FILE`), preventing
/// conflicts between staged index contents and newly selected working edits.
pub fn stage_partial_with_merge_file(
    repo_root: &Path,
    path: &str,
    selected_target_bytes: &[u8],
    expected_head_oid: Option<&str>,
) -> CoreResult<MergeFileSplitResult> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // Acquire `.git/index.lock` and snapshot `.git/index` BEFORE reading index OIDs so external
    // git processes cannot race between read and commit (eliminating TOCTOU).
    let scratch = ScratchIndexSession::open(&dirs)?;

    let head_before = current_head_oid(&dirs.worktree_root)?;
    verify_expected_head(head_before.as_deref(), expected_head_oid)?;

    // Resolve base (HEAD) and current staged (:0) blob OIDs plus file mode from the locked snapshot.
    let base_oid = resolve_blob_oid(&dirs, &format!("HEAD:{path}"))?;
    let (mode, staged_oid) = resolve_index_mode_and_oid(&dirs, scratch.path(), path)?;

    // Write the desired target partial content as a loose blob object.
    let target_oid = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["hash-object", "-w", "--stdin"])
        .stdin_bytes(selected_target_bytes.to_vec())
        .run_stdout_string()?
        .trim()
        .to_string();

    // Perform 3-way object-id merge: current(staged) + base(HEAD) + other(target).
    let merge_out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args([
            "merge-file",
            "--object-id",
            &staged_oid,
            &base_oid,
            &target_oid,
        ])
        .output()?;

    let merged_oid = merge_out.stdout_lossy().trim().to_string();
    if merged_oid.len() < 40 {
        return Err(CoreError::GitCommandFailed {
            command: "git merge-file --object-id".to_string(),
            exit_code: merge_out.exit_code,
            stderr: merge_out.stderr_lossy().trim().to_string(),
        });
    }
    let had_conflicts = !merge_out.success();

    if !had_conflicts {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .index_file(scratch.path())
            .args([
                "update-index",
                "--cacheinfo",
                &format!("{mode},{merged_oid},{path}"),
            ])
            .run_checked()?;

        let head_after = current_head_oid(&dirs.worktree_root)?;
        if head_after != head_before {
            return Err(CoreError::StaleOwnership {
                expected: 1,
                actual: 0,
            });
        }
        scratch.commit()?;
    }

    Ok(MergeFileSplitResult {
        merged_oid,
        had_conflicts,
    })
}

fn apply_index_patch_atomic<F>(
    repo_root: &Path,
    path: &str,
    reverse_staged: bool,
    expected_head_oid: Option<&str>,
    expected_diff_fingerprint: Option<u64>,
    build_patch: F,
) -> CoreResult<()>
where
    F: FnOnce(&RawFilePatch) -> CoreResult<Vec<u8>>,
{
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // Acquire `.git/index.lock` and snapshot `.git/index` BEFORE diffing so concurrent external
    // modifications to `.git/index` can never be silently overwritten.
    let scratch = ScratchIndexSession::open(&dirs)?;

    let head_before = current_head_oid(&dirs.worktree_root)?;
    verify_expected_head(head_before.as_deref(), expected_head_oid)?;

    let raw_diff = load_raw_file_patch_in_dirs(&dirs, Some(scratch.path()), path, reverse_staged)?
        .ok_or_else(|| CoreError::invalid_input(format!("no diff available for `{path}`")))?;

    if let Some(expected_fp) = expected_diff_fingerprint
        && raw_diff.diff_fingerprint != expected_fp
    {
        return Err(CoreError::StaleOwnership {
            expected: expected_fp,
            actual: raw_diff.diff_fingerprint,
        });
    }

    let patch_bytes = build_patch(&raw_diff)?;

    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .index_file(scratch.path())
        .args(["apply", "--cached", "--unidiff-zero", "--whitespace=nowarn"]);
    if reverse_staged {
        cmd = cmd.arg("-R");
    }
    cmd.stdin_bytes(patch_bytes).run_checked()?;

    // Re-verify HEAD consistency before atomically replacing `.git/index`.
    let head_after = current_head_oid(&dirs.worktree_root)?;
    if head_after != head_before {
        return Err(CoreError::StaleOwnership {
            expected: 1,
            actual: 0,
        });
    }

    scratch.commit()
}

fn apply_worktree_reverse_patch<F>(
    repo_root: &Path,
    path: &str,
    expected_diff_fingerprint: Option<u64>,
    build_patch: F,
) -> CoreResult<()>
where
    F: FnOnce(&RawFilePatch) -> CoreResult<Vec<u8>>,
{
    apply_worktree_reverse_patch_with_snapshot(
        repo_root,
        path,
        expected_diff_fingerprint,
        build_patch,
    )
    .map(|_| ())
}

fn apply_worktree_reverse_patch_with_snapshot<F>(
    repo_root: &Path,
    path: &str,
    expected_diff_fingerprint: Option<u64>,
    build_patch: F,
) -> CoreResult<Option<Vec<u8>>>
where
    F: FnOnce(&RawFilePatch) -> CoreResult<Vec<u8>>,
{
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let raw_diff = load_raw_file_patch_in_dirs(&dirs, None, path, false)?.ok_or_else(|| {
        CoreError::invalid_input(format!("no unstaged diff available for `{path}`"))
    })?;

    if let Some(expected_fp) = expected_diff_fingerprint
        && raw_diff.diff_fingerprint != expected_fp
    {
        return Err(CoreError::StaleOwnership {
            expected: expected_fp,
            actual: raw_diff.diff_fingerprint,
        });
    }

    let full_path = resolve_nofollow_leaf(&dirs.worktree_root, path)?;
    let original_bytes = if full_path.is_file() {
        Some(
            std::fs::read(&full_path)
                .map_err(|e| CoreError::io("reading working-tree file before discard", e))?,
        )
    } else {
        None
    };

    let patch_bytes = build_patch(&raw_diff)?;
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args(["apply", "-R", "--unidiff-zero", "--whitespace=nowarn"])
        .stdin_bytes(patch_bytes)
        .run_checked()?;
    Ok(original_bytes)
}

pub(crate) fn current_head_oid(worktree_root: &Path) -> CoreResult<Option<String>> {
    let out = GitCommand::in_repo(worktree_root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?;
    if out.success() {
        let oid = out.stdout_lossy().trim().to_string();
        Ok((!oid.is_empty()).then_some(oid))
    } else {
        Ok(None)
    }
}

fn verify_expected_head(actual: Option<&str>, expected: Option<&str>) -> CoreResult<()> {
    if let Some(exp) = expected
        && actual != Some(exp)
    {
        return Err(CoreError::StaleOwnership {
            expected: fingerprint_bytes(exp.as_bytes()),
            actual: actual.map_or(0, |a| fingerprint_bytes(a.as_bytes())),
        });
    }
    Ok(())
}

fn resolve_blob_oid(dirs: &ResolvedGitDirs, spec: &str) -> CoreResult<String> {
    let out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args(["rev-parse", "--verify", spec])
        .run_stdout_string()?;
    Ok(out.trim().to_string())
}

fn resolve_index_mode_and_oid(
    dirs: &ResolvedGitDirs,
    index_file: &Path,
    path: &str,
) -> CoreResult<(String, String)> {
    let out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .index_file(index_file)
        .read_only()
        .args(["ls-files", "--stage", "--", path])
        .run_stdout_string()?;
    let first = out
        .lines()
        .next()
        .ok_or_else(|| CoreError::invalid_input(format!("`{path}` is not present in git index")))?;
    let mut parts = first.split_whitespace();
    let mode = parts.next().unwrap_or("100644").to_string();
    let oid = parts
        .next()
        .ok_or_else(|| CoreError::invalid_input(format!("missing index OID for `{path}`")))?
        .to_string();
    Ok((mode, oid))
}

fn split_lines_preserving_eol(raw: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (idx, &b) in raw.iter().enumerate() {
        if b == b'\n' {
            lines.push(&raw[start..=idx]);
            start = idx + 1;
        }
    }
    if start < raw.len() {
        lines.push(&raw[start..]);
    }
    lines
}

fn parse_hunk_header_bytes(line: &[u8]) -> Option<(usize, usize, usize, usize, Vec<u8>)> {
    let text = std::str::from_utf8(line).ok()?;
    let rest = text.strip_prefix("@@ -")?;
    let end_marker = rest.find(" @@")?;
    let range_part = &rest[..end_marker];
    let suffix = &rest[end_marker + 3..];

    let (old_spec, new_spec) = range_part.split_once(" +")?;
    let (old_start, old_count) = parse_range_spec(old_spec)?;
    let (new_start, new_count) = parse_range_spec(new_spec)?;
    Some((
        old_start,
        old_count,
        new_start,
        new_count,
        suffix.as_bytes().to_vec(),
    ))
}

fn parse_range_spec(spec: &str) -> Option<(usize, usize)> {
    if let Some((start, count)) = spec.split_once(',') {
        Some((start.parse().ok()?, count.parse().ok()?))
    } else {
        Some((spec.parse().ok()?, 1))
    }
}

fn write_hunk_header(
    out: &mut Vec<u8>,
    old_start: usize,
    old_count: usize,
    new_start: usize,
    new_count: usize,
    suffix: &[u8],
) {
    let header = format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@");
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(suffix);
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_repo(tag: &str, initial_content: &[u8]) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gitrust_staging_{tag}_{}", std::process::id()));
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
        GitCommand::in_repo(&dir)
            .args(["config", "core.autocrlf", "false"])
            .run_checked()
            .expect("autocrlf");
        std::fs::write(dir.join("file.txt"), initial_content).expect("write");
        GitCommand::in_repo(&dir)
            .args(["add", "file.txt"])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "initial"])
            .run_checked()
            .expect("commit");
        dir
    }

    #[test]
    fn stages_unstages_and_discards_individual_hunks_and_blocks_preserving_crlf_and_no_eof_newline()
    {
        // File with CRLF and NO trailing newline at EOF (8 unchanged lines between line3 and line12 -> 2 hunks)
        let original = b"line1\r\nline2\r\nline3\r\nline4\r\nline5\r\nline6\r\nline7\r\nline8\r\nline9\r\nline10\r\nline11\r\nline12_no_nl";
        let repo = create_repo("hunk_block", original);

        // Edit two separate blocks inside hunk 0 (lines 1 and 3) plus a second hunk at EOF (line 12)
        let modified = b"line1_edited\r\nline2\r\nline3_edited\r\nline4\r\nline5\r\nline6\r\nline7\r\nline8\r\nline9\r\nline10\r\nline11\r\nline12_edited_no_nl";
        std::fs::write(repo.join("file.txt"), modified).expect("write modified");

        let raw_patch = load_raw_file_patch(&repo, "file.txt", false)
            .expect("load diff")
            .expect("non-empty diff");
        assert_eq!(raw_patch.hunks.len(), 2);
        assert_eq!(raw_patch.hunks[0].blocks.len(), 2);

        // Stale fingerprint guard must reject mismatched fingerprint
        let stale_res = stage_block(
            &repo,
            "file.txt",
            0,
            0,
            None,
            Some(raw_patch.diff_fingerprint ^ 1),
        );
        assert!(stale_res.is_err());

        // Stage ONLY block 0 (line1_edited) via scratch index!
        stage_block(
            &repo,
            "file.txt",
            0,
            0,
            None,
            Some(raw_patch.diff_fingerprint),
        )
        .expect("stage block 0");

        let staged_content = GitCommand::in_repo(&repo)
            .args(["show", ":file.txt"])
            .run_checked()
            .expect("show staged")
            .stdout;
        assert!(staged_content.starts_with(b"line1_edited\r\nline2\r\nline3\r\n"));
        assert!(staged_content.ends_with(b"line12_no_nl"));

        // Stage hunk 1 (EOF no-newline hunk)
        let after_b0 = load_raw_file_patch(&repo, "file.txt", false)
            .expect("reload diff")
            .expect("still has diff");
        stage_hunk(&repo, "file.txt", 1, None, Some(after_b0.diff_fingerprint))
            .expect("stage EOF hunk");

        let staged_after_eof = GitCommand::in_repo(&repo)
            .args(["show", ":file.txt"])
            .run_checked()
            .expect("show staged 2")
            .stdout;
        assert!(staged_after_eof.ends_with(b"line12_edited_no_nl"));

        // Unstage hunk 1 (EOF hunk) cleanly
        let staged_patch = load_raw_file_patch(&repo, "file.txt", true)
            .expect("staged diff")
            .expect("has staged diff");
        unstage_hunk(
            &repo,
            "file.txt",
            1,
            None,
            Some(staged_patch.diff_fingerprint),
        )
        .expect("unstage EOF hunk");

        // Discard remaining unstaged block 0 (line3_edited) from working tree
        let unstaged_patch = load_raw_file_patch(&repo, "file.txt", false)
            .expect("unstaged diff")
            .expect("has unstaged diff");
        discard_block(
            &repo,
            "file.txt",
            0,
            0,
            Some(unstaged_patch.diff_fingerprint),
        )
        .expect("discard block 0");
        let wt_bytes = std::fs::read(repo.join("file.txt")).expect("read wt");
        assert!(wt_bytes.starts_with(b"line1_edited\r\nline2\r\nline3\r\n"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn merges_partial_staged_and_unstaged_edits_via_git_merge_file_object_id() {
        let original = b"alpha\nbeta\ngamma\ndelta\nepsilon\n";
        let repo = create_repo("merge_file", original);

        // Stage an edit at top (`alpha` -> `ALPHA`)
        let staged_v = b"ALPHA\nbeta\ngamma\ndelta\nepsilon\n";
        std::fs::write(repo.join("file.txt"), staged_v).expect("write staged_v");
        GitCommand::in_repo(&repo)
            .args(["add", "file.txt"])
            .run_checked()
            .expect("add staged_v");

        // Now also merge an edit at bottom (`epsilon` -> `EPSILON`) relative to HEAD without losing `ALPHA`
        let target_v = b"alpha\nbeta\ngamma\ndelta\nEPSILON\n";
        let res = stage_partial_with_merge_file(&repo, "file.txt", target_v, None)
            .expect("merge-file split");
        assert!(!res.had_conflicts);

        let index_content = GitCommand::in_repo(&repo)
            .args(["show", ":file.txt"])
            .run_stdout_string()
            .expect("show merged index");
        assert_eq!(index_content, "ALPHA\nbeta\ngamma\ndelta\nEPSILON\n");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn index_lock_blocks_concurrent_lock_and_cleans_up_on_drop() {
        let repo = create_repo("index_lock", b"hello\n");
        let dirs = resolve_git_dirs(&repo).expect("dirs");
        let lock_file = dirs.git_dir.join("index.lock");
        assert!(!lock_file.exists());

        {
            let _lock = GitIndexLock::acquire(&dirs).expect("first lock");
            assert!(lock_file.is_file());
            // A second lock acquisition must fail cleanly while `.git/index.lock` is held.
            let second = GitIndexLock::acquire(&dirs);
            assert!(second.is_err());
        }

        // Dropping an uncommitted lock removes `.git/index.lock`.
        assert!(!lock_file.exists());
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn discard_hunk_with_snapshot_returns_pre_discard_bytes_for_undo() {
        let initial = b"line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\nline10\n";
        let repo = create_repo("discard_hunk_undo", initial);

        let modified =
            b"line1_dirty\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\nline10_dirty\n";
        std::fs::write(repo.join("file.txt"), modified).expect("write modified");

        let raw = load_raw_file_patch(&repo, "file.txt", false)
            .expect("load raw")
            .expect("patch present");
        assert_eq!(raw.hunks.len(), 2);

        let snapshot = discard_hunk_with_snapshot(&repo, "file.txt", 0, Some(raw.diff_fingerprint))
            .expect("discard hunk 0")
            .expect("snapshot must be captured");
        assert_eq!(snapshot, modified);

        let after_discard = std::fs::read(repo.join("file.txt")).expect("read after discard");
        assert!(after_discard.starts_with(b"line1\nline2\n"));
        assert!(after_discard.ends_with(b"line10_dirty\n"));

        // Restoring the snapshot reverts the discard byte-for-byte.
        crate::diff_apply::restore_working_tree_bytes(&repo, "file.txt", &snapshot)
            .expect("restore snapshot");
        assert_eq!(
            std::fs::read(repo.join("file.txt")).expect("read restored"),
            modified
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn scratch_index_session_detects_concurrent_index_change_before_commit() {
        let repo = create_repo("toctou_detect", b"hello\n");
        let dirs = resolve_git_dirs(&repo).expect("dirs");
        let real_index = dirs.git_dir.join("index");
        let original_bytes = std::fs::read(&real_index).expect("read original index");

        let session = ScratchIndexSession::open(&dirs).expect("open scratch session");
        // Simulate an external rogue process replacing `.git/index` while locked.
        let mut tampered = original_bytes.clone();
        tampered.push(0x42);
        std::fs::write(&real_index, &tampered).expect("tamper index");

        let err = session
            .commit()
            .expect_err("commit must reject externally modified .git/index");
        assert!(
            matches!(err, CoreError::StaleOwnership { .. }),
            "expected StaleOwnership, got {err:?}"
        );
        assert!(
            !dirs.git_dir.join("index.lock").exists(),
            "index.lock must be cleaned up on rejected commit"
        );

        let _ = std::fs::remove_dir_all(&repo);
    }
}
