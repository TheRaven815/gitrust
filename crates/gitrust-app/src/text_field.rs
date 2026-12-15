//! Custom GPUI single-line and multi-line `TextField` view backed by [`TextBuffer`] and rendered
//! on a `canvas` using GPUI's `WrappedLine` text shaping engine.
//!
//! Features:
//! - Pixel-accurate mouse caret placement, drag selection, double-click word & triple-click line
//! - Horizontal pan (single-line) and vertical wheel scroll + caret-follow (multi-line)
//! - Full OS IME composition (`EntityInputHandler` + `ElementInputHandler`) with caret-tracked
//!   `bounds_for_range` and underlined marked-text runs
//! - Platform-native `actions!` shortcuts (macOS `Cmd+Left`/`Opt+Left`, Win/Linux `Home`/`Ctrl+Left`)
//! - 450ms coalesced undo / redo (`Ctrl+Z` / `Ctrl+Y` / `Ctrl+Shift+Z`)
//! - Emits [`TextFieldEvent::Changed`] and [`TextFieldEvent::Submitted`]

#[cfg(feature = "gui")]
use std::ops::Range;
#[cfg(feature = "gui")]
use std::sync::Arc;

#[cfg(feature = "gui")]
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, ElementInputHandler, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    ScrollDelta, ScrollEvent, ShapedLine, SharedString, Styled, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, WrappedLine, actions, canvas, div, fill, point, prelude::FluentBuilder,
    px, rems, size,
};

#[cfg(feature = "gui")]
use crate::text_buffer::TextBuffer;
#[cfg(feature = "gui")]
use crate::theme::active_palette;

#[cfg(feature = "gui")]
fn code_shaping_limit(text: &str) -> usize {
    let mut end = text.len().min(8192);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

#[cfg(feature = "gui")]
actions!(
    text_field,
    [
        TfBackspace,
        TfBackspaceWord,
        TfDeleteForward,
        TfDeleteWord,
        TfLeft,
        TfRight,
        TfSelectLeft,
        TfSelectRight,
        TfWordLeft,
        TfWordRight,
        TfSelectWordLeft,
        TfSelectWordRight,
        TfUp,
        TfDown,
        TfSelectUp,
        TfSelectDown,
        TfHome,
        TfEnd,
        TfSelectHome,
        TfSelectEnd,
        TfSubmitOrNewline,
        TfSelectAll,
        TfCut,
        TfCopy,
        TfPaste,
        TfUndo,
        TfRedo,
        CodeIndent,
        CodeOutdent,
        CodeToggleBookmark,
        CodeNextBookmark,
    ]
);

/// Registers platform-native `TextField` and `MultilineTextField` keybindings.
#[cfg(feature = "gui")]
#[allow(clippy::too_many_lines)]
pub fn register_text_field_keybindings(cx: &mut App) {
    use crate::keymap::gpui_actions::load_keybinding as load;

    const CTX: Option<&str> = Some("TextField");
    const MULTI: Option<&str> = Some("MultilineTextField");

    let (
        select_all,
        cut,
        copy,
        paste,
        home,
        end,
        select_home,
        select_end,
        word_left,
        word_right,
        select_word_left,
        select_word_right,
        backspace_word,
        delete_word,
        undo,
        redo,
    ) = if cfg!(target_os = "macos") {
        (
            "cmd-a",
            "cmd-x",
            "cmd-c",
            "cmd-v",
            "cmd-left",
            "cmd-right",
            "cmd-shift-left",
            "cmd-shift-right",
            "alt-left",
            "alt-right",
            "alt-shift-left",
            "alt-shift-right",
            "alt-backspace",
            "alt-delete",
            "cmd-z",
            "cmd-shift-z",
        )
    } else {
        (
            "ctrl-a",
            "ctrl-x",
            "ctrl-c",
            "ctrl-v",
            "home",
            "end",
            "shift-home",
            "shift-end",
            "ctrl-left",
            "ctrl-right",
            "ctrl-shift-left",
            "ctrl-shift-right",
            "ctrl-backspace",
            "ctrl-delete",
            "ctrl-z",
            "ctrl-shift-z",
        )
    };

    let mut bindings = Vec::new();
    bindings.extend(
        [
            load("tab", CodeIndent, Some("CodeEditor"), cx),
            load("shift-tab", CodeOutdent, Some("CodeEditor"), cx),
            load("shift-f3", CodeToggleBookmark, Some("CodeEditor"), cx),
            load("f3", CodeNextBookmark, Some("CodeEditor"), cx),
        ]
        .into_iter()
        .flatten(),
    );
    for ctx in [CTX, MULTI] {
        bindings.extend(
            [
                load("backspace", TfBackspace, ctx, cx),
                load(backspace_word, TfBackspaceWord, ctx, cx),
                load("delete", TfDeleteForward, ctx, cx),
                load(delete_word, TfDeleteWord, ctx, cx),
                load("left", TfLeft, ctx, cx),
                load("right", TfRight, ctx, cx),
                load("shift-left", TfSelectLeft, ctx, cx),
                load("shift-right", TfSelectRight, ctx, cx),
                load(word_left, TfWordLeft, ctx, cx),
                load(word_right, TfWordRight, ctx, cx),
                load(select_word_left, TfSelectWordLeft, ctx, cx),
                load(select_word_right, TfSelectWordRight, ctx, cx),
                load(home, TfHome, ctx, cx),
                load(end, TfEnd, ctx, cx),
                load(select_home, TfSelectHome, ctx, cx),
                load(select_end, TfSelectEnd, ctx, cx),
                load("enter", TfSubmitOrNewline, ctx, cx),
                load(select_all, TfSelectAll, ctx, cx),
                load(cut, TfCut, ctx, cx),
                load(copy, TfCopy, ctx, cx),
                load(paste, TfPaste, ctx, cx),
                load(undo, TfUndo, ctx, cx),
                load(redo, TfRedo, ctx, cx),
            ]
            .into_iter()
            .flatten(),
        );
        if cfg!(target_os = "macos") {
            bindings.extend(
                [
                    load("home", TfHome, ctx, cx),
                    load("end", TfEnd, ctx, cx),
                    load("shift-home", TfSelectHome, ctx, cx),
                    load("shift-end", TfSelectEnd, ctx, cx),
                ]
                .into_iter()
                .flatten(),
            );
        } else if let Some(binding) = load("ctrl-y", TfRedo, ctx, cx) {
            bindings.push(binding);
        }
    }
    bindings.extend(
        [
            load("up", TfUp, MULTI, cx),
            load("down", TfDown, MULTI, cx),
            load("shift-up", TfSelectUp, MULTI, cx),
            load("shift-down", TfSelectDown, MULTI, cx),
        ]
        .into_iter()
        .flatten(),
    );
    cx.bind_keys(bindings);
}

/// Events emitted by [`TextField`].
#[cfg(feature = "gui")]
#[derive(Debug, Clone)]
pub enum TextFieldEvent {
    /// Emitted when buffer text changes, carrying the monotonic revision counter to avoid
    /// cloning potentially multi-megabyte editor buffers on every keystroke.
    Changed(u64),
    Submitted(String),
    GutterMarkerClicked(usize),
}

#[cfg(feature = "gui")]
struct FieldLine {
    start: usize,
    top: Pixels,
    line: WrappedLine,
}

#[cfg(feature = "gui")]
struct GutterLineLayout {
    top: Pixels,
    marker: Option<gitrust_core::GutterMarkerKind>,
    shaped_number: ShapedLine,
}

#[cfg(feature = "gui")]
struct BlameLineLayout {
    top: Pixels,
    shaped: ShapedLine,
}

#[cfg(feature = "gui")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct LayoutCacheKey {
    buffer_rev: u64,
    tokens_rev: u64,
    decorations_rev: u64,
    style_rev: u64,
    rem_size_bits: u32,
    bounds_bits: [u32; 4],
    scroll_y_bits: u32,
    code_pan_x_bits: u32,
    code_wrap: bool,
    focused: bool,
    follow_caret: bool,
    caret: usize,
    selection_if_nonempty: Option<(usize, usize)>,
    marked_range: Option<(usize, usize)>,
}

