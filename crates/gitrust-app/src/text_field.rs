//! Custom GPUI single-line and multi-line `TextField` view backed by [`TextBuffer`].
//!
//! Features:
//! - Full OS IME composition (`EntityInputHandler` + `ElementInputHandler`)
//! - Undo / redo (`Ctrl+Z` / `Ctrl+Y` / `Ctrl+Shift+Z`)
//! - Text selection, word-wise navigation, `Ctrl+A` / `Ctrl+C` / `Ctrl+X` / `Ctrl+V`
//! - Scoped key context (`"TextField"` / `"MultilineTextField"`) so global shortcuts don't clash
//! - Emits [`TextFieldEvent::Changed`] and [`TextFieldEvent::Submitted`]

#[cfg(feature = "gui")]
use std::ops::Range;

#[cfg(feature = "gui")]
use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, Pixels, Point, Render, SharedString, Styled, UTF16Selection, Window, canvas,
    div, px,
};

#[cfg(feature = "gui")]
use crate::text_buffer::TextBuffer;
#[cfg(feature = "gui")]
use crate::theme::active_palette;

/// Events emitted by [`TextField`].
#[cfg(feature = "gui")]
#[derive(Debug, Clone)]
pub enum TextFieldEvent {
    Changed(String),
    Submitted(String),
}

