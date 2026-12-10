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
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, ElementInputHandler, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    ScrollDelta, ScrollWheelEvent, SharedString, Styled, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, WrappedLine, actions, canvas, div, fill, point, prelude::FluentBuilder,
    px, rems, size,
};

#[cfg(feature = "gui")]
use crate::text_buffer::TextBuffer;
#[cfg(feature = "gui")]
use crate::theme::active_palette;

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
    ]
);

/// Registers platform-native `TextField` and `MultilineTextField` keybindings.
#[cfg(feature = "gui")]
#[allow(clippy::too_many_lines)]
pub fn register_text_field_keybindings(cx: &mut App) {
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
    for ctx in [CTX, MULTI] {
        bindings.extend([
            KeyBinding::new("backspace", TfBackspace, ctx),
            KeyBinding::new(backspace_word, TfBackspaceWord, ctx),
            KeyBinding::new("delete", TfDeleteForward, ctx),
            KeyBinding::new(delete_word, TfDeleteWord, ctx),
            KeyBinding::new("left", TfLeft, ctx),
            KeyBinding::new("right", TfRight, ctx),
            KeyBinding::new("shift-left", TfSelectLeft, ctx),
            KeyBinding::new("shift-right", TfSelectRight, ctx),
            KeyBinding::new(word_left, TfWordLeft, ctx),
            KeyBinding::new(word_right, TfWordRight, ctx),
            KeyBinding::new(select_word_left, TfSelectWordLeft, ctx),
            KeyBinding::new(select_word_right, TfSelectWordRight, ctx),
            KeyBinding::new(home, TfHome, ctx),
            KeyBinding::new(end, TfEnd, ctx),
            KeyBinding::new(select_home, TfSelectHome, ctx),
            KeyBinding::new(select_end, TfSelectEnd, ctx),
            KeyBinding::new("enter", TfSubmitOrNewline, ctx),
            KeyBinding::new(select_all, TfSelectAll, ctx),
            KeyBinding::new(cut, TfCut, ctx),
            KeyBinding::new(copy, TfCopy, ctx),
            KeyBinding::new(paste, TfPaste, ctx),
            KeyBinding::new(undo, TfUndo, ctx),
            KeyBinding::new(redo, TfRedo, ctx),
        ]);
        if cfg!(target_os = "macos") {
            bindings.extend([
                KeyBinding::new("home", TfHome, ctx),
                KeyBinding::new("end", TfEnd, ctx),
                KeyBinding::new("shift-home", TfSelectHome, ctx),
                KeyBinding::new("shift-end", TfSelectEnd, ctx),
            ]);
        } else {
            bindings.push(KeyBinding::new("ctrl-y", TfRedo, ctx));
        }
    }
    bindings.extend([
        KeyBinding::new("up", TfUp, MULTI),
        KeyBinding::new("down", TfDown, MULTI),
        KeyBinding::new("shift-up", TfSelectUp, MULTI),
        KeyBinding::new("shift-down", TfSelectDown, MULTI),
    ]);
    cx.bind_keys(bindings);
}

/// Events emitted by [`TextField`].
#[cfg(feature = "gui")]
#[derive(Debug, Clone)]
pub enum TextFieldEvent {
    Changed(String),
    Submitted(String),
}

#[cfg(feature = "gui")]
struct FieldLine {
    start: usize,
    top: Pixels,
    line: WrappedLine,
}

#[cfg(feature = "gui")]
struct FieldLayout {
    bounds: Bounds<Pixels>,
    lines: Vec<FieldLine>,
    pan: Point<Pixels>,
    line_height: Pixels,
    content_height: Pixels,
}