#[cfg(feature = "gui")]
pub(crate) struct CodeTabBuffer {
    buffer: TextBuffer,
    scroll_y: Pixels,
    pan_x: Pixels,
    bookmarks: std::collections::BTreeSet<usize>,
}

#[cfg(feature = "gui")]
impl CodeTabBuffer {
    pub(crate) fn text(&self) -> &str {
        self.buffer.text()
    }
}

#[cfg(feature = "gui")]
struct FieldLayout {
    bounds: Bounds<Pixels>,
    lines: Vec<FieldLine>,
    gutter_lines: Vec<GutterLineLayout>,
    blame_lines: Vec<BlameLineLayout>,
    pan: Point<Pixels>,
    line_height: Pixels,
    content_height: Pixels,
    content_width: Pixels,
}

#[cfg(feature = "gui")]
impl FieldLayout {
    fn code_scrollbars(&self) -> Vec<(bool, Bounds<Pixels>, Bounds<Pixels>)> {
        let mut bars = Vec::new();
        for (vertical, content, viewport, offset) in [
            (
                true,
                self.content_height,
                self.bounds.size.height,
                self.pan.y,
            ),
            (
                false,
                self.content_width,
                self.bounds.size.width,
                self.pan.x,
            ),
        ] {
            if content <= viewport || viewport < px(24.0) {
                continue;
            }
            let track_length = viewport - px(8.0);
            let thumb_length = (track_length * (f32::from(viewport) / f32::from(content)))
                .max(px(16.0))
                .min(track_length);
            let progress = (f32::from(offset) / f32::from(content - viewport)).clamp(0.0, 1.0);
            let shift = (track_length - thumb_length) * progress;
            let (track, thumb) = if vertical {
                let track = Bounds::new(
                    point(self.bounds.right() - px(7.0), self.bounds.top()),
                    size(px(7.0), track_length),
                );
                (
                    track,
                    Bounds::new(
                        point(track.origin.x, track.origin.y + shift),
                        size(px(7.0), thumb_length),
                    ),
                )
            } else {
                let track = Bounds::new(
                    point(self.bounds.left(), self.bounds.bottom() - px(7.0)),
                    size(track_length, px(7.0)),
                );
                (
                    track,
                    Bounds::new(
                        point(track.origin.x + shift, track.origin.y),
                        size(thumb_length, px(7.0)),
                    ),
                )
            };
            bars.push((vertical, track, thumb));
        }
        bars
    }

    fn position(&self, byte_index: usize) -> Option<Point<Pixels>> {
        let idx = self
            .lines
            .partition_point(|line| line.start <= byte_index)
            .checked_sub(1)?;
        let line = &self.lines[idx];
        let local = byte_index.saturating_sub(line.start).min(line.line.len());
        let pos = line.line.position_for_index(local, self.line_height)?;
        Some(point(pos.x, pos.y + line.top))
    }

    fn byte_at(&self, content_pos: Point<Pixels>) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let Some(idx) = self
            .lines
            .partition_point(|line| line.top <= content_pos.y)
            .checked_sub(1)
        else {
            return 0;
        };
        let line = &self.lines[idx];
        let y = content_pos.y - line.top;
        if y >= line.line.size(self.line_height).height {
            return line.start + line.line.len();
        }
        let local = line
            .line
            .closest_index_for_position(point(content_pos.x.max(px(0.0)), y), self.line_height);
        line.start + local.unwrap_or_else(|fallback| fallback)
    }
}

/// Interactive single-line or multi-line text input view backed by `WrappedLine` canvas rendering.
#[cfg(feature = "gui")]
#[allow(clippy::struct_excessive_bools)]
pub struct TextField {
    buffer: TextBuffer,
    placeholder: SharedString,
    focus_handle: FocusHandle,
    monospace: bool,
    custom_height: Option<Pixels>,
    layout: Option<Arc<FieldLayout>>,
    layout_key: Option<LayoutCacheKey>,
    buffer_rev: u64,
    tokens_rev: u64,
    decorations_rev: u64,
    dragging: bool,
    scroll_y: Pixels,
    follow_caret: bool,
    code_editor: bool,
    code_wrap: bool,
    code_pan_x: Pixels,
    code_tokens: Vec<Vec<gitrust_core::SyntaxTokenSpan>>,
    code_line_starts: Vec<usize>,
    code_bookmarks: std::collections::BTreeSet<usize>,
    code_markers: std::collections::BTreeMap<usize, gitrust_core::GutterMarkerKind>,
    code_blame: Vec<(usize, String)>,
    code_whitespace: bool,
    code_readonly: bool,
    code_scroll_drag: Option<bool>,
    code_longest_line: usize,
}

#[cfg(feature = "gui")]
impl std::fmt::Debug for TextField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextField")
            .field("multiline", &self.buffer.is_multiline())
            .field("len", &self.buffer.text().len())
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "gui")]
impl EventEmitter<TextFieldEvent> for TextField {}