/// Interactive single-line or multi-line text input view.
#[cfg(feature = "gui")]
pub struct TextField {
    buffer: TextBuffer,
    placeholder: SharedString,
    focus_handle: FocusHandle,
    monospace: bool,
    last_bounds: Option<Bounds<Pixels>>,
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
            last_bounds: None,
        }
    }

    pub fn with_monospace(mut self, monospace: bool) -> Self {
        self.monospace = monospace;
        self
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    pub fn set_text(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        self.buffer.set_text(value);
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
        cx.emit(TextFieldEvent::Changed(self.buffer.text().to_string()));
        cx.notify();
    }

    #[allow(clippy::too_many_lines)]
    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let primary = mods.secondary();

        if primary {
            match key {
                "a" => {
                    self.buffer.select_all();
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "c" => {
                    if !self.buffer.selected_text().is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            self.buffer.selected_text().to_string(),
                        ));
                    }
                    cx.stop_propagation();
                    return;
                }
                "x" => {
                    if let Some(cut) = self.buffer.cut() {
                        cx.write_to_clipboard(ClipboardItem::new_string(cut));
                        self.emit_change(cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "v" => {
                    if let Some(item) = cx.read_from_clipboard()
                        && let Some(text) = item.text()
                    {
                        self.buffer.replace_utf8(None, &text);
                        self.emit_change(cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "z" => {
                    let changed = if mods.shift {
                        self.buffer.redo()
                    } else {
                        self.buffer.undo()
                    };
                    if changed {
                        self.emit_change(cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "y" => {
                    if self.buffer.redo() {
                        self.emit_change(cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "backspace" => {
                    self.buffer.backspace(true);
                    self.emit_change(cx);
                    cx.stop_propagation();
                    return;
                }
                "delete" => {
                    self.buffer.delete_forward(true);
                    self.emit_change(cx);
                    cx.stop_propagation();
                    return;
                }
                "left" => {
                    self.buffer.move_left(mods.shift, true);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "right" => {
                    self.buffer.move_right(mods.shift, true);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                // Let `Ctrl+Enter` / `Ctrl+Shift+Enter` bubble up to workspace Commit actions!
                _ => return,
            }
        }

        match key {
            "backspace" => {
                self.buffer.backspace(false);
                self.emit_change(cx);
                cx.stop_propagation();
            }
            "delete" => {
                self.buffer.delete_forward(false);
                self.emit_change(cx);
                cx.stop_propagation();
            }
            "left" => {
                self.buffer.move_left(mods.shift, false);
                cx.notify();
                cx.stop_propagation();
            }
            "right" => {
                self.buffer.move_right(mods.shift, false);
                cx.notify();
                cx.stop_propagation();
            }
            "up" if self.buffer.is_multiline() => {
                self.buffer.move_vertical(-1, mods.shift);
                cx.notify();
                cx.stop_propagation();
            }
            "down" if self.buffer.is_multiline() => {
                self.buffer.move_vertical(1, mods.shift);
                cx.notify();
                cx.stop_propagation();
            }
            "home" => {
                self.buffer.move_home(mods.shift);
                cx.notify();
                cx.stop_propagation();
            }
            "end" => {
                self.buffer.move_end(mods.shift);
                cx.notify();
                cx.stop_propagation();
            }
            "enter" => {
                if self.buffer.is_multiline() {
                    self.buffer.replace_utf8(None, "\n");
                    self.emit_change(cx);
                } else {
                    cx.emit(TextFieldEvent::Submitted(self.buffer.text().to_string()));
                }
                cx.stop_propagation();
            }
            _ => {}
        }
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
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.buffer.utf8_to_utf16(self.buffer.cursor_utf8()))
    }
}

#[cfg(feature = "gui")]
impl Render for TextField {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = active_palette();
        let is_focused = self.focus_handle.is_focused(window);
        let entity = cx.entity();
        let focus_handle = self.focus_handle.clone();
        let text = self.buffer.text().to_string();
        let sel = self.buffer.selection_utf8();
        let marked = self.buffer.marked_range_utf8();
        let caret = self.buffer.cursor_utf8();
        let multiline = self.buffer.is_multiline();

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

        // Invisible overlay canvas registers GPUI's native IME `ElementInputHandler` on every paint.
        let entity_for_bounds = entity.clone();
        let ime_hook = canvas(
            move |bounds, _window, cx| {
                entity_for_bounds.update(cx, |this, _| {
                    this.last_bounds = Some(bounds);
                });
                bounds
            },
            move |bounds, _, window, cx| {
                window.handle_input(
                    &focus_handle,
                    ElementInputHandler::new(bounds, entity.clone()),
                    cx,
                );
            },
        )
        .size_full()
        .absolute()
        .top_0()
        .left_0();

        let mut container = div()
            .key_context(key_ctx)
            .track_focus(&self.focus_handle)
            .relative()
            .w_full()
            .px(px(7.0))
            .rounded(px(5.0))
            .bg(palette.chrome.gpui())
            .border_1()
            .border_color(border_color)
            .text_xs()
            .text_color(palette.text.gpui())
            .cursor_text()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev, window, cx| {
                    this.focus_handle.focus(window);
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(Self::handle_key_down));

        if multiline {
            container = container.py(px(5.0)).min_h(px(44.0));
        } else {
            container = container.h(px(24.0)).flex_shrink_0().flex().items_center();
        }

        if self.monospace {
            container = container.font_family(crate::theme::active_code_font());
        }

        if text.is_empty() {
            container = container.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .child(if is_focused {
                        div()
                            .w(px(1.5))
                            .h(px(13.0))
                            .mr(px(1.0))
                            .flex_shrink_0()
                            .bg(palette.primary.gpui())
                    } else {
                        div()
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(palette.subtle.gpui())
                            .child(self.placeholder.clone()),
                    ),
            );
        } else {
            // Render text split into before-selection / selection / after-selection with live caret
            // and IME marked-text indicator.
            let before = text[..sel.start].to_string();
            let selected = text[sel.clone()].to_string();
            let after = text[sel.end..].to_string();
            let has_selection = !sel.is_empty();
            let has_marked = marked.is_some();

            let mut row = div().flex().items_center().w_full().min_w_0();
            if multiline {
                row = row.flex_wrap();
            } else {
                row = row.overflow_hidden().whitespace_nowrap();
            }
            if !before.is_empty() {
                row = row.child(before);
            }
            if has_selection {
                row = row.child(
                    div()
                        .bg(palette.select_soft.gpui())
                        .rounded(px(2.0))
                        .child(selected),
                );
            } else if is_focused {
                let caret_color = if has_marked {
                    palette.warning.gpui()
                } else {
                    palette.primary.gpui()
                };
                row = row.child(div().w(px(1.5)).h(px(13.0)).bg(caret_color));
            }
            if !after.is_empty() {
                row = row.child(after);
            }
            let _ = caret;
            container = container.child(row);
        }

        container.child(ime_hook)
    }
}
