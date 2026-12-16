//! Byte-exact change-block working-tree application (`Replace` revert and `Append` side-by-side
//! merge) with postimage byte verification and a bounded per-file Undo stack (20 steps / 16 MiB).

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{CoreError, CoreResult};
use crate::platform::resolve_nofollow_leaf;
use crate::preferences::replace_file_atomic;
use crate::runtime::with_repo_write_lock;
use crate::staging::{RawFilePatch, RawPatchLineKind, load_raw_file_patch};

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Maximum undo snapshots retained per file.
pub const MAX_BLOCK_UNDO_STEPS: usize = 20;
/// Maximum total memory (16 MiB) held across all file undo snapshots.
pub const MAX_BLOCK_UNDO_BYTES: usize = 16 * 1024 * 1024;

/// How a single diff change block is applied to the working-tree file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockApplyMode {
    /// Revert the block: replace the new (`+`) lines with the old (`-`) lines.
    Replace,
    /// Append mode (`Ctrl/Alt` + click): keep the new (`+`) lines and append the old (`-`) lines
    /// immediately below them.
    Append,
}

#[derive(Debug)]
struct UndoEntry {
    id: u64,
    bytes: Vec<u8>,
}

/// Bounded per-file byte-snapshot undo stack for working-tree block edits (20 steps / 16 MiB).
#[derive(Debug, Default)]
pub struct BlockUndoStack {
    stacks: HashMap<String, VecDeque<UndoEntry>>,
    order: VecDeque<(u64, String)>,
    next_id: u64,
    total_bytes: usize,
}

impl BlockUndoStack {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pushes a pre-edit byte snapshot for `path`, evicting oldest snapshots beyond 20 steps or 16 MiB.
    pub fn push(&mut self, path: impl Into<String>, snapshot: Vec<u8>) {
        let key = path.into();
        if snapshot.len() > MAX_BLOCK_UNDO_BYTES {
            return;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.total_bytes = self.total_bytes.saturating_add(snapshot.len());
        let deque = self.stacks.entry(key.clone()).or_default();
        deque.push_back(UndoEntry {
            id,
            bytes: snapshot,
        });
        self.order.push_back((id, key));

        while deque.len() > MAX_BLOCK_UNDO_STEPS {
            if let Some(old) = deque.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(old.bytes.len());
            }
        }
        while self.total_bytes > MAX_BLOCK_UNDO_BYTES {
            let Some((oldest_id, oldest_key)) = self.order.pop_front() else {
                break;
            };
            if let Some(d) = self.stacks.get_mut(&oldest_key)
                && d.front().is_some_and(|entry| entry.id == oldest_id)
                && let Some(old) = d.pop_front()
            {
                self.total_bytes = self.total_bytes.saturating_sub(old.bytes.len());
                if d.is_empty() {
                    self.stacks.remove(&oldest_key);
                }
            }
        }
        self.maybe_compact_order();
    }

    /// Pops the most recent byte snapshot for `path`, if any.
    pub fn pop(&mut self, path: &str) -> Option<Vec<u8>> {
        let d = self.stacks.get_mut(path)?;
        let snap = d.pop_back()?;
        self.total_bytes = self.total_bytes.saturating_sub(snap.bytes.len());
        if d.is_empty() {
            self.stacks.remove(path);
        }
        self.maybe_compact_order();
        Some(snap.bytes)
    }

    pub fn can_undo(&self, path: &str) -> bool {
        self.stacks.get(path).is_some_and(|d| !d.is_empty())
    }

    pub fn depth(&self, path: &str) -> usize {
        self.stacks.get(path).map_or(0, VecDeque::len)
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn clear(&mut self, path: &str) {
        if let Some(d) = self.stacks.remove(path) {
            for snap in d {
                self.total_bytes = self.total_bytes.saturating_sub(snap.bytes.len());
            }
            self.order.retain(|(_, k)| k != path);
        }
    }

    fn maybe_compact_order(&mut self) {
        let live_count: usize = self.stacks.values().map(VecDeque::len).sum();
        if self.order.len() > 256 && self.order.len() > live_count.saturating_mul(4) {
            self.order.retain(|(id, key)| {
                self.stacks
                    .get(key)
                    .is_some_and(|d| d.iter().any(|entry| entry.id == *id))
            });
        }
    }
}

/// Splits raw bytes into line slices preserving exact line terminators (`\r\n`, `\n`, or none on EOF).
fn split_lines_exact(bytes: &[u8]) -> Vec<&[u8]> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut start = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            lines.push(&bytes[start..=idx]);
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        lines.push(&bytes[start..]);
    }
    lines
}

