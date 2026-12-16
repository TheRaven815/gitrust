//! Pure-Rust text editing engine backing `TextField`: supports single-line and multi-line modes,
//! UTF-8 ↔ UTF-16 offset translation for OS IME composition (`marked_range`), undo/redo history,
//! selection ranges, word-wise navigation, and clipboard cut/copy/paste operations.

use std::collections::VecDeque;
use std::ops::Range;
use std::time::{Duration, Instant};

const MAX_UNDO_HISTORY: usize = 100;
const MAX_UNDO_BYTES: usize = 4 * 1024 * 1024;
const UNDO_COALESCE_WINDOW: Duration = Duration::from_millis(450);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Insert,
    Delete,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EditSnapshot {
    text: String,
    selection: Range<usize>,
    cursor_at_start: bool,
}

/// Complete state of a single-line or multi-line text field.
#[derive(Debug, Clone)]
pub struct TextBuffer {
    undo_byte_limit: usize,
    text: String,
    /// Selected byte range (`start <= end`, always on UTF-8 char boundaries).
    selection: Range<usize>,
    /// True when selection was dragged/extended backward (caret sits at `selection.start`).
    cursor_at_start: bool,
    /// Active IME marked (composing) UTF-8 byte range, if any.
    marked_range: Option<Range<usize>>,
    multiline: bool,
    undo_stack: VecDeque<EditSnapshot>,
    redo_stack: Vec<EditSnapshot>,
    undo_bytes: usize,
    last_edit_at: Option<Instant>,
    last_edit_kind: Option<EditKind>,
    /// Sticky column (in chars) preserved across consecutive vertical cursor moves.
    preferred_col: Option<usize>,
}

impl TextBuffer {
    /// Creates an empty text buffer in single-line or multi-line mode.
    pub fn new(multiline: bool) -> Self {
        Self {
            undo_byte_limit: MAX_UNDO_BYTES,
            text: String::new(),
            selection: 0..0,
            cursor_at_start: false,
            marked_range: None,
            multiline,
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            undo_bytes: 0,
            last_edit_at: None,
            last_edit_kind: None,
            preferred_col: None,
        }
    }

    #[cfg(feature = "gui")]
    pub(crate) fn set_code_undo_budget(&mut self) {
        self.undo_byte_limit = 24 * 1024 * 1024;
    }

    /// Creates a buffer initialized with `initial` text and caret at the end.
    pub fn with_text(initial: impl Into<String>, multiline: bool) -> Self {
        let mut text = initial.into();
        if !multiline {
            text = sanitize_single_line(&text);
        }
        let end = text.len();
        Self {
            undo_byte_limit: MAX_UNDO_BYTES,
            text,
            selection: end..end,
            cursor_at_start: false,
            marked_range: None,
            multiline,
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            undo_bytes: 0,
            last_edit_at: None,
            last_edit_kind: None,
            preferred_col: None,
        }
    }

