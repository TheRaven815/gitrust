//! Isolated `QuickPickerView` GPUI entity for Command Palette, Repo Picker, and Branch Picker.
//!
//! Owning its query `TextField`, filtered row indices, selection cursor, and scroll handle inside
//! a dedicated GPUI entity guarantees that search typing and keyboard navigation (`↑`/`↓`/`PgUp`/`PgDn`)
//! repaint ONLY the compact picker overlay instead of the entire 3-column cockpit workspace.

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Render,
    ScrollHandle, StatefulInteractiveElement, Styled, Subscription, Window, div,
    prelude::FluentBuilder, px,
};

use gitrust_core::{Locale, active_locale};

use crate::components::overlays::{
    CommandId, PickerRow, QuickPickerKind, filter_picker_row_indices,
};
use crate::strings::UiStrings;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::active_palette;

const QUICK_PICKER_MAX_VISIBLE_ROWS: usize = 200;

/// Events emitted by [`QuickPickerView`] back to `CockpitWorkspace`.
#[derive(Debug, Clone)]
pub(crate) enum QuickPickerEvent {
    Select(CommandId),
    Dismiss,
}

/// Isolated GPUI view entity for the quick-switch / command-palette popover.
pub(crate) struct QuickPickerView {
    kind: QuickPickerKind,
    input: Entity<TextField>,
    scroll: ScrollHandle,
    all_rows: Vec<PickerRow>,
    filtered: Vec<usize>,
    total_matches: usize,
    selected_row: usize,
    _input_sub: Subscription,
}

impl EventEmitter<QuickPickerEvent> for QuickPickerView {}