fn strip_eol(line: &[u8]) -> &[u8] {
    if let Some(s) = line.strip_suffix(b"\r\n") {
        s
    } else if let Some(s) = line.strip_suffix(b"\n") {
        s
    } else {
        line
    }
}

fn detect_file_eol(file_lines: &[Vec<u8>], fallback_lines: &[Vec<u8>]) -> &'static [u8] {
    let mut crlf_count = 0usize;
    let mut lf_count = 0usize;
    for line in file_lines {
        if line.ends_with(b"\r\n") {
            crlf_count += 1;
        } else if line.ends_with(b"\n") {
            lf_count += 1;
        }
    }
    if crlf_count > 0 || lf_count > 0 {
        return if crlf_count >= lf_count {
            b"\r\n"
        } else {
            b"\n"
        };
    }
    if fallback_lines.iter().any(|l| l.ends_with(b"\r\n")) {
        b"\r\n"
    } else {
        b"\n"
    }
}

fn normalize_line_eol(line: &[u8], target_eol: &[u8]) -> Vec<u8> {
    if line.ends_with(b"\n") {
        let body = strip_eol(line);
        let mut out = Vec::with_capacity(body.len() + target_eol.len());
        out.extend_from_slice(body);
        out.extend_from_slice(target_eol);
        out
    } else {
        line.to_vec()
    }
}

fn verify_hunk_context(
    file_lines: &[Vec<u8>],
    hunk_lines: &[crate::staging::RawPatchLine],
    hunk_new_start_idx: usize,
) -> CoreResult<()> {
    let mut check_idx = hunk_new_start_idx;
    for line in hunk_lines {
        match line.kind {
            RawPatchLineKind::Context => {
                let Some(actual) = file_lines.get(check_idx) else {
                    return Err(CoreError::StaleOwnership {
                        expected: (check_idx + 1) as u64,
                        actual: file_lines.len() as u64,
                    });
                };
                let expected = line.raw_bytes.strip_prefix(b" ").unwrap_or(&line.raw_bytes);
                if strip_eol(actual) != strip_eol(expected) {
                    return Err(CoreError::StaleOwnership {
                        expected: (check_idx + 1) as u64,
                        actual: 0,
                    });
                }
                check_idx += 1;
            }
            RawPatchLineKind::Added => {
                check_idx += 1;
            }
            RawPatchLineKind::Removed | RawPatchLineKind::NoNewline => {}
        }
    }
    Ok(())
}