    pub fn is_multiline(&self) -> bool {
        self.multiline
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn selection_utf8(&self) -> Range<usize> {
        self.selection.clone()
    }

    pub fn cursor_at_start(&self) -> bool {
        self.cursor_at_start
    }

    pub fn cursor_utf8(&self) -> usize {
        if self.cursor_at_start {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    pub fn marked_range_utf8(&self) -> Option<Range<usize>> {
        self.marked_range.clone()
    }

    /// Returns `true` while an OS IME composition session is active.
    pub fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection.clone()]
    }

    /// Moves the caret to `offset` (clamped to a valid UTF-8 boundary), optionally extending selection.
    pub fn set_cursor_utf8(&mut self, offset: usize, extend_selection: bool) {
        self.move_cursor_to(offset, extend_selection);
    }

    /// Sets the selected byte range directly (clamped to UTF-8 boundaries).
    pub fn set_selection_utf8(&mut self, range: Range<usize>, cursor_at_start: bool) {
        self.selection = self.clamp_utf8_range(range);
        self.cursor_at_start = cursor_at_start;
        self.preferred_col = None;
    }

    /// Returns the word byte range surrounding `offset` (for double-click selection).
    pub fn word_range_at(&self, offset: usize) -> Range<usize> {
        let pos = self.clamp_utf8_offset(offset);
        if self.text.is_empty() {
            return 0..0;
        }
        let probe = if pos == self.text.len() {
            self.prev_char_boundary(pos)
        } else {
            pos
        };
        let Some(ch) = self.text[probe..].chars().next() else {
            return pos..pos;
        };
        let class = char_word_class(ch);
        let mut start = probe;
        while start > 0 {
            let prev = self.prev_char_boundary(start);
            let prev_ch = self.text[prev..start].chars().next().unwrap_or(' ');
            if char_word_class(prev_ch) != class {
                break;
            }
            start = prev;
        }
        let mut end = probe + ch.len_utf8();
        while end < self.text.len() {
            let next_ch = self.text[end..].chars().next().unwrap_or(' ');
            if char_word_class(next_ch) != class {
                break;
            }
            end += next_ch.len_utf8();
        }
        start..end
    }

    /// Returns the full line byte range containing `offset` (for triple-click selection).
    pub fn line_range_at(&self, offset: usize) -> Range<usize> {
        let pos = self.clamp_utf8_offset(offset);
        let start = self.text[..pos].rfind('\n').map_or(0, |idx| idx + 1);
        let end = self.text[pos..]
            .find('\n')
            .map_or(self.text.len(), |rel| pos + rel);
        start..end
    }

    /// Replaces the full text programmatically (clears IME composition, records undo).
    pub fn set_text(&mut self, value: impl Into<String>) {
        let mut next = value.into();
        if !self.multiline {
            next = sanitize_single_line(&next);
        }
        if next == self.text {
            return;
        }
        self.push_undo(EditKind::Other);
        let end = next.len();
        self.text = next;
        self.selection = end..end;
        self.cursor_at_start = false;
        self.marked_range = None;
        self.preferred_col = None;
    }

    /// Selects the entire buffer.
    pub fn select_all(&mut self) {
        self.selection = 0..self.text.len();
        self.cursor_at_start = false;
        self.preferred_col = None;
    }

    /// Replaces either an explicit UTF-8 range, active IME marked range, or current selection.
    pub fn replace_utf8(&mut self, range: Option<Range<usize>>, new_text: &str) {
        let cleaned = if self.multiline {
            new_text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            sanitize_single_line(new_text)
        };

        let active_marked = self.marked_range.take();
        let replacing_marked = match (&range, &active_marked) {
            (None, Some(_)) => true,
            (Some(explicit), Some(marked)) => {
                self.clamp_utf8_range(explicit.clone()) == self.clamp_utf8_range(marked.clone())
            }
            _ => false,
        };
        let target = range
            .or(active_marked)
            .unwrap_or_else(|| self.selection.clone());
        let clamped = self.clamp_utf8_range(target);
        if clamped.is_empty() && cleaned.is_empty() {
            return;
        }

        let kind = if clamped.is_empty() && cleaned.chars().count() == 1 && cleaned != "\n" {
            EditKind::Insert
        } else if cleaned.is_empty() && self.text[clamped.clone()].chars().count() == 1 {
            EditKind::Delete
        } else {
            EditKind::Other
        };

        if replacing_marked {
            self.redo_stack.clear();
            self.last_edit_at = None;
            self.last_edit_kind = None;
        } else {
            self.push_undo(kind);
        }
        self.text.replace_range(clamped.clone(), &cleaned);
        let new_caret = clamped.start + cleaned.len();
        self.selection = new_caret..new_caret;
        self.cursor_at_start = false;
        self.marked_range = None;
        self.preferred_col = None;

        if replacing_marked
            && self
                .undo_stack
                .back()
                .is_some_and(|snap| snap.text == self.text)
            && let Some(removed) = self.undo_stack.pop_back()
        {
            self.undo_bytes = self.undo_bytes.saturating_sub(removed.text.len());
        }
    }

    /// IME composition update: replaces `range` (or marked/selection), marks the inserted text,
    /// and positions selection relative to the newly inserted text.
    pub fn replace_and_mark_utf16(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_utf16: Option<Range<usize>>,
    ) {
        let was_marked = self.marked_range.is_some();
        let cleaned = if self.multiline {
            new_text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            sanitize_single_line(new_text)
        };

        let target = range_utf16
            .map(|r| self.utf16_range_to_utf8(r))
            .or_else(|| self.marked_range.take())
            .unwrap_or_else(|| self.selection.clone());
        let clamped = self.clamp_utf8_range(target);

        if !was_marked && (!clamped.is_empty() || !cleaned.is_empty()) {
            self.push_undo(EditKind::Other);
        }

        self.text.replace_range(clamped.clone(), &cleaned);
        let marked_end = clamped.start + cleaned.len();
        if cleaned.is_empty() {
            self.marked_range = None;
            if was_marked
                && self
                    .undo_stack
                    .back()
                    .is_some_and(|snap| snap.text == self.text)
                && let Some(removed) = self.undo_stack.pop_back()
            {
                self.undo_bytes = self.undo_bytes.saturating_sub(removed.text.len());
            }
        } else {
            self.marked_range = Some(clamped.start..marked_end);
        }

        if let Some(rel_utf16) = new_selected_utf16 {
            let rel_start = utf16_offset_to_utf8(&cleaned, rel_utf16.start);
            let rel_end = utf16_offset_to_utf8(&cleaned, rel_utf16.end);
            let start = clamped.start + rel_start;
            let end = clamped.start + rel_end;
            self.selection = start.min(end)..start.max(end);
            self.cursor_at_start = rel_start > rel_end;
        } else {
            self.selection = marked_end..marked_end;
            self.cursor_at_start = false;
        }
        self.preferred_col = None;
    }

    pub fn unmark_text(&mut self) {
        self.marked_range = None;
    }

    pub fn backspace(&mut self, by_word: bool) {
        if !self.selection.is_empty() {
            self.replace_utf8(None, "");
            return;
        }
        let cursor = self.cursor_utf8();
        if cursor == 0 {
            return;
        }
        let prev = if by_word {
            self.prev_word_boundary(cursor)
        } else {
            self.prev_char_boundary(cursor)
        };
        self.replace_utf8(Some(prev..cursor), "");
    }

    pub fn delete_forward(&mut self, by_word: bool) {
        if !self.selection.is_empty() {
            self.replace_utf8(None, "");
            return;
        }
        let cursor = self.cursor_utf8();
        if cursor >= self.text.len() {
            return;
        }
        let next = if by_word {
            self.next_word_boundary(cursor)
        } else {
            self.next_char_boundary(cursor)
        };
        self.replace_utf8(Some(cursor..next), "");
    }

    pub fn move_left(&mut self, extend_selection: bool, by_word: bool) {
        if !extend_selection && !self.selection.is_empty() {
            let pos = self.selection.start;
            self.selection = pos..pos;
            self.cursor_at_start = false;
            self.preferred_col = None;
            return;
        }
        let cursor = self.cursor_utf8();
        let target = if by_word {
            self.prev_word_boundary(cursor)
        } else {
            self.prev_char_boundary(cursor)
        };
        self.move_cursor_to(target, extend_selection);
    }

    pub fn move_right(&mut self, extend_selection: bool, by_word: bool) {
        if !extend_selection && !self.selection.is_empty() {
            let pos = self.selection.end;
            self.selection = pos..pos;
            self.cursor_at_start = false;
            self.preferred_col = None;
            return;
        }
        let cursor = self.cursor_utf8();
        let target = if by_word {
            self.next_word_boundary(cursor)
        } else {
            self.next_char_boundary(cursor)
        };
        self.move_cursor_to(target, extend_selection);
    }

    pub fn move_home(&mut self, extend_selection: bool) {
        let cursor = self.cursor_utf8();
        let line_start = self.text[..cursor].rfind('\n').map_or(0, |idx| idx + 1);
        self.move_cursor_to(line_start, extend_selection);
    }

    pub fn move_end(&mut self, extend_selection: bool) {
        let cursor = self.cursor_utf8();
        let line_end = self.text[cursor..]
            .find('\n')
            .map_or(self.text.len(), |rel| cursor + rel);
        self.move_cursor_to(line_end, extend_selection);
    }

    /// Moves caret up/down by `delta_lines` in multi-line mode using local line scanning and a
    /// sticky preferred column (no full-buffer newline scan).
    pub fn move_vertical(&mut self, delta_lines: isize, extend_selection: bool) {
        if !self.multiline {
            if delta_lines < 0 {
                self.move_home(extend_selection);
            } else {
                self.move_end(extend_selection);
            }
            return;
        }
        if delta_lines == 0 {
            return;
        }

        let cursor = self.cursor_utf8();
        let mut line_start = self.text[..cursor].rfind('\n').map_or(0, |idx| idx + 1);
        let mut line_end = self.text[cursor..]
            .find('\n')
            .map_or(self.text.len(), |rel| cursor + rel);

        let col_chars = self
            .preferred_col
            .unwrap_or_else(|| self.text[line_start..cursor].chars().count());

        if delta_lines < 0 {
            for _ in 0..delta_lines.unsigned_abs() {
                if line_start == 0 {
                    break;
                }
                line_end = line_start - 1;
                line_start = self.text[..line_end].rfind('\n').map_or(0, |idx| idx + 1);
            }
        } else {
            for _ in 0..(delta_lines as usize) {
                if line_end >= self.text.len() {
                    break;
                }
                line_start = line_end + 1;
                line_end = self.text[line_start..]
                    .find('\n')
                    .map_or(self.text.len(), |rel| line_start + rel);
            }
        }

        let line_slice = &self.text[line_start..line_end];
        let mut target_offset = line_start;
        for (idx, ch) in line_slice.chars().enumerate() {
            if idx >= col_chars {
                break;
            }
            target_offset += ch.len_utf8();
        }
        self.move_cursor_to(target_offset, extend_selection);
        self.preferred_col = Some(col_chars);
    }

    /// Cuts current selection (returns cut string if non-empty).
    pub fn cut(&mut self) -> Option<String> {
        if self.selection.is_empty() {
            return None;
        }
        let cut_text = self.selected_text().to_string();
        self.replace_utf8(None, "");
        Some(cut_text)
    }

    /// Undoes the last edit snapshot. Returns `true` if state changed.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop_back() else {
            return false;
        };
        self.undo_bytes = self.undo_bytes.saturating_sub(prev.text.len());
        self.redo_stack.push(self.snapshot());
        self.text = prev.text;
        self.selection = prev.selection;
        self.cursor_at_start = prev.cursor_at_start;
        self.marked_range = None;
        self.last_edit_at = None;
        self.last_edit_kind = None;
        self.preferred_col = None;
        true
    }

    /// Redoes a previously undone edit snapshot. Returns `true` if state changed.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let snap = self.snapshot();
        self.undo_bytes = self.undo_bytes.saturating_add(snap.text.len());
        self.undo_stack.push_back(snap);
        self.trim_undo_stack();
        self.text = next.text;
        self.selection = next.selection;
        self.cursor_at_start = next.cursor_at_start;
        self.marked_range = None;
        self.last_edit_at = None;
        self.last_edit_kind = None;
        self.preferred_col = None;
        true
    }

    /// Converts a UTF-8 byte offset in `self.text` into a UTF-16 code unit offset (for GPUI IME).
    pub fn utf8_to_utf16(&self, offset: usize) -> usize {
        let clamped = self.clamp_utf8_offset(offset);
        self.text[..clamped].encode_utf16().count()
    }

    /// Converts a UTF-16 code unit offset in `self.text` into a UTF-8 byte offset (for GPUI IME).
    pub fn utf16_to_utf8(&self, offset_utf16: usize) -> usize {
        utf16_offset_to_utf8(&self.text, offset_utf16)
    }

    pub fn utf8_range_to_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.utf8_to_utf16(range.start)..self.utf8_to_utf16(range.end)
    }

    pub fn utf16_range_to_utf8(&self, range: Range<usize>) -> Range<usize> {
        self.utf16_to_utf8(range.start)..self.utf16_to_utf8(range.end)
    }

    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            text: self.text.clone(),
            selection: self.selection.clone(),
            cursor_at_start: self.cursor_at_start,
        }
    }

    fn push_undo(&mut self, kind: EditKind) {
        let now = Instant::now();
        let coalesce = kind != EditKind::Other
            && self.last_edit_kind == Some(kind)
            && self
                .last_edit_at
                .is_some_and(|at| now.saturating_duration_since(at) <= UNDO_COALESCE_WINDOW)
            && !self.undo_stack.is_empty();
        self.last_edit_at = Some(now);
        self.last_edit_kind = Some(kind);
        self.redo_stack.clear();
        if coalesce {
            return;
        }
        let snap = self.snapshot();
        self.undo_bytes = self.undo_bytes.saturating_add(snap.text.len());
        self.undo_stack.push_back(snap);
        self.trim_undo_stack();
    }

    fn trim_undo_stack(&mut self) {
        while self.undo_stack.len() > MAX_UNDO_HISTORY
            || (self.undo_stack.len() > 1 && self.undo_bytes > self.undo_byte_limit)
        {
            if let Some(removed) = self.undo_stack.pop_front() {
                self.undo_bytes = self.undo_bytes.saturating_sub(removed.text.len());
            }
        }
    }

    fn move_cursor_to(&mut self, target: usize, extend_selection: bool) {
        self.preferred_col = None;
        let target = self.clamp_utf8_offset(target);
        if !extend_selection {
            self.selection = target..target;
            self.cursor_at_start = false;
            return;
        }
        let anchor = if self.cursor_at_start {
            self.selection.end
        } else {
            self.selection.start
        };
        if target < anchor {
            self.selection = target..anchor;
            self.cursor_at_start = true;
        } else {
            self.selection = anchor..target;
            self.cursor_at_start = false;
        }
    }

    fn clamp_utf8_offset(&self, offset: usize) -> usize {
        let mut idx = offset.min(self.text.len());
        while idx > 0 && !self.text.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn clamp_utf8_range(&self, range: Range<usize>) -> Range<usize> {
        let start = self.clamp_utf8_offset(range.start);
        let end = self.clamp_utf8_offset(range.end);
        start.min(end)..start.max(end)
    }

    fn prev_char_boundary(&self, offset: usize) -> usize {
        self.text[..offset]
            .char_indices()
            .next_back()
            .map_or(0, |(idx, _)| idx)
    }

    fn next_char_boundary(&self, offset: usize) -> usize {
        let Some(ch) = self.text[offset..].chars().next() else {
            return self.text.len();
        };
        offset + ch.len_utf8()
    }

    fn prev_word_boundary(&self, offset: usize) -> usize {
        let mut idx = offset;
        while idx > 0 {
            let prev = self.prev_char_boundary(idx);
            let ch = self.text[prev..idx].chars().next().unwrap_or(' ');
            idx = prev;
            if !ch.is_whitespace() {
                break;
            }
        }
        while idx > 0 {
            let prev = self.prev_char_boundary(idx);
            let ch = self.text[prev..idx].chars().next().unwrap_or(' ');
            if ch.is_whitespace() || is_word_sep(ch) {
                break;
            }
            idx = prev;
        }
        idx
    }

    fn next_word_boundary(&self, offset: usize) -> usize {
        let mut idx = offset;
        while idx < self.text.len() {
            let ch = self.text[idx..].chars().next().unwrap_or(' ');
            idx += ch.len_utf8();
            if ch.is_whitespace() || is_word_sep(ch) {
                break;
            }
        }
        while idx < self.text.len() {
            let ch = self.text[idx..].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            idx += ch.len_utf8();
        }
        idx
    }
}

