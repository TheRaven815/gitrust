//! Byte-exact change-block working-tree application (`Replace` revert and `Append` side-by-side
//! merge) with postimage byte verification and a bounded per-file Undo stack (20 steps / 16 MiB).

use std::collections::{HashMap, VecDeque};
use std::path::Path;

use crate::error::{CoreError, CoreResult};
use crate::platform::resolve_nofollow_leaf;
use crate::runtime::repo_write_lock;
use crate::staging::{RawFilePatch, RawPatchLineKind, load_raw_file_patch};
use crate::worktree::resolve_git_dirs;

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

/// Bounded per-file byte-snapshot undo stack for working-tree block edits (20 steps / 16 MiB).
#[derive(Debug, Default)]
pub struct BlockUndoStack {
    stacks: HashMap<String, VecDeque<Vec<u8>>>,
    order: VecDeque<String>,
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
        self.total_bytes = self.total_bytes.saturating_add(snapshot.len());
        let deque = self.stacks.entry(key.clone()).or_default();
        deque.push_back(snapshot);
        self.order.push_back(key.clone());

        while deque.len() > MAX_BLOCK_UNDO_STEPS {
            if let Some(old) = deque.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(old.len());
            }
        }
        while self.total_bytes > MAX_BLOCK_UNDO_BYTES {
            let Some(oldest_key) = self.order.pop_front() else {
                break;
            };
            if let Some(d) = self.stacks.get_mut(&oldest_key)
                && let Some(old) = d.pop_front()
            {
                self.total_bytes = self.total_bytes.saturating_sub(old.len());
                if d.is_empty() {
                    self.stacks.remove(&oldest_key);
                }
            }
        }
    }

    /// Pops the most recent byte snapshot for `path`, if any.
    pub fn pop(&mut self, path: &str) -> Option<Vec<u8>> {
        let d = self.stacks.get_mut(path)?;
        let snap = d.pop_back()?;
        self.total_bytes = self.total_bytes.saturating_sub(snap.len());
        if d.is_empty() {
            self.stacks.remove(path);
        }
        Some(snap)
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
                self.total_bytes = self.total_bytes.saturating_sub(snap.len());
            }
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

    // Compute exact 0-based postimage line offset where `block` begins inside `file_lines`.
    let mut new_line_idx = hunk.new_start.saturating_sub(1);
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
                old_block_lines.push(line.raw_bytes[1..].to_vec());
                prev_kind = Some(RawPatchLineKind::Removed);
            }
            RawPatchLineKind::Added => {
                new_block_lines.push(line.raw_bytes[1..].to_vec());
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

    // Strict postimage byte verification: confirm the file still contains the exact expected
    // `+` lines at `new_line_idx` before splicing.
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

    let replacement: Vec<Vec<u8>> = match mode {
        BlockApplyMode::Replace => old_block_lines,
        BlockApplyMode::Append => {
            let mut combined = file_lines[new_line_idx..end_idx].to_vec();
            // Ensure the last kept line terminates with a newline if we're appending below it.
            if let Some(last) = combined.last_mut()
                && !old_block_lines.is_empty()
                && !last.ends_with(b"\n")
            {
                let eol: &[u8] = if old_block_lines[0].ends_with(b"\r\n") {
                    b"\r\n"
                } else {
                    b"\n"
                };
                last.extend_from_slice(eol);
            }
            combined.extend(old_block_lines);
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
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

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
    std::fs::write(&full_path, &updated_bytes)
        .map_err(|e| CoreError::io("writing updated working-tree file", e))?;
    Ok(original_bytes)
}

/// Restores a previously saved byte snapshot from [`BlockUndoStack`] back to the working-tree file.
pub fn restore_working_tree_bytes(repo_root: &Path, path: &str, bytes: &[u8]) -> CoreResult<()> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let full_path = resolve_nofollow_leaf(&dirs.worktree_root, path)?;
    std::fs::write(&full_path, bytes)
        .map_err(|e| CoreError::io("restoring undo snapshot to working-tree file", e))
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
}