#[cfg(feature = "gui")]
impl Focusable for TextField {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(feature = "gui")]
impl TextField {
    pub fn new(
        placeholder: impl Into<SharedString>,
        multiline: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            buffer: TextBuffer::new(multiline),
            placeholder: placeholder.into(),
            focus_handle: cx.focus_handle(),
            monospace: false,
            custom_height: None,
            layout: None,
            layout_key: None,
            buffer_rev: 0,
            tokens_rev: 0,
            decorations_rev: 0,
            dragging: false,
            scroll_y: px(0.0),
            follow_caret: true,
            code_editor: false,
            code_wrap: false,
            code_pan_x: px(0.0),
            code_tokens: Vec::new(),
            code_line_starts: vec![0],
            code_bookmarks: std::collections::BTreeSet::new(),
            code_markers: std::collections::BTreeMap::new(),
            code_blame: Vec::new(),
            code_whitespace: false,
            code_readonly: false,
            code_scroll_drag: None,
            code_longest_line: 0,
        }
    }

    pub fn with_monospace(mut self, monospace: bool) -> Self {
        self.monospace = monospace;
        self
    }

    pub(crate) fn with_code_editor(mut self) -> Self {
        self.code_editor = true;
        self.monospace = true;
        self.buffer.set_code_undo_budget();
        self
    }

    pub(crate) fn load_code_document(&mut self, text: String, cx: &mut Context<Self>) {
        self.buffer = TextBuffer::with_text(text, true);
        self.buffer.set_code_undo_budget();
        self.buffer.set_selection_utf8(0..0, false);
        self.scroll_y = px(0.0);
        self.code_pan_x = px(0.0);
        self.code_tokens.clear();
        self.code_markers.clear();
        self.code_blame.clear();
        self.code_bookmarks.clear();
        self.tokens_rev = self.tokens_rev.wrapping_add(1);
        self.decorations_rev = self.decorations_rev.wrapping_add(1);
        self.emit_change(cx);
    }

    pub(crate) fn code_tab_buffer(&self) -> CodeTabBuffer {
        CodeTabBuffer {
            buffer: self.buffer.clone(),
            scroll_y: self.scroll_y,
            pan_x: self.code_pan_x,
            bookmarks: self.code_bookmarks.clone(),
        }
    }

    pub(crate) fn restore_code_tab_buffer(&mut self, tab: CodeTabBuffer, cx: &mut Context<Self>) {
        self.buffer = tab.buffer;
        self.scroll_y = tab.scroll_y;
        self.code_pan_x = tab.pan_x;
        self.code_bookmarks = tab.bookmarks;
        self.decorations_rev = self.decorations_rev.wrapping_add(1);
        self.emit_change(cx);
        self.follow_caret = false;
    }

    pub(crate) fn set_code_highlight(
        &mut self,
        tokens: Vec<Vec<gitrust_core::SyntaxTokenSpan>>,
        cx: &mut Context<Self>,
    ) {
        self.code_tokens = tokens;
        self.tokens_rev = self.tokens_rev.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn toggle_code_wrap(&mut self, cx: &mut Context<Self>) {
        self.code_wrap = !self.code_wrap;
        self.code_pan_x = px(0.0);
        self.follow_caret = true;
        cx.notify();
    }

    pub(crate) fn code_wrap(&self) -> bool {
        self.code_wrap
    }

    pub(crate) fn toggle_code_whitespace(&mut self, cx: &mut Context<Self>) {
        self.code_whitespace = !self.code_whitespace;
        cx.notify();
    }

    pub(crate) fn code_whitespace(&self) -> bool {
        self.code_whitespace
    }

    pub(crate) fn set_code_readonly(&mut self, readonly: bool, cx: &mut Context<Self>) {
        self.code_readonly = readonly;
        cx.notify();
    }

    pub(crate) fn set_code_markers(
        &mut self,
        gutter: &gitrust_core::FileGutterDiff,
        cx: &mut Context<Self>,
    ) {
        self.code_markers = gutter
            .line_markers
            .iter()
            .map(|(&line, &(kind, _))| (line, kind))
            .collect();
        self.decorations_rev = self.decorations_rev.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn set_code_blame(&mut self, lines: Vec<(usize, String)>, cx: &mut Context<Self>) {
        self.code_blame = lines;
        self.decorations_rev = self.decorations_rev.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn caret_status(&self) -> (usize, usize, usize) {
        let caret = self.buffer.cursor_utf8();
        let line = self
            .code_line_starts
            .partition_point(|&start| start <= caret)
            .saturating_sub(1);
        let column = self.text()[self.code_line_starts[line]..caret]
            .chars()
            .count()
            + 1;
        (
            line + 1,
            column,
            self.text()[self.buffer.selection_utf8()].chars().count(),
        )
    }

    pub(crate) fn code_gutter_line_at(&self, position: Point<Pixels>) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        if position.x >= layout.bounds.left() || position.x < layout.bounds.left() - px(48.0) {
            return None;
        }
        let byte = self.byte_at_window_point(position);
        Some(
            self.code_line_starts
                .partition_point(|&start| start <= byte),
        )
    }

    pub(crate) fn select_all_and_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.select_all();
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn go_to_code_line(
        &mut self,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_to_code_position(line, None, window, cx);
    }

    pub(crate) fn go_to_code_position(
        &mut self,
        line: usize,
        column: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.code_line_starts.is_empty() {
            return;
        }
        let index = line
            .saturating_sub(1)
            .min(self.code_line_starts.len().saturating_sub(1));
        let line_start = self.code_line_starts[index];
        let text = self.buffer.text();
        let line_end = self
            .code_line_starts
            .get(index + 1)
            .map_or(text.len(), |&next| next.saturating_sub(1))
            .min(text.len());
        let line_slice = text.get(line_start..line_end).unwrap_or_default();
        let col_offset = column.map_or(0, |col| {
            let target_chars = col.saturating_sub(1);
            line_slice
                .char_indices()
                .nth(target_chars)
                .map_or(line_slice.len(), |(byte_ix, _)| byte_ix)
        });
        let offset = (line_start + col_offset).min(text.len());
        self.buffer.set_selection_utf8(offset..offset, false);
        self.follow_caret = true;
        self.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn code_find(
        &mut self,
        matches: &[Range<usize>],
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let caret = self.buffer.cursor_utf8();
        let selection = self.buffer.selection_utf8();
        let range = if reverse {
            matches
                .iter()
                .rfind(|range| range.start < selection.start)
                .or_else(|| matches.last())
        } else {
            matches
                .iter()
                .find(|range| range.start >= caret)
                .or_else(|| matches.first())
        };
        if let Some(range) = range {
            self.buffer.set_selection_utf8(range.clone(), false);
            self.follow_caret = true;
            self.focus(window, cx);
            cx.notify();
        }
    }

    fn indent_code_lines(&mut self, outdent: bool, cx: &mut Context<Self>) {
        if self.code_readonly {
            return;
        }
        let selection = self.buffer.selection_utf8();
        if selection.is_empty() && !outdent {
            self.buffer.replace_utf8(None, "    ");
        } else {
            let start = self.buffer.line_range_at(selection.start).start;
            let end = self
                .buffer
                .line_range_at(
                    selection
                        .end
                        .saturating_sub(usize::from(!selection.is_empty())),
                )
                .end;
            let mut changed = String::new();
            for line in self.text()[start..end].split_inclusive('\n') {
                if outdent {
                    let remove = if line.starts_with('\t') {
                        1
                    } else {
                        line.bytes().take(4).take_while(|&b| b == b' ').count()
                    };
                    changed.push_str(&line[remove..]);
                } else {
                    changed.push_str("    ");
                    changed.push_str(line);
                }
            }
            self.buffer.replace_utf8(Some(start..end), &changed);
            if !selection.is_empty() {
                self.buffer
                    .set_selection_utf8(start..start + changed.len(), false);
            }
        }
        self.emit_change(cx);
    }

    pub fn set_height(&mut self, height: Option<Pixels>, cx: &mut Context<Self>) {
        if self.custom_height != height {
            self.custom_height = height;
            self.layout = None;
            self.layout_key = None;
            cx.notify();
        }
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder.into();
        self.buffer_rev = self.buffer_rev.wrapping_add(1);
        self.layout = None;
        self.layout_key = None;
        cx.notify();
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    pub fn revision(&self) -> u64 {
        self.buffer_rev
    }

    pub fn is_composing(&self) -> bool {
        self.buffer.is_composing()
    }

    pub fn set_text(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        self.buffer.set_text(value);
        self.emit_change(cx);
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_text("", cx);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    fn emit_change(&mut self, cx: &mut Context<Self>) {
        if self.buffer.is_multiline() {
            self.code_line_starts.clear();
            self.code_line_starts.push(0);
            self.code_line_starts.extend(
                self.buffer
                    .text()
                    .match_indices('\n')
                    .map(|(index, _)| index + 1),
            );
            if self.code_editor {
                self.code_longest_line = self
                    .code_line_starts
                    .windows(2)
                    .map(|window| window[1] - window[0] - 1)
                    .chain(
                        self.code_line_starts
                            .last()
                            .map(|&start| self.text().len() - start),
                    )
                    .max()
                    .unwrap_or(0)
                    .min(8192);
            }
        }
        self.buffer_rev = self.buffer_rev.wrapping_add(1);
        self.layout = None;
        self.layout_key = None;
        self.follow_caret = true;
        cx.emit(TextFieldEvent::Changed(self.buffer_rev));
        cx.notify();
    }

    fn scaled_line_height(window: &Window) -> Pixels {
        rems(1.0625).to_pixels(window.rem_size()).max(px(14.0))
    }

    fn byte_at_window_point(&self, pos: Point<Pixels>) -> usize {
        let Some(layout) = self.layout.as_ref() else {
            return self.buffer.text().len();
        };
        if self.buffer.is_empty() {
            return 0;
        }
        let origin = layout.bounds.origin - layout.pan;
        let local = pos - origin;
        layout.byte_at(local).min(self.buffer.text().len())
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        if self.code_editor
            && let Some(layout) = &self.layout
            && let Some((vertical, _, _)) = layout
                .code_scrollbars()
                .into_iter()
                .find(|(_, track, _)| track.contains(&event.position))
        {
            self.code_scroll_drag = Some(vertical);
            self.drag_code_scrollbar(event.position, vertical, cx);
            return;
        }
        if self.code_editor
            && let Some(line) = self.code_gutter_line_at(event.position)
            && self.code_markers.contains_key(&line)
        {
            self.dragging = false;
            cx.emit(TextFieldEvent::GutterMarkerClicked(line));
            return;
        }
        let offset = self.byte_at_window_point(event.position);
        match event.click_count {
            2 => {
                let range = self.buffer.word_range_at(offset);
                self.buffer.set_selection_utf8(range, false);
                self.dragging = false;
            }
            n if n >= 3 => {
                let range = self.buffer.line_range_at(offset);
                self.buffer.set_selection_utf8(range, false);
                self.dragging = false;
            }
            _ => {
                self.buffer.set_cursor_utf8(offset, event.modifiers.shift);
                self.dragging = true;
            }
        }
        self.follow_caret = true;
        cx.notify();
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(vertical) = self.code_scroll_drag {
            if event.pressed_button == Some(MouseButton::Left) {
                self.drag_code_scrollbar(event.position, vertical, cx);
            } else {
                self.code_scroll_drag = None;
            }
            return;
        }
        if !self.dragging {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        if self.code_editor
            && let Some(line) = self.code_gutter_line_at(event.position)
            && self.code_markers.contains_key(&line)
        {
            self.dragging = false;
            cx.emit(TextFieldEvent::GutterMarkerClicked(line));
            return;
        }
        let offset = self.byte_at_window_point(event.position);
        self.buffer.set_cursor_utf8(offset, true);
        self.follow_caret = true;
        cx.notify();
    }

    fn handle_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.dragging = false;
        self.code_scroll_drag = None;
    }

    fn drag_code_scrollbar(
        &mut self,
        point: Point<Pixels>,
        vertical: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = &self.layout else {
            return;
        };
        let Some((_, track, thumb)) = layout
            .code_scrollbars()
            .into_iter()
            .find(|(axis, _, _)| *axis == vertical)
        else {
            return;
        };
        let (offset, travel, maximum) = if vertical {
            (
                point.y - track.top() - thumb.size.height / 2.0,
                track.size.height - thumb.size.height,
                layout.content_height - layout.bounds.size.height,
            )
        } else {
            (
                point.x - track.left() - thumb.size.width / 2.0,
                track.size.width - thumb.size.width,
                layout.content_width - layout.bounds.size.width,
            )
        };
        if travel > px(0.0) {
            let progress = (f32::from(offset) / f32::from(travel)).clamp(0.0, 1.0);
            if vertical {
                self.scroll_y = maximum * progress;
            } else {
                self.code_pan_x = maximum * progress;
            }
            self.follow_caret = false;
            cx.notify();
        }
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.buffer.is_multiline() {
            return;
        }
        let line_h = Self::scaled_line_height(window);
        let mut delta_y: Pixels = match event.delta {
            ScrollDelta::Pixels(p) => p.y,
            ScrollDelta::Lines(l) => line_h * l.y * 2.0,
        };
        if self.code_editor && !self.code_wrap {
            let delta_x = match event.delta {
                ScrollDelta::Pixels(p) => p.x,
                ScrollDelta::Lines(l) => line_h * l.x * 2.0,
            };
            if event.modifiers.shift {
                self.code_pan_x = (self.code_pan_x - delta_y).max(px(0.0));
                delta_y = px(0.0);
            } else {
                self.code_pan_x = (self.code_pan_x - delta_x).max(px(0.0));
            }
        }
        let max_y = self.layout.as_ref().map_or(px(0.0), |l| {
            (l.content_height - l.bounds.size.height).max(px(0.0))
        });
        self.scroll_y = (self.scroll_y - delta_y).clamp(px(0.0), max_y);
        self.follow_caret = false;
        cx.notify();
        cx.stop_propagation();
    }

    fn make_layout_key(
        &self,
        bounds: Bounds<Pixels>,
        focused: bool,
        window: &Window,
    ) -> LayoutCacheKey {
        let selection = self.buffer.selection_utf8();
        let selection_if_nonempty =
            (!selection.is_empty()).then_some((selection.start, selection.end));
        let marked_range = self
            .buffer
            .marked_range_utf8()
            .map(|range| (range.start, range.end));
        LayoutCacheKey {
            buffer_rev: self.buffer_rev,
            tokens_rev: self.tokens_rev,
            decorations_rev: self.decorations_rev,
            style_rev: crate::theme::active_style_rev(),
            rem_size_bits: f32::from(window.rem_size()).to_bits(),
            bounds_bits: [
                f32::from(bounds.origin.x).to_bits(),
                f32::from(bounds.origin.y).to_bits(),
                f32::from(bounds.size.width).to_bits(),
                f32::from(bounds.size.height).to_bits(),
            ],
            scroll_y_bits: f32::from(self.scroll_y).to_bits(),
            code_pan_x_bits: f32::from(self.code_pan_x).to_bits(),
            code_wrap: self.code_wrap,
            focused,
            follow_caret: self.follow_caret,
            caret: self.buffer.cursor_utf8(),
            selection_if_nonempty,
            marked_range,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn build_layout(&self, bounds: Bounds<Pixels>, focused: bool, window: &Window) -> FieldLayout {
        let palette = active_palette();
        let mut style = window.text_style();
        if self.monospace {
            style.font_family = crate::theme::active_code_font();
        }
        let font_size = rems(0.75).to_pixels(window.rem_size()).max(px(11.0));
        let line_height = Self::scaled_line_height(window);
        let is_empty = self.buffer.is_empty();
        let display = if is_empty {
            self.placeholder.as_ref()
        } else {
            self.buffer.text()
        };
        let total_lines = self.code_line_starts.len().max(1);
        let no_wrap = self.code_editor && (!self.code_wrap || total_lines > 2500);
        let gutter_width = if self.code_editor { px(48.0) } else { px(0.0) };
        let wrap = (self.buffer.is_multiline() && !no_wrap)
            .then_some((bounds.size.width - gutter_width - px(2.0)).max(px(1.0)));

        let selection = self.buffer.selection_utf8();
        let marked = self.buffer.marked_range_utf8();
        let caret = self.buffer.cursor_utf8();

        let wrapped_virtualized =
            !no_wrap && self.buffer.is_multiline() && !is_empty && total_lines > 120;
        let mut wrapped_tail_height = px(0.0);

        let (base_y, first_row, visible_rows, mut start, mut top) = if no_wrap {
            let base_y = if focused && self.follow_caret {
                let row = self
                    .code_line_starts
                    .partition_point(|&s| s <= caret)
                    .saturating_sub(1);
                let y = line_height * row as f32;
                self.scroll_y
                    .max(y + line_height - bounds.size.height)
                    .min(y)
            } else {
                self.scroll_y
            };
            let first_row = ((f32::from(base_y) / f32::from(line_height)) as usize)
                .saturating_sub(2)
                .min(total_lines - 1);
            let visible_rows =
                (f32::from(bounds.size.height) / f32::from(line_height)).ceil() as usize + 6;
            (
                base_y,
                first_row,
                visible_rows,
                self.code_line_starts[first_row],
                line_height * first_row as f32,
            )
        } else if wrapped_virtualized {
            let wrap_w = wrap.unwrap_or(bounds.size.width);
            let approx_cols =
                ((f32::from(wrap_w) / (f32::from(font_size) * 0.62)).floor() as usize).max(16);
            let mut est_tops = Vec::with_capacity(total_lines + 1);
            let mut acc = px(0.0);
            est_tops.push(acc);
            for idx in 0..total_lines {
                let line_start = self.code_line_starts[idx];
                let line_end = self
                    .code_line_starts
                    .get(idx + 1)
                    .map_or(display.len(), |&next| next.saturating_sub(1));
                let line_len = line_end.saturating_sub(line_start).min(8192);
                let visual_rows = (line_len.saturating_sub(1) / approx_cols) + 1;
                acc += line_height * visual_rows as f32;
                est_tops.push(acc);
            }
            let total_est = acc;
            let caret_row = self
                .code_line_starts
                .partition_point(|&s| s <= caret)
                .saturating_sub(1)
                .min(total_lines - 1);
            let base_y = if focused && self.follow_caret {
                let cy = est_tops[caret_row];
                let ch = (est_tops[caret_row + 1] - cy).max(line_height);
                self.scroll_y
                    .max(cy + ch - bounds.size.height)
                    .min(cy)
                    .max(px(0.0))
            } else {
                self.scroll_y
            };
            let overscan = line_height * 4.0;
            let min_y = (base_y - overscan).max(px(0.0));
            let max_y = base_y + bounds.size.height + overscan;
            let first_row = est_tops
                .partition_point(|&y| y < min_y)
                .saturating_sub(1)
                .min(total_lines - 1);
            let last_row = est_tops
                .partition_point(|&y| y <= max_y)
                .clamp(first_row + 1, total_lines);
            wrapped_tail_height = (total_est - est_tops[last_row]).max(px(0.0));
            (
                base_y,
                first_row,
                last_row - first_row,
                self.code_line_starts[first_row],
                est_tops[first_row],
            )
        } else {
            (self.scroll_y, 0, usize::MAX, 0, px(0.0))
        };

        let mut lines = Vec::new();

        for (row, full) in display
            .get(start..)
            .unwrap_or_default()
            .split('\n')
            .take(visible_rows)
            .enumerate()
        {
            let limit = if self.code_editor {
                code_shaping_limit(full)
            } else {
                full.len()
            };
            let seg = &full[..limit];
            let end = start + limit;
            let (mark_start, mark_end) =
                marked.as_ref().map_or((start, start), |m| (m.start, m.end));

            let runs: Vec<TextRun> = if is_empty {
                vec![TextRun {
                    len: seg.len(),
                    font: style.font(),
                    color: palette.subtle.gpui().into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }]
            } else if seg.is_empty() {
                vec![TextRun {
                    len: 0,
                    font: style.font(),
                    color: palette.text.gpui().into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }]
            } else {
                let mut cuts = vec![
                    start,
                    end,
                    selection.start.clamp(start, end),
                    selection.end.clamp(start, end),
                    mark_start.clamp(start, end),
                    mark_end.clamp(start, end),
                ];
                let tokens = self
                    .code_tokens
                    .get(first_row + row)
                    .map_or(&[][..], Vec::as_slice);
                for token in tokens {
                    if token.end_byte <= seg.len()
                        && seg.is_char_boundary(token.start_byte)
                        && seg.is_char_boundary(token.end_byte)
                    {
                        cuts.push(start + token.start_byte);
                        cuts.push(start + token.end_byte);
                    }
                }
                cuts.sort_unstable();
                cuts.windows(2)
                    .filter(|w| w[0] < w[1])
                    .map(|w| {
                        let offset = w[0];
                        let in_sel = focused && selection.contains(&offset);
                        let in_mark = mark_start <= offset && offset < mark_end;
                        let relative = offset - start;
                        let token = tokens
                            .get(tokens.partition_point(|token| token.end_byte <= relative))
                            .filter(|token| {
                                token.start_byte <= relative && token.end_byte >= w[1] - start
                            });
                        TextRun {
                            len: w[1] - offset,
                            font: style.font(),
                            color: token.map_or_else(
                                || palette.text.gpui().into(),
                                |token| gpui::rgb(token.rgb).into(),
                            ),
                            background_color: in_sel.then(|| palette.select_soft.gpui().into()),
                            underline: in_mark.then(|| UnderlineStyle {
                                color: Some(palette.primary.gpui().into()),
                                thickness: px(1.5),
                                wavy: false,
                            }),
                            strikethrough: None,
                        }
                    })
                    .collect()
            };

            if let Ok(mut shaped) = window.text_system().shape_text(
                SharedString::new(seg),
                font_size,
                &runs,
                wrap,
                None,
            ) && let Some(line) = shaped.pop()
            {
                let h = line.size(line_height).height.max(line_height);
                lines.push(FieldLine { start, top, line });
                top += h;
            }
            start += full.len() + 1;
        }
        if no_wrap {
            top = line_height * total_lines as f32;
        } else if wrapped_virtualized {
            top += wrapped_tail_height;
        }

        let content_width = if no_wrap {
            let estimate = font_size * (self.code_longest_line as f32 * 0.62);
            lines
                .iter()
                .map(|line| line.line.width())
                .fold(estimate, Pixels::max)
                + px(10.0)
        } else {
            bounds.size.width
        };

        let (gutter_lines, blame_lines) = if self.code_editor {
            let ui_font = window.text_style().font();
            let mut gutters = Vec::with_capacity(lines.len());
            let mut blames = Vec::new();
            for field_line in &lines {
                let number = self
                    .code_line_starts
                    .partition_point(|&offset| offset <= field_line.start);
                let gutter_marker = self.code_markers.get(&number).copied();
                let bookmark = self.code_bookmarks.contains(&number);
                let num_str = number.to_string();
                let num_len = num_str.len();
                let shaped_number = window.text_system().shape_line(
                    num_str.into(),
                    px(11.0),
                    &[TextRun {
                        len: num_len,
                        font: ui_font.clone(),
                        color: if bookmark {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        }
                        .into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                gutters.push(GutterLineLayout {
                    top: field_line.top,
                    marker: gutter_marker,
                    shaped_number,
                });
                if !self.code_blame.is_empty()
                    && let Ok(index) = self
                        .code_blame
                        .binary_search_by_key(&number, |(line, _)| *line)
                {
                    let text = self.code_blame[index].1.clone();
                    let text_len = text.len();
                    let shaped = window.text_system().shape_line(
                        text.into(),
                        px(10.0),
                        &[TextRun {
                            len: text_len,
                            font: ui_font.clone(),
                            color: palette.muted.gpui().into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        }],
                        None,
                    );
                    blames.push(BlameLineLayout {
                        top: field_line.top,
                        shaped,
                    });
                }
            }
            (gutters, blames)
        } else {
            (Vec::new(), Vec::new())
        };

        let mut layout = FieldLayout {
            bounds,
            lines,
            gutter_lines,
            blame_lines,
            pan: point(px(0.0), px(0.0)),
            line_height,
            content_height: top,
            content_width,
        };

        let previous_pan = self.layout.as_ref().map_or(layout.pan, |prev| prev.pan);
        let max_y = (top - bounds.size.height).max(px(0.0));

        if self.buffer.is_multiline() {
            let base_y = base_y.clamp(px(0.0), max_y);
            if focused
                && self.follow_caret
                && let Some(pos) = layout.position(if is_empty { 0 } else { caret })
            {
                layout.pan.y = base_y
                    .max(pos.y + line_height - bounds.size.height)
                    .min(pos.y)
                    .clamp(px(0.0), max_y);
            } else {
                layout.pan.y = base_y;
            }
            if no_wrap {
                layout.pan.x = self.code_pan_x.clamp(
                    px(0.0),
                    (layout.content_width - bounds.size.width).max(px(0.0)),
                );
                if focused
                    && self.follow_caret
                    && let Some(pos) = layout.position(caret)
                {
                    layout.pan.x = layout
                        .pan
                        .x
                        .max(pos.x - bounds.size.width + px(8.0))
                        .min(pos.x)
                        .max(px(0.0));
                }
            }
        } else if focused
            && !is_empty
            && let Some(pos) = layout.position(caret)
            && let Some(first_line) = layout.lines.first()
        {
            let max_x = (first_line.line.width() - bounds.size.width + px(4.0)).max(px(0.0));
            layout.pan.x = previous_pan
                .x
                .max(pos.x - bounds.size.width + px(4.0))
                .min(pos.x)
                .clamp(px(0.0), max_x);
        }

        layout
    }
}

#[cfg(feature = "gui")]
impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.buffer.utf16_range_to_utf8(range_utf16);
        adjusted_range.replace(self.buffer.utf8_range_to_utf16(range.clone()));
        Some(self.buffer.text()[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self
                .buffer
                .utf8_range_to_utf16(self.buffer.selection_utf8()),
            reversed: self.buffer.cursor_at_start(),
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.buffer
            .marked_range_utf8()
            .map(|r| self.buffer.utf8_range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark_text();
        self.layout = None;
        self.layout_key = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.code_readonly {
            return;
        }
        let utf8_range = range_utf16.map(|r| self.buffer.utf16_range_to_utf8(r));
        self.buffer.replace_utf8(utf8_range, new_text);
        self.emit_change(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.code_readonly {
            return;
        }
        self.buffer
            .replace_and_mark_utf16(range_utf16, new_text, new_selected_range_utf16);
        self.emit_change(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let Some(layout) = self.layout.as_ref() else {
            return Some(element_bounds);
        };
        let bytes = self.buffer.utf16_range_to_utf8(range_utf16);
        let start_pos = layout
            .position(bytes.start)
            .unwrap_or_else(|| point(px(0.0), px(0.0)));
        let end_pos = layout.position(bytes.end).unwrap_or(start_pos);
        let origin = element_bounds.origin - layout.pan;
        let left = (origin.x + start_pos.x).clamp(element_bounds.left(), element_bounds.right());
        let right = if end_pos.y == start_pos.y {
            (origin.x + end_pos.x).clamp(left, element_bounds.right())
        } else {
            element_bounds.right()
        };
        let top = (origin.y + start_pos.y).clamp(element_bounds.top(), element_bounds.bottom());
        Some(Bounds::from_corners(
            point(left, top),
            point(
                (right + px(2.0)).min(element_bounds.right()),
                (top + layout.line_height).min(element_bounds.bottom()),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        pt: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let offset = self.byte_at_window_point(pt);
        Some(self.buffer.utf8_to_utf16(offset))
    }
}

#[cfg(feature = "gui")]
impl Render for TextField {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = active_palette();
        let is_focused = self.focus_handle.is_focused(window);
        let multiline = self.buffer.is_multiline();
        let line_height = Self::scaled_line_height(window);

        let key_ctx = if multiline {
            "MultilineTextField"
        } else {
            "TextField"
        };

        let border_color = if is_focused {
            palette.focus_ring.gpui()
        } else {
            palette.border.gpui()
        };

        let measure_entity = cx.entity();
        let paint_entity = cx.entity();
        let caret_color = if self.buffer.is_composing() {
            palette.warning.gpui()
        } else {
            palette.primary.gpui()
        };
        let code_editor = self.code_editor;

        let text_canvas = canvas(
            move |bounds, window, cx| {
                let field = measure_entity.read(cx);
                let key = field.make_layout_key(bounds, is_focused, window);
                if field.layout_key.as_ref() == Some(&key)
                    && let Some(cached) = field.layout.as_ref()
                {
                    return (Arc::clone(cached), None);
                }
                let built = Arc::new(field.build_layout(bounds, is_focused, window));
                let mut final_key = key;
                if field.buffer.is_multiline() {
                    final_key.scroll_y_bits = f32::from(built.pan.y).to_bits();
                }
                if field.code_editor {
                    final_key.code_pan_x_bits = f32::from(built.pan.x).to_bits();
                }
                (built, Some(final_key))
            },
            move |bounds, (layout, new_layout_key), window, cx| {
                let (focus_handle, show_caret, caret_pos) = {
                    let field = paint_entity.read(cx);
                    let sel_empty = field.buffer.selection_utf8().is_empty();
                    let pos = if is_focused && sel_empty {
                        if field.buffer.is_empty() {
                            Some(point(px(0.0), px(0.0)))
                        } else {
                            layout.position(field.buffer.cursor_utf8())
                        }
                    } else {
                        None
                    };
                    (field.focus_handle.clone(), pos.is_some(), pos)
                };

                window.handle_input(
                    &focus_handle,
                    ElementInputHandler::new(bounds, paint_entity.clone()),
                    cx,
                );

                let origin = bounds.origin - layout.pan;
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let lh = layout.line_height;
                    for field_line in &layout.lines {
                        let top = origin.y + field_line.top;
                        if top >= bounds.bottom() {
                            break;
                        }
                        if top + field_line.line.size(lh).height <= bounds.top() {
                            continue;
                        }
                        let anchor = point(origin.x, top);
                        let _ = field_line.line.paint_background(
                            anchor,
                            lh,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        let _ =
                            field_line
                                .line
                                .paint(anchor, lh, TextAlign::Left, None, window, cx);
                    }
                    if show_caret && let Some(pos) = caret_pos {
                        window.paint_quad(fill(
                            Bounds::new(origin + pos, size(px(1.5), lh)),
                            caret_color,
                        ));
                    }
                });
                if code_editor {
                    for (_, track, thumb) in layout.code_scrollbars() {
                        window.paint_quad(fill(track, palette.chrome.gpui()));
                        window.paint_quad(fill(thumb, palette.border_strong.gpui()));
                    }
                    let field = paint_entity.read(cx);
                    let gutter = Bounds::new(
                        point(bounds.origin.x - px(48.0), bounds.origin.y),
                        size(px(47.0), bounds.size.height),
                    );
                    let whitespace: Vec<_> = if field.code_whitespace {
                        layout
                            .lines
                            .iter()
                            .filter(|line| {
                                origin.y + line.top + layout.line_height > bounds.top()
                                    && origin.y + line.top < bounds.bottom()
                            })
                            .flat_map(|line| {
                                let text = field.text().get(line.start..).unwrap_or_default();
                                let text = &text[..code_shaping_limit(text)];
                                text.split('\n')
                                    .next()
                                    .unwrap_or_default()
                                    .char_indices()
                                    .filter_map(|(index, value)| {
                                        if !matches!(value, ' ' | '\t') {
                                            return None;
                                        }
                                        let start = line
                                            .line
                                            .position_for_index(index, layout.line_height)?;
                                        Some((
                                            origin
                                                + start
                                                + point(
                                                    px(2.0),
                                                    line.top + layout.line_height / 2.0,
                                                ),
                                            value == '\t',
                                        ))
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .take(2500)
                            .collect()
                    } else {
                        Vec::new()
                    };
                    if !whitespace.is_empty() {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            for (point, tab) in whitespace {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point,
                                        size(px(if tab { 5.0 } else { 2.0 }), px(1.0)),
                                    ),
                                    palette.subtle.gpui(),
                                ));
                            }
                        });
                    }
                    window.with_content_mask(Some(ContentMask { bounds: gutter }), |window| {
                        for entry in &layout.gutter_lines {
                            let y = origin.y + entry.top;
                            if y >= bounds.bottom() {
                                break;
                            }
                            if y + layout.line_height <= bounds.top() {
                                continue;
                            }
                            if let Some(marker) = entry.marker {
                                let color = match marker {
                                    gitrust_core::GutterMarkerKind::Added => {
                                        palette.success.gpui()
                                    }
                                    gitrust_core::GutterMarkerKind::Deleted => {
                                        palette.danger.gpui()
                                    }
                                    gitrust_core::GutterMarkerKind::Modified => {
                                        palette.primary.gpui()
                                    }
                                };
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(gutter.origin.x, y),
                                        size(px(2.0), layout.line_height),
                                    ),
                                    color,
                                ));
                            }
                            let _ = entry.shaped_number.paint(
                                point(bounds.origin.x - px(12.0) - entry.shaped_number.width, y),
                                layout.line_height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    });
                    if !layout.blame_lines.is_empty() && bounds.size.width >= px(320.0) {
                        let left = bounds.right() - px(120.0);
                        let rail = Bounds::new(
                            point(left, bounds.top()),
                            size(px(120.0), bounds.size.height),
                        );
                        window.with_content_mask(Some(ContentMask { bounds: rail }), |window| {
                            window.paint_quad(fill(rail, palette.chrome.gpui()));
                            for blame in &layout.blame_lines {
                                let y = origin.y + blame.top;
                                if y >= bounds.bottom() {
                                    break;
                                }
                                if y + layout.line_height <= bounds.top() {
                                    continue;
                                }
                                let _ = blame.shaped.paint(
                                    point(left + px(5.0), y),
                                    layout.line_height,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                            }
                        });
                    }
                }

                if let Some(new_key) = new_layout_key {
                    let new_scroll_y = layout.pan.y;
                    let new_pan_x = layout.pan.x;
                    paint_entity.update(cx, |field, _| {
                        if field.buffer.is_multiline() {
                            field.scroll_y = new_scroll_y;
                        }
                        if code_editor {
                            field.code_pan_x = new_pan_x;
                        }
                        field.layout = Some(layout);
                        field.layout_key = Some(new_key);
                    });
                }
            },
        );

        let box_height = self.custom_height.unwrap_or_else(|| {
            if multiline {
                (line_height * 3.2 + px(10.0)).max(px(52.0))
            } else {
                px(24.0)
            }
        });
        let canvas_height = if multiline {
            (box_height - px(10.0)).max(line_height * 2.0)
        } else {
            line_height
        };

        div()
            .key_context(if code_editor {
                "MultilineTextField CodeEditor"
            } else {
                key_ctx
            })
            .track_focus(&self.focus_handle)
            .relative()
            .w_full()
            .when(code_editor, |el| el.flex_1().min_h_0())
            .when(!code_editor, |el| el.h(box_height).flex_shrink_0())
            .px(px(7.0))
            .when(code_editor, |el| el.pl(px(55.0)))
            .when(multiline, |el| el.py(px(5.0)).flex().items_start())
            .when(!multiline, |el| el.flex().items_center())
            .rounded(px(5.0))
            .bg(palette.chrome.gpui())
            .border_1()
            .border_color(border_color)
            .text_xs()
            .text_color(palette.text.gpui())
            .cursor_text()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_scroll(cx.listener(Self::handle_scroll_wheel))
            .on_action(cx.listener(|this, _: &TfBackspace, _, cx| {
                if this.code_readonly {
                    return;
                }
                this.buffer.backspace(false);
                this.emit_change(cx);
            }))
            .on_action(cx.listener(|this, _: &TfBackspaceWord, _, cx| {
                if this.code_readonly {
                    return;
                }
                this.buffer.backspace(true);
                this.emit_change(cx);
            }))
            .on_action(cx.listener(|this, _: &TfDeleteForward, _, cx| {
                if this.code_readonly {
                    return;
                }
                this.buffer.delete_forward(false);
                this.emit_change(cx);
            }))
            .on_action(cx.listener(|this, _: &TfDeleteWord, _, cx| {
                if this.code_readonly {
                    return;
                }
                this.buffer.delete_forward(true);
                this.emit_change(cx);
            }))
            .on_action(cx.listener(|this, _: &TfLeft, _, cx| {
                this.buffer.move_left(false, false);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfRight, _, cx| {
                this.buffer.move_right(false, false);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfSelectLeft, _, cx| {
                this.buffer.move_left(true, false);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfSelectRight, _, cx| {
                this.buffer.move_right(true, false);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfWordLeft, _, cx| {
                this.buffer.move_left(false, true);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfWordRight, _, cx| {
                this.buffer.move_right(false, true);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfSelectWordLeft, _, cx| {
                this.buffer.move_left(true, true);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfSelectWordRight, _, cx| {
                this.buffer.move_right(true, true);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfUp, _, cx| {
                this.buffer.move_vertical(-1, false);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfDown, _, cx| {
                this.buffer.move_vertical(1, false);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfSelectUp, _, cx| {
                this.buffer.move_vertical(-1, true);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfSelectDown, _, cx| {
                this.buffer.move_vertical(1, true);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfHome, _, cx| {
                if this.code_editor {
                    let line = this.buffer.line_range_at(this.buffer.cursor_utf8());
                    let leading = this.text()[line.clone()]
                        .bytes()
                        .take_while(|byte| matches!(byte, b' ' | b'\t'))
                        .count();
                    let offset = if this.buffer.cursor_utf8() == line.start + leading {
                        line.start
                    } else {
                        line.start + leading
                    };
                    this.buffer.set_selection_utf8(offset..offset, false);
                } else {
                    this.buffer.move_home(false);
                }
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfEnd, _, cx| {
                this.buffer.move_end(false);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfSelectHome, _, cx| {
                this.buffer.move_home(true);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfSelectEnd, _, cx| {
                this.buffer.move_end(true);
                this.follow_caret = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfSubmitOrNewline, _, cx| {
                if this.buffer.is_composing() || this.code_readonly {
                    return;
                }
                if this.buffer.is_multiline() {
                    let indent = if this.code_editor {
                        let start = this.buffer.selection_utf8().start;
                        let line = this.buffer.line_range_at(start);
                        let prefix = &this.text()[line.start..start];
                        let leading = prefix
                            .bytes()
                            .take_while(|byte| matches!(byte, b' ' | b'\t'))
                            .count();
                        format!(
                            "\n{}{}",
                            &prefix[..leading],
                            if prefix.trim_end().ends_with(['{', '[', '(', ':']) {
                                "    "
                            } else {
                                ""
                            }
                        )
                    } else {
                        "\n".to_string()
                    };
                    this.buffer.replace_utf8(None, &indent);
                    this.emit_change(cx);
                } else {
                    cx.emit(TextFieldEvent::Submitted(this.buffer.text().to_string()));
                }
            }))
            .on_action(cx.listener(|this, _: &TfSelectAll, _, cx| {
                this.buffer.select_all();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TfCopy, _, cx| {
                if !this.buffer.selected_text().is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        this.buffer.selected_text().to_string(),
                    ));
                }
            }))
            .on_action(cx.listener(|this, _: &TfCut, _, cx| {
                if this.code_readonly {
                    return;
                }
                if let Some(cut) = this.buffer.cut() {
                    cx.write_to_clipboard(ClipboardItem::new_string(cut));
                    this.emit_change(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TfPaste, _, cx| {
                if this.code_readonly {
                    return;
                }
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(text) = item.text()
                {
                    this.buffer.replace_utf8(None, &text);
                    this.emit_change(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TfUndo, _, cx| {
                if this.code_readonly {
                    return;
                }
                if this.buffer.undo() {
                    this.emit_change(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TfRedo, _, cx| {
                if this.code_readonly {
                    return;
                }
                if this.buffer.redo() {
                    this.emit_change(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CodeIndent, _, cx| this.indent_code_lines(false, cx)))
            .on_action(cx.listener(|this, _: &CodeOutdent, _, cx| this.indent_code_lines(true, cx)))
            .on_action(cx.listener(|this, _: &CodeToggleBookmark, _, cx| {
                let (line, _, _) = this.caret_status();
                if !this.code_bookmarks.remove(&line) {
                    this.code_bookmarks.insert(line);
                }
                this.decorations_rev = this.decorations_rev.wrapping_add(1);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CodeNextBookmark, window, cx| {
                let (line, _, _) = this.caret_status();
                if let Some(&next) = this
                    .code_bookmarks
                    .range(line + 1..)
                    .next()
                    .or_else(|| this.code_bookmarks.first())
                {
                    this.go_to_code_line(next, window, cx);
                }
            }))
            .child(
                text_canvas
                    .w_full()
                    .when(code_editor, Styled::h_full)
                    .when(!code_editor, |el| el.h(canvas_height)),
            )
    }
}

#[cfg(all(test, feature = "gui"))]
mod tests {
    use gpui::{KeyBindingContextPredicate, Keystroke, OperatingSystem};

    #[test]
    fn all_text_field_keystrokes_and_contexts_parse_cleanly() {
        for ctx in ["TextField", "MultilineTextField", "CodeEditor"] {
            KeyBindingContextPredicate::parse(ctx)
                .unwrap_or_else(|e| panic!("invalid text field context `{ctx}`: {e}"));
        }

        let keystrokes = [
            "tab",
            "shift-tab",
            "shift-f3",
            "f3",
            "backspace",
            "delete",
            "left",
            "right",
            "shift-left",
            "shift-right",
            "enter",
            "up",
            "down",
            "shift-up",
            "shift-down",
            "home",
            "end",
            "shift-home",
            "shift-end",
            "cmd-a",
            "cmd-x",
            "cmd-c",
            "cmd-v",
            "cmd-left",
            "cmd-right",
            "cmd-shift-left",
            "cmd-shift-right",
            "alt-left",
            "alt-right",
            "alt-shift-left",
            "alt-shift-right",
            "alt-backspace",
            "alt-delete",
            "cmd-z",
            "cmd-shift-z",
            "ctrl-a",
            "ctrl-x",
            "ctrl-c",
            "ctrl-v",
            "ctrl-left",
            "ctrl-right",
            "ctrl-shift-left",
            "ctrl-shift-right",
            "ctrl-backspace",
            "ctrl-delete",
            "ctrl-z",
            "ctrl-shift-z",
            "ctrl-y",
        ];

        for os in [
            OperatingSystem::Windows,
            OperatingSystem::Mac,
            OperatingSystem::Linux,
        ] {
            for ks in keystrokes {
                Keystroke::parse_with_os(ks, os).unwrap_or_else(|e| {
                    panic!("invalid text field keystroke `{ks}` on {os:?}: {e}")
                });
            }
        }
    }
}