fn sanitize_single_line(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push(' ');
        } else if ch == '\n' {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

fn char_word_class(ch: char) -> u8 {
    if ch.is_whitespace() {
        0
    } else if is_word_sep(ch) {
        1
    } else {
        2
    }
}

fn is_word_sep(ch: char) -> bool {
    matches!(
        ch,
        '/' | '\\' | '-' | '_' | '.' | ':' | ',' | ';' | '(' | ')'
    )
}

fn utf16_offset_to_utf8(s: &str, utf16_offset: usize) -> usize {
    let mut u16_count = 0_usize;
    let mut u8_offset = 0_usize;
    for ch in s.chars() {
        let next_u16 = u16_count + ch.len_utf16();
        if next_u16 > utf16_offset {
            break;
        }
        u16_count = next_u16;
        u8_offset += ch.len_utf8();
    }
    u8_offset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_turkish_unicode_utf16_ime_and_undo_redo() {
        let mut buf = TextBuffer::new(false);
        buf.replace_utf8(None, "feat: Türkçe 🎉");
        assert_eq!(buf.text(), "feat: Türkçe 🎉");

        // Emoji 🎉 takes 2 UTF-16 code units (4 UTF-8 bytes), ü/ç take 1 UTF-16 unit (2 UTF-8 bytes).
        let end_u16 = buf.utf8_to_utf16(buf.text().len());
        assert_eq!(buf.utf16_to_utf8(end_u16), buf.text().len());

        // IME composition at end.
        buf.replace_and_mark_utf16(None, "ğü", None);
        assert_eq!(buf.text(), "feat: Türkçe 🎉ğü");
        assert!(buf.marked_range_utf8().is_some());

        // Commit IME composition by replacing marked range.
        buf.replace_utf8(None, "ş");
        assert_eq!(buf.text(), "feat: Türkçe 🎉ş");
        assert!(buf.marked_range_utf8().is_none());

        // Undo must skip intermediate preedit text ("ğü") and return to pre-composition text.
        assert!(buf.undo());
        assert_eq!(buf.text(), "feat: Türkçe 🎉");
        assert!(buf.redo());
        assert_eq!(buf.text(), "feat: Türkçe 🎉ş");
    }

    #[test]
    fn ime_commit_and_cancel_do_not_pollute_undo_stack() {
        let mut buf = TextBuffer::with_text("hello ", false);

        // Multi-step preedit followed by explicit-range commit.
        buf.replace_and_mark_utf16(None, "n", None);
        buf.replace_and_mark_utf16(None, "ni", None);
        let marked = buf.marked_range_utf8().expect("marked range");
        buf.replace_utf8(Some(marked), "你");
        assert_eq!(buf.text(), "hello 你");
        assert_eq!(buf.undo_stack.len(), 1);
        assert!(buf.undo());
        assert_eq!(buf.text(), "hello ");
        assert!(buf.redo());
        assert_eq!(buf.text(), "hello 你");

        // Cancelled IME composition should not leave a redundant no-op undo snapshot.
        buf.replace_and_mark_utf16(None, "hao", None);
        assert_eq!(buf.text(), "hello 你hao");
        buf.replace_utf8(None, "");
        assert_eq!(buf.text(), "hello 你");
        assert!(buf.undo());
        assert_eq!(buf.text(), "hello ");
    }

    #[test]
    fn supports_selection_cut_and_multiline_vertical_movement() {
        let mut buf = TextBuffer::with_text("line one\nline two\nline three", true);
        buf.move_home(false);
        buf.move_vertical(-1, false);
        assert_eq!(buf.cursor_utf8(), "line one\n".len());

        buf.move_right(true, true);
        assert_eq!(buf.selected_text(), "line ");
        let cut = buf.cut().expect("cut selection");
        assert_eq!(cut, "line ");
        assert_eq!(buf.text(), "line one\ntwo\nline three");
    }

    #[test]
    fn single_line_strips_newlines() {
        let mut buf = TextBuffer::new(false);
        buf.replace_utf8(None, "hello\r\nworld\nfoo\rbar");
        assert_eq!(buf.text(), "hello world foo bar");
    }

    #[test]
    fn coalesces_rapid_typing_enforces_4mib_cap_and_finds_word_and_line_ranges() {
        let mut buf = TextBuffer::new(true);
        for ch in ["h", "e", "l", "l", "o"] {
            buf.replace_utf8(None, ch);
        }
        // Rapid single-char inserts within 450ms coalesce into one undo step.
        assert_eq!(buf.undo_stack.len(), 1);
        assert!(buf.undo());
        assert_eq!(buf.text(), "");
        assert!(buf.redo());
        assert_eq!(buf.text(), "hello");

        buf.replace_utf8(None, " world\nsecond line");
        assert_eq!(buf.word_range_at(2), 0..5);
        assert_eq!(&buf.text()[buf.line_range_at(15)], "second line");

        // Enforce 4 MiB undo byte cap cleanly without unbounded memory growth.
        let big = "a".repeat(1_500_000);
        for i in 0..6 {
            buf.set_text(format!("{i}{big}"));
        }
        assert!(buf.undo_bytes <= MAX_UNDO_BYTES);
    }

    #[test]
    fn move_vertical_preserves_sticky_column_across_short_lines_and_resets_on_horizontal_move() {
        let mut buf = TextBuffer::with_text("0123456789\nhi\nabcdefghij", true);
        // Place caret at column 8 on line 0 (`"01234567|89"`).
        buf.set_cursor_utf8(8, false);
        assert_eq!(buf.cursor_utf8(), 8);

        // Move down onto short line `"hi"` -> clamps to end of `"hi"` (col 2).
        buf.move_vertical(1, false);
        assert_eq!(buf.cursor_utf8(), "0123456789\nhi".len());

        // Move down again onto `"abcdefghij"` -> restores sticky column 8 (`'i'`).
        buf.move_vertical(1, false);
        assert_eq!(buf.cursor_utf8(), "0123456789\nhi\nabcdefgh".len());

        // Horizontal movement resets sticky column (col 7 -> col 7 on line 0).
        buf.move_left(false, false);
        buf.move_vertical(-2, false);
        assert_eq!(buf.cursor_utf8(), 7);
    }
}