impl QuickPickerView {
    pub(crate) fn new(placeholder: &str, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextField::new(placeholder, false, cx));
        let input_sub = cx.subscribe(&input, |this, field, event, cx| match event {
            TextFieldEvent::Changed(_) => {
                let query = field.read(cx).text().to_string();
                this.refresh_filter(&query);
                this.selected_row = 0;
                cx.notify();
            }
            TextFieldEvent::Submitted(_) => {
                this.confirm_selected(cx);
            }
            TextFieldEvent::GutterMarkerClicked(_) => {}
        });
        Self {
            kind: QuickPickerKind::CommandPalette,
            input,
            scroll: ScrollHandle::new(),
            all_rows: Vec::new(),
            filtered: Vec::new(),
            total_matches: 0,
            selected_row: 0,
            _input_sub: input_sub,
        }
    }

    pub(crate) fn input_focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }

    pub(crate) fn set_placeholder(&mut self, placeholder: &str, cx: &mut Context<Self>) {
        self.input
            .update(cx, |f, cx| f.set_placeholder(placeholder, cx));
    }

    pub(crate) fn open(
        &mut self,
        kind: QuickPickerKind,
        placeholder: &str,
        rows: Vec<PickerRow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.kind = kind;
        self.all_rows = rows;
        self.selected_row = 0;
        self.input.update(cx, |field, cx| {
            field.set_placeholder(placeholder, cx);
            field.clear(cx);
            field.focus(window, cx);
        });
        self.refresh_filter("");
        cx.notify();
    }

    fn refresh_filter(&mut self, query: &str) {
        let mut indices = filter_picker_row_indices(query, &self.all_rows);
        self.total_matches = indices.len();
        indices.truncate(QUICK_PICKER_MAX_VISIBLE_ROWS);
        self.filtered = indices;
        self.scroll.scroll_to_item(0);
    }

    fn confirm_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(cmd) = self
            .filtered
            .get(self.selected_row)
            .and_then(|&row_idx| self.all_rows.get(row_idx))
            .map(|row| row.id.clone())
        {
            cx.emit(QuickPickerEvent::Select(cmd));
        } else {
            cx.emit(QuickPickerEvent::Dismiss);
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.filtered.len();
        match event.keystroke.key.as_str() {
            "up" if len > 0 => {
                self.selected_row = if self.selected_row == 0 {
                    len - 1
                } else {
                    self.selected_row - 1
                };
                self.scroll.scroll_to_item(self.selected_row);
                cx.notify();
                cx.stop_propagation();
            }
            "down" if len > 0 => {
                self.selected_row = (self.selected_row + 1) % len;
                self.scroll.scroll_to_item(self.selected_row);
                cx.notify();
                cx.stop_propagation();
            }
            "pageup" if len > 0 => {
                self.selected_row = self.selected_row.saturating_sub(8);
                self.scroll.scroll_to_item(self.selected_row);
                cx.notify();
                cx.stop_propagation();
            }
            "pagedown" if len > 0 => {
                self.selected_row = (self.selected_row + 8).min(len - 1);
                self.scroll.scroll_to_item(self.selected_row);
                cx.notify();
                cx.stop_propagation();
            }
            "enter" => {
                self.confirm_selected(cx);
                cx.stop_propagation();
            }
            "escape" => {
                cx.emit(QuickPickerEvent::Dismiss);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

impl Render for QuickPickerView {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = active_palette();
        let locale = active_locale();
        let strings = UiStrings::for_locale(locale);
        let is_tr = locale == Locale::Tr;
        let title = match self.kind {
            QuickPickerKind::CommandPalette => strings.command_palette_title,
            QuickPickerKind::RepoPicker => strings.tab_repos,
            QuickPickerKind::BranchPicker => strings.branches_drawer_title,
        };

        let mut rows_col = div()
            .id("quick-picker-rows")
            .w_full()
            .max_h(px(300.0))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .gap(px(1.0));

        if self.filtered.is_empty() {
            rows_col = rows_col.child(
                div()
                    .p(px(8.0))
                    .text_xs()
                    .text_color(palette.subtle.gpui())
                    .child(strings.no_matches),
            );
        } else {
            for (idx, &row_idx) in self.filtered.iter().enumerate() {
                let Some(row) = self.all_rows.get(row_idx) else {
                    continue;
                };
                let is_sel = idx == self.selected_row;
                let cmd = row.id.clone();
                rows_col = rows_col.child(
                    div()
                        .id(("picker-row", idx))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .bg(if is_sel {
                            palette.active.gpui()
                        } else {
                            gpui::rgba(0x0000_0000)
                        })
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |_this, _, _, cx| {
                            cx.emit(QuickPickerEvent::Select(cmd.clone()));
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .min_w_0()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(if row.active {
                                            gpui::FontWeight::BOLD
                                        } else {
                                            gpui::FontWeight::NORMAL
                                        })
                                        .text_color(if row.active {
                                            palette.primary.gpui()
                                        } else {
                                            palette.text.gpui()
                                        })
                                        .truncate()
                                        .child(row.primary.clone()),
                                )
                                .when_some(row.secondary.clone(), |el, sec| {
                                    el.child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.subtle.gpui())
                                            .truncate()
                                            .child(sec),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .flex_shrink_0()
                                .when_some(row.badge.clone(), |el, badge| {
                                    el.child(
                                        div()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded(px(4.0))
                                            .bg(palette.card.gpui())
                                            .font_family(crate::theme::active_code_font())
                                            .text_xs()
                                            .text_color(palette.muted.gpui())
                                            .child(badge),
                                    )
                                })
                                .when_some(row.shortcut.clone(), |el, sc| {
                                    el.child(
                                        div()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded(px(4.0))
                                            .bg(palette.chrome.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .font_family(crate::theme::active_code_font())
                                            .text_xs()
                                            .text_color(palette.muted.gpui())
                                            .child(sc),
                                    )
                                }),
                        ),
                );
            }
            let hidden = self.total_matches.saturating_sub(self.filtered.len());
            if hidden > 0 {
                rows_col = rows_col.child(
                    div()
                        .px(px(8.0))
                        .py(px(4.0))
                        .text_xs()
                        .text_color(palette.subtle.gpui())
                        .child(if is_tr {
                            format!("+{hidden} eşleşme daha — daraltmak için yazın")
                        } else {
                            format!("+{hidden} more matches — type to refine")
                        }),
                );
            }
        }

        div()
            .id("quick-picker-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::rgba(0x00_00_00_66))
            .flex()
            .items_start()
            .justify_center()
            .pt(px(42.0))
            .px(px(14.0))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _, _, cx| {
                    cx.emit(QuickPickerEvent::Dismiss);
                }),
            )
            .child(
                div()
                    .id("quick-picker-card")
                    .w_full()
                    .max_w(px(480.0))
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.muted.gpui())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_color(palette.subtle.gpui())
                                    .child("↑↓ · Enter · Esc"),
                            ),
                    )
                    .child(self.input.clone())
                    .child(rows_col),
            )
    }
}