/// Applies a single diff change block (`Replace` or `Append`) directly onto `postimage_bytes`
/// with strict postimage byte verification, preserving CRLF/LF and EOF newline semantics.
pub fn apply_block_to_bytes(
    postimage_bytes: &[u8],
    patch: &RawFilePatch,
    hunk_index: usize,
    block_index: usize,
    mode: BlockApplyMode,
) -> CoreResult<Vec<u8>> {
    let hunk = patch
        .hunks
        .get(hunk_index)
        .ok_or_else(|| CoreError::invalid_input(format!("hunk index {hunk_index} out of range")))?;
    let block = hunk.blocks.get(block_index).ok_or_else(|| {
        CoreError::invalid_input(format!("block index {block_index} out of range"))
    })?;

    let mut file_lines: Vec<Vec<u8>> = split_lines_exact(postimage_bytes)
        .into_iter()
        .map(<[u8]>::to_vec)
        .collect();

    // Unified diff convention: when `new_count == 0` (pure deletion hunk with zero context lines),
    // `new_start` is the 1-based line preceding the deletion (or 0 for start-of-file), which equals
    // the exact 0-based insertion index in `file_lines`. Otherwise `new_start` is 1-based.
    let hunk_new_start_idx = if hunk.new_count == 0 {
        hunk.new_start
    } else {
        hunk.new_start.saturating_sub(1)
    };

    // Compute exact 0-based postimage line offset where `block` begins inside `file_lines`.
    let mut new_line_idx = hunk_new_start_idx;
    for line in &hunk.lines[..block.start_line] {
        if matches!(
            line.kind,
            RawPatchLineKind::Context | RawPatchLineKind::Added
        ) {
            new_line_idx += 1;
        }
    }

    let mut old_block_lines: Vec<Vec<u8>> = Vec::new();
    let mut new_block_lines: Vec<Vec<u8>> = Vec::new();
    let mut prev_kind: Option<RawPatchLineKind> = None;

    for line in &hunk.lines[block.start_line..block.end_line_exclusive] {
        match line.kind {
            RawPatchLineKind::Removed => {
                old_block_lines.push(line.raw_bytes.get(1..).unwrap_or_default().to_vec());
                prev_kind = Some(RawPatchLineKind::Removed);
            }
            RawPatchLineKind::Added => {
                new_block_lines.push(line.raw_bytes.get(1..).unwrap_or_default().to_vec());
                prev_kind = Some(RawPatchLineKind::Added);
            }
            RawPatchLineKind::NoNewline => {
                // Trim trailing `\r\n` or `\n` on the preceding line if patch says `\ No newline`.
                match prev_kind {
                    Some(RawPatchLineKind::Removed) => {
                        if let Some(last) = old_block_lines.last_mut() {
                            *last = strip_eol(last).to_vec();
                        }
                    }
                    Some(RawPatchLineKind::Added) => {
                        if let Some(last) = new_block_lines.last_mut() {
                            *last = strip_eol(last).to_vec();
                        }
                    }
                    _ => {}
                }
            }
            RawPatchLineKind::Context => {}
        }
    }

    // Strict postimage verification: confirm every context line in the hunk matches `file_lines`
    // (essential for pure-deletion blocks where `new_block_lines` is empty, and guards against
    // shifted/drifted postimages in general).
    verify_hunk_context(&file_lines, &hunk.lines, hunk_new_start_idx)?;

    // Confirm the file still contains the exact expected `+` lines at `new_line_idx` before splicing.
    let end_idx = new_line_idx + new_block_lines.len();
    if end_idx > file_lines.len() {
        return Err(CoreError::StaleOwnership {
            expected: end_idx as u64,
            actual: file_lines.len() as u64,
        });
    }
    for (i, expected) in new_block_lines.iter().enumerate() {
        if strip_eol(&file_lines[new_line_idx + i]) != strip_eol(expected) {
            return Err(CoreError::StaleOwnership {
                expected: (new_line_idx + i + 1) as u64,
                actual: 0,
            });
        }
    }

    // Preserve the working-tree file's dominant EOL style (prevents mixed LF/CRLF under
    // `core.autocrlf=true` where Git diff emits LF `-` lines for CRLF working-tree files).
    let file_eol = detect_file_eol(&file_lines, &old_block_lines);
    let normalized_old_lines: Vec<Vec<u8>> = old_block_lines
        .iter()
        .map(|l| normalize_line_eol(l, file_eol))
        .collect();

    let replacement: Vec<Vec<u8>> = match mode {
        BlockApplyMode::Replace => normalized_old_lines,
        BlockApplyMode::Append => {
            let mut combined = file_lines[new_line_idx..end_idx].to_vec();
            // Ensure the last kept line terminates with a newline if we're appending below it.
            if let Some(last) = combined.last_mut()
                && !normalized_old_lines.is_empty()
                && !last.ends_with(b"\n")
            {
                last.extend_from_slice(file_eol);
            }
            combined.extend(normalized_old_lines);
            combined
        }
    };

    file_lines.splice(new_line_idx..end_idx, replacement);

    let total_cap: usize = file_lines.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total_cap);
    for l in file_lines {
        out.extend_from_slice(&l);
    }
    Ok(out)
}

fn unique_atomic_temp_path(target: &Path) -> PathBuf {
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("worktree-file");
    target.with_file_name(format!(".{file_name}.gitrust.{pid}.{seq}.tmp"))
}

