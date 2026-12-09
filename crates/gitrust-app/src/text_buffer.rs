//! Pure-Rust text editing engine backing `TextField`: supports single-line and multi-line modes,
//! UTF-8 ↔ UTF-16 offset translation for OS IME composition (`marked_range`), undo/redo history,
//! selection ranges, word-wise navigation, and clipboard cut/copy/paste operations.

use std::ops::Range;

const MAX_UNDO_HISTORY: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
struct EditSnapshot {
    text: String,
    selection: Range<usize>,
    cursor_at_start: bool,
}

/// Complete state of a single-line or multi-line text field.
#[derive(Debug, Clone)]
pub struct TextBuffer {
    text: String,
    /// Selected byte range (`start <= end`, always on UTF-8 char boundaries).
    selection: Range<usize>,
    /// True when selection was dragged/extended backward (caret sits at `selection.start`).
    cursor_at_start: bool,
    /// Active IME marked (composing) UTF-8 byte range, if any.
    marked_range: Option<Range<usize>>,
    multiline: bool,
    undo_stack: Vec<EditSnapshot>,
    redo_stack: Vec<EditSnapshot>,
}

impl TextBuffer {
    /// Creates an empty text buffer in single-line or multi-line mode.
    pub fn new(multiline: bool) -> Self {
        Self {
            text: String::new(),
            selection: 0..0,
            cursor_at_start: false,
            marked_range: None,
            multiline,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Creates a buffer initialized with `initial` text and caret at the end.
    pub fn with_text(initial: impl Into<String>, multiline: bool) -> Self {
        let mut text = initial.into();
        if !multiline {
            text = sanitize_single_line(&text);
        }
        let end = text.len();
        Self {
            text,
            selection: end..end,
            cursor_at_start: false,
            marked_range: None,
            multiline,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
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

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection.clone()]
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
        self.push_undo();
        let end = next.len();
        self.text = next;
        self.selection = end..end;
        self.cursor_at_start = false;
        self.marked_range = None;
    }

    /// Selects the entire buffer.
    pub fn select_all(&mut self) {
        self.selection = 0..self.text.len();
        self.cursor_at_start = false;
    }

    /// Replaces either an explicit UTF-8 range, active IME marked range, or current selection.
    pub fn replace_utf8(&mut self, range: Option<Range<usize>>, new_text: &str) {
        let cleaned = if self.multiline {
            new_text.replace("\r\n", "\n")
        } else {
            sanitize_single_line(new_text)
        };

        let target = range
            .or_else(|| self.marked_range.take())
            .unwrap_or_else(|| self.selection.clone());
        let clamped = self.clamp_utf8_range(target);

        self.push_undo();
        self.text.replace_range(clamped.clone(), &cleaned);
        let new_caret = clamped.start + cleaned.len();
        self.selection = new_caret..new_caret;
        self.cursor_at_start = false;
        self.marked_range = None;
    }

    /// IME composition update: replaces `range` (or marked/selection), marks the inserted text,
    /// and positions selection relative to the newly inserted text.
    pub fn replace_and_mark_utf16(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_utf16: Option<Range<usize>>,
    ) {
        let cleaned = if self.multiline {
            new_text.replace("\r\n", "\n")
        } else {
            sanitize_single_line(new_text)
        };

        let target = range_utf16
            .map(|r| self.utf16_range_to_utf8(r))
            .or_else(|| self.marked_range.take())
            .unwrap_or_else(|| self.selection.clone());
        let clamped = self.clamp_utf8_range(target);

        self.text.replace_range(clamped.clone(), &cleaned);
        let marked_end = clamped.start + cleaned.len();
        if cleaned.is_empty() {
            self.marked_range = None;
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

    /// Moves caret up/down by one line in multi-line mode, preserving column offset.
    pub fn move_vertical(&mut self, delta_lines: isize, extend_selection: bool) {
        if !self.multiline {
            if delta_lines < 0 {
                self.move_home(extend_selection);
            } else {
                self.move_end(extend_selection);
            }
            return;
        }

        let cursor = self.cursor_utf8();
        let line_starts: Vec<usize> = std::iter::once(0)
            .chain(self.text.match_indices('\n').map(|(idx, _)| idx + 1))
            .collect();

        let current_line = line_starts
            .partition_point(|&start| start <= cursor)
            .saturating_sub(1);
        let col_chars = self.text[line_starts[current_line]..cursor].chars().count();

        let target_line = if delta_lines < 0 {
            current_line.saturating_sub(delta_lines.unsigned_abs())
        } else {
            (current_line + delta_lines as usize).min(line_starts.len().saturating_sub(1))
        };

        let start = line_starts[target_line];
        let end = line_starts
            .get(target_line + 1)
            .map_or(self.text.len(), |next| next.saturating_sub(1));
        let line_slice = &self.text[start..end];
        let mut target_offset = start;
        for (idx, ch) in line_slice.chars().enumerate() {
            if idx >= col_chars {
                break;
            }
            target_offset += ch.len_utf8();
        }
        self.move_cursor_to(target_offset, extend_selection);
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
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.snapshot());
        self.text = prev.text;
        self.selection = prev.selection;
        self.cursor_at_start = prev.cursor_at_start;
        self.marked_range = None;
        true
    }

    /// Redoes a previously undone edit snapshot. Returns `true` if state changed.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.snapshot());
        self.text = next.text;
        self.selection = next.selection;
        self.cursor_at_start = next.cursor_at_start;
        self.marked_range = None;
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

    fn push_undo(&mut self) {
        self.undo_stack.push(self.snapshot());
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn move_cursor_to(&mut self, target: usize, extend_selection: bool) {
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
    input.replace(['\r', '\n'], " ")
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

        assert!(buf.undo());
        assert!(buf.redo());
        assert_eq!(buf.text(), "feat: Türkçe 🎉ş");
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
        buf.replace_utf8(None, "hello\r\nworld");
        assert_eq!(buf.text(), "hello  world");
    }
}