#[cfg(feature = "gui")]
impl FieldLayout {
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
pub struct TextField {
    buffer: TextBuffer,
    placeholder: SharedString,
    focus_handle: FocusHandle,
    monospace: bool,
    custom_height: Option<Pixels>,
    layout: Option<FieldLayout>,
    dragging: bool,
    scroll_y: Pixels,
    follow_caret: bool,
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
            dragging: false,
            scroll_y: px(0.0),
            follow_caret: true,
        }
    }

    pub fn with_monospace(mut self, monospace: bool) -> Self {
        self.monospace = monospace;
        self
    }

    pub fn set_height(&mut self, height: Option<Pixels>, cx: &mut Context<Self>) {
        if self.custom_height != height {
            self.custom_height = height;
            self.layout = None;
            cx.notify();
        }
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder.into();
        self.layout = None;
        cx.notify();
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    pub fn is_composing(&self) -> bool {
        self.buffer.is_composing()
    }

    pub fn set_text(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        self.buffer.set_text(value);
        self.layout = None;
        self.follow_caret = true;
        cx.emit(TextFieldEvent::Changed(self.buffer.text().to_string()));
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_text("", cx);
    }

    pub fn focus(&self, window: &mut Window) {
        self.focus_handle.focus(window);
    }

    fn emit_change(&mut self, cx: &mut Context<Self>) {
        self.layout = None;
        self.follow_caret = true;
        cx.emit(TextFieldEvent::Changed(self.buffer.text().to_string()));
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
        self.focus_handle.focus(window);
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
        if !self.dragging {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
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
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.buffer.is_multiline() {
            return;
        }
        let line_h = Self::scaled_line_height(window);
        let delta_y: Pixels = match event.delta {
            ScrollDelta::Pixels(p) => p.y,
            ScrollDelta::Lines(l) => line_h * l.y * 2.0,
        };
        let max_y = self.layout.as_ref().map_or(px(0.0), |l| {
            (l.content_height - l.bounds.size.height).max(px(0.0))
        });
        self.scroll_y = (self.scroll_y - delta_y).clamp(px(0.0), max_y);
        self.follow_caret = false;
        cx.notify();
        cx.stop_propagation();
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
        let wrap = self
            .buffer
            .is_multiline()
            .then_some((bounds.size.width - px(2.0)).max(px(1.0)));

        let selection = self.buffer.selection_utf8();
        let marked = self.buffer.marked_range_utf8();
        let mut start = 0usize;
        let mut top = px(0.0);
        let mut lines = Vec::new();

        for seg in display.split('\n') {
            let end = start + seg.len();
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
                let mut cuts = [
                    start,
                    end,
                    selection.start.clamp(start, end),
                    selection.end.clamp(start, end),
                    mark_start.clamp(start, end),
                    mark_end.clamp(start, end),
                ];
                cuts.sort_unstable();
                cuts.windows(2)
                    .filter(|w| w[0] < w[1])
                    .map(|w| {
                        let offset = w[0];
                        let in_sel = focused && selection.contains(&offset);
                        let in_mark = mark_start <= offset && offset < mark_end;
                        TextRun {
                            len: w[1] - offset,
                            font: style.font(),
                            color: palette.text.gpui().into(),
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
            start = end + 1;
        }

        let mut layout = FieldLayout {
            bounds,
            lines,
            pan: point(px(0.0), px(0.0)),
            line_height,
            content_height: top,
        };

        let previous_pan = self.layout.as_ref().map_or(layout.pan, |prev| prev.pan);
        let caret = self.buffer.cursor_utf8();
        let max_y = (top - bounds.size.height).max(px(0.0));

        if self.buffer.is_multiline() {
            let base_y = self.scroll_y.clamp(px(0.0), max_y);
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
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

        let text_canvas = canvas(
            move |bounds, window, cx| {
                measure_entity
                    .read(cx)
                    .build_layout(bounds, is_focused, window)
            },
            move |bounds, layout, window, cx| {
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

                let new_scroll_y = layout.pan.y;
                paint_entity.update(cx, |field, _| {
                    if field.buffer.is_multiline() {
                        field.scroll_y = new_scroll_y;
                    }
                    field.layout = Some(layout);
                });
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
            .key_context(key_ctx)
            .track_focus(&self.focus_handle)
            .relative()
            .w_full()
            .h(box_height)
            .flex_shrink_0()
            .px(px(7.0))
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
            .on_scroll_wheel(cx.listener(Self::handle_scroll_wheel))
            .on_action(cx.listener(|this, _: &TfBackspace, _, cx| {
                this.buffer.backspace(false);
                this.emit_change(cx);
            }))
            .on_action(cx.listener(|this, _: &TfBackspaceWord, _, cx| {
                this.buffer.backspace(true);
                this.emit_change(cx);
            }))
            .on_action(cx.listener(|this, _: &TfDeleteForward, _, cx| {
                this.buffer.delete_forward(false);
                this.emit_change(cx);
            }))
            .on_action(cx.listener(|this, _: &TfDeleteWord, _, cx| {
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
                this.buffer.move_home(false);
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
                if this.buffer.is_composing() {
                    return;
                }
                if this.buffer.is_multiline() {
                    this.buffer.replace_utf8(None, "\n");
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
                if let Some(cut) = this.buffer.cut() {
                    cx.write_to_clipboard(ClipboardItem::new_string(cut));
                    this.emit_change(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TfPaste, _, cx| {
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(text) = item.text()
                {
                    this.buffer.replace_utf8(None, &text);
                    this.emit_change(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TfUndo, _, cx| {
                if this.buffer.undo() {
                    this.emit_change(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TfRedo, _, cx| {
                if this.buffer.redo() {
                    this.emit_change(cx);
                }
            }))
            .child(text_canvas.w_full().h(canvas_height))
    }
}