/// Atomically writes `bytes` to `target` via same-directory unique temp file + `sync_all()` +
/// retry-backed rename, preserving existing file permissions best-effort.
fn write_file_atomic(target: &Path, bytes: &[u8], context: &str) -> CoreResult<()> {
    let existing_permissions = std::fs::metadata(target).ok().map(|m| m.permissions());

    let (tmp_path, mut tmp_file) = {
        let mut created = None;
        let mut last_err = None;
        for _ in 0..8 {
            let candidate = unique_atomic_temp_path(target);
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => {
                    created = Some((candidate, file));
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    last_err = Some(err);
                }
                Err(err) => {
                    return Err(CoreError::io(context, err));
                }
            }
        }
        let Some(pair) = created else {
            let err = last_err.unwrap_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "exhausted unique temporary file names",
                )
            });
            return Err(CoreError::io(context, err));
        };
        pair
    };

    if let Some(perms) = existing_permissions {
        let _ = tmp_file.set_permissions(perms);
    }

    if let Err(err) = tmp_file.write_all(bytes).and_then(|()| tmp_file.sync_all()) {
        drop(tmp_file);
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::io(context, err));
    }

    // Close the handle before renaming so Windows never hits ERROR_SHARING_VIOLATION.
    drop(tmp_file);

    if let Err(err) = replace_file_atomic(&tmp_path, target) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::io(context, err));
    }
    Ok(())
}

/// Applies a working-tree change block (`Replace` discard or `Append`) safely on disk, returning
/// the exact pre-edit bytes so the caller can push them onto [`BlockUndoStack`].
pub fn apply_working_tree_block(
    repo_root: &Path,
    path: &str,
    hunk_index: usize,
    block_index: usize,
    mode: BlockApplyMode,
    expected_diff_fingerprint: Option<u64>,
) -> CoreResult<Vec<u8>> {
    with_repo_write_lock(repo_root, |dirs| {
        let full_path = resolve_nofollow_leaf(&dirs.worktree_root, path)?;
        let raw_diff = load_raw_file_patch(&dirs.worktree_root, path, false)?.ok_or_else(|| {
            CoreError::invalid_input(format!("no unstaged diff available for `{path}`"))
        })?;
        if let Some(exp) = expected_diff_fingerprint
            && raw_diff.diff_fingerprint != exp
        {
            return Err(CoreError::StaleOwnership {
                expected: exp,
                actual: raw_diff.diff_fingerprint,
            });
        }

        let original_bytes =
            std::fs::read(&full_path).map_err(|e| CoreError::io("reading working-tree file", e))?;
        let updated_bytes =
            apply_block_to_bytes(&original_bytes, &raw_diff, hunk_index, block_index, mode)?;
        write_file_atomic(
            &full_path,
            &updated_bytes,
            "writing updated working-tree file",
        )?;
        Ok(original_bytes)
    })
}

/// Restores a previously saved byte snapshot from [`BlockUndoStack`] back to the working-tree file.
pub fn restore_working_tree_bytes(repo_root: &Path, path: &str, bytes: &[u8]) -> CoreResult<()> {
    with_repo_write_lock(repo_root, |dirs| {
        let full_path = resolve_nofollow_leaf(&dirs.worktree_root, path)?;
        write_file_atomic(
            &full_path,
            bytes,
            "restoring undo snapshot to working-tree file",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::staging::parse_raw_file_patch;

    #[test]
    fn replace_and_append_preserve_crlf_verify_postimage_and_bound_undo_stack() {
        let patch_raw = b"\
diff --git a/demo.txt b/demo.txt\n\
--- a/demo.txt\n\
+++ b/demo.txt\n\
@@ -1,3 +1,3 @@\n\
 alpha\r\n\
-old_beta\r\n\
+new_beta\r\n\
 gamma\r\n";
        let patch = parse_raw_file_patch(patch_raw).expect("parse patch");
        let postimage = b"alpha\r\nnew_beta\r\ngamma\r\n";

        let replaced = apply_block_to_bytes(postimage, &patch, 0, 0, BlockApplyMode::Replace)
            .expect("replace");
        assert_eq!(replaced, b"alpha\r\nold_beta\r\ngamma\r\n");

        let appended =
            apply_block_to_bytes(postimage, &patch, 0, 0, BlockApplyMode::Append).expect("append");
        assert_eq!(appended, b"alpha\r\nnew_beta\r\nold_beta\r\ngamma\r\n");

        // Stale postimage mismatch must fail cleanly.
        let stale = b"alpha\r\nDIFFERENT\r\ngamma\r\n";
        assert!(apply_block_to_bytes(stale, &patch, 0, 0, BlockApplyMode::Replace).is_err());

        // Undo stack respects 20-step cap and restores LIFO snapshots.
        let mut stack = BlockUndoStack::new();
        for i in 0..25u8 {
            stack.push("demo.txt", vec![i; 64]);
        }
        assert_eq!(stack.depth("demo.txt"), MAX_BLOCK_UNDO_STEPS);
        assert_eq!(stack.pop("demo.txt").unwrap()[0], 24);
    }

    #[test]
    fn block_undo_stack_evicts_strictly_oldest_live_entry_without_phantom_keys() {
        let mut stack = BlockUndoStack::new();
        let chunk = 5 * 1024 * 1024; // 5 MiB

        // Push & pop/clear `a.txt` to create what used to leave phantom keys in `order`.
        stack.push("a.txt", vec![1; 1024]);
        let _ = stack.pop("a.txt");
        stack.push("a.txt", vec![2; 1024]);
        stack.clear("a.txt");

        // Now push `b.txt` (oldest live), `c.txt`, then a newer `a.txt`, then `d.txt` to exceed 16 MiB.
        stack.push("b.txt", vec![10; chunk]); // 5 MiB (oldest live)
        stack.push("c.txt", vec![20; chunk]); // 10 MiB
        stack.push("a.txt", vec![30; chunk]); // 15 MiB (newer than b.txt & c.txt!)
        stack.push("d.txt", vec![40; chunk]); // 20 MiB -> must evict `b.txt`, NOT newer `a.txt`!

        assert!(
            !stack.can_undo("b.txt"),
            "oldest live snapshot b.txt must be evicted"
        );
        assert!(
            stack.can_undo("a.txt"),
            "newer snapshot a.txt must NOT be evicted by phantom keys"
        );
        assert!(stack.can_undo("c.txt"));
        assert!(stack.can_undo("d.txt"));
        assert_eq!(stack.total_bytes(), 3 * chunk);
        assert_eq!(stack.pop("a.txt").unwrap()[0], 30);
    }

    #[test]
    fn pure_deletion_verifies_context_fixes_zero_new_count_and_preserves_crlf() {
        // 1. Pure deletion with context: stale surrounding context must be rejected.
        let patch_with_ctx = concat!(
            "diff --git a/demo.txt b/demo.txt\n",
            "--- a/demo.txt\n",
            "+++ b/demo.txt\n",
            "@@ -1,4 +1,3 @@\n",
            " alpha\n",
            "-removed_line\n",
            " gamma\n",
            " delta\n",
        )
        .as_bytes();
        let parsed_ctx = parse_raw_file_patch(patch_with_ctx).expect("parse ctx patch");
        let stale_post = b"CHANGED_ALPHA\ngamma\ndelta\n";
        assert!(
            apply_block_to_bytes(stale_post, &parsed_ctx, 0, 0, BlockApplyMode::Replace).is_err(),
            "pure deletion must verify surrounding context lines"
        );

        // 2. Under `core.autocrlf=true`, diff `-` lines may use LF while disk file uses CRLF.
        let crlf_post = b"alpha\r\ngamma\r\ndelta\r\n";
        let restored = apply_block_to_bytes(crlf_post, &parsed_ctx, 0, 0, BlockApplyMode::Replace)
            .expect("apply pure deletion preserving CRLF");
        assert_eq!(restored, b"alpha\r\nremoved_line\r\ngamma\r\ndelta\r\n");

        // 3. Zero-context pure deletion (`new_count == 0`, `new_start == 2`) must insert AFTER line 2.
        let zero_ctx_patch = concat!(
            "diff --git a/demo.txt b/demo.txt\n",
            "--- a/demo.txt\n",
            "+++ b/demo.txt\n",
            "@@ -3,1 +2,0 @@\n",
            "-line3\n",
        )
        .as_bytes();
        let parsed_zero = parse_raw_file_patch(zero_ctx_patch).expect("parse zero-ctx patch");
        let post_zero = b"line1\nline2\nline4\n";
        let restored_zero =
            apply_block_to_bytes(post_zero, &parsed_zero, 0, 0, BlockApplyMode::Replace)
                .expect("apply zero-context deletion");
        assert_eq!(restored_zero, b"line1\nline2\nline3\nline4\n");
    }
}
