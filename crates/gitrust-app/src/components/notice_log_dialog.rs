//! Isolated `NoticeLogDialogView` GPUI entity for the bottom-right notifications & errors drawer.
//!
//! Filtering between All / Errors / Warnings, dismissing individual notices, clearing entries,
//! and live updates from `HoveredHintBar` repaint ONLY this entity rather than the entire cockpit.

use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window, div,
    prelude::FluentBuilder, px,
};

use gitrust_core::{Locale, active_locale};

use crate::components::overlays::NoticeLogFilter;
use crate::components::status_bar::{HoveredHintBar, NoticeLevel};
use crate::components::ui_icons::{UiIcon, render_ui_icon};
use crate::theme::active_palette;

/// Events emitted by [`NoticeLogDialogView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoticeLogDialogEvent {
    Dismiss,
}

/// Isolated GPUI view entity for the Notifications & Errors log drawer.
pub(crate) struct NoticeLogDialogView {
    filter: NoticeLogFilter,
    status_bar: Entity<HoveredHintBar>,
    _bar_sub: Subscription,
}

impl EventEmitter<NoticeLogDialogEvent> for NoticeLogDialogView {}

impl NoticeLogDialogView {
    pub(crate) fn new(status_bar: Entity<HoveredHintBar>, cx: &mut Context<Self>) -> Self {
        let bar_sub = cx.observe(&status_bar, |_, _, cx| {
            cx.notify();
        });
        Self {
            filter: NoticeLogFilter::All,
            status_bar,
            _bar_sub: bar_sub,
        }
    }

    pub(crate) fn set_filter(&mut self, filter: NoticeLogFilter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            cx.notify();
        }
    }

    pub(crate) const fn filter(&self) -> NoticeLogFilter {
        self.filter
    }
}

impl Render for NoticeLogDialogView {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = active_palette();
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;
        let now_secs = gitrust_core::current_unix_secs();
        let filter = self.filter;

        let (total_count, error_count, warning_count, filtered) = {
            let state = self.status_bar.read(cx).state();
            let total_count = state.entries.len();
            let error_count = state.error_count;
            let warning_count = state
                .entries
                .iter()
                .filter(|e| e.level == NoticeLevel::Warning)
                .count();
            let filtered: Vec<_> = state
                .entries
                .iter()
                .rev()
                .filter(|e| match filter {
                    NoticeLogFilter::All => true,
                    NoticeLogFilter::Errors => e.level == NoticeLevel::Error,
                    NoticeLogFilter::Warnings => e.level == NoticeLevel::Warning,
                })
                .cloned()
                .collect();
            (total_count, error_count, warning_count, filtered)
        };

        let filter_pill =
            |id: &'static str, target: NoticeLogFilter, label: String, accent: gpui::Rgba| {
                let active = filter == target;
                div()
                    .id(id)
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .bg(if active {
                        palette.active.gpui()
                    } else {
                        palette.card.gpui()
                    })
                    .border_1()
                    .border_color(if active {
                        accent
                    } else {
                        palette.border.gpui()
                    })
                    .text_size(px(11.0))
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .text_color(if active { accent } else { palette.muted.gpui() })
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_filter(target, cx);
                    }))
                    .child(label)
            };

        let mut list = div()
            .id("notice-log-list")
            .w_full()
            .max_h(px(340.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pr(px(2.0));

        if filtered.is_empty() {
            list = list.child(
                div()
                    .w_full()
                    .py(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(palette.subtle.gpui())
                    .child(match (filter, is_tr) {
                        (NoticeLogFilter::Errors, true) => "Kayıtlı hata yok.",
                        (NoticeLogFilter::Errors, false) => "No recorded errors.",
                        (NoticeLogFilter::Warnings, true) => "Kayıtlı uyarı yok.",
                        (NoticeLogFilter::Warnings, false) => "No recorded warnings.",
                        (NoticeLogFilter::All, true) => "Henüz kayıtlı bildirim yok.",
                        (NoticeLogFilter::All, false) => "No notifications yet.",
                    }),
            );
        } else {
            for entry in filtered {
                let (icon, accent, badge_label) = match entry.level {
                    NoticeLevel::Error => (
                        UiIcon::Warning,
                        palette.danger.gpui(),
                        if is_tr { "Hata" } else { "Error" },
                    ),
                    NoticeLevel::Warning => (
                        UiIcon::Warning,
                        palette.warning.gpui(),
                        if is_tr { "Uyarı" } else { "Warning" },
                    ),
                    NoticeLevel::Success => (
                        UiIcon::Check,
                        palette.success.gpui(),
                        if is_tr { "Başarılı" } else { "Success" },
                    ),
                    NoticeLevel::Info => (
                        UiIcon::Info,
                        palette.remote.gpui(),
                        if is_tr { "Bilgi" } else { "Info" },
                    ),
                };
                let time_label = gitrust_core::format_relative_timestamp(
                    entry.timestamp_unix,
                    now_secs,
                    "",
                    locale,
                );
                let copy_payload = entry
                    .detail
                    .clone()
                    .unwrap_or_else(|| entry.summary.clone());
                let entry_id = entry.id;

                let mut card = div()
                    .id(("notice-entry", entry_id))
                    .w_full()
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(if entry.level == NoticeLevel::Error {
                        palette.danger.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(render_ui_icon(icon, 12.0, accent))
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(accent)
                                            .child(badge_label),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(palette.subtle.gpui())
                                            .child(time_label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .id(("notice-copy", entry_id))
                                            .px(px(5.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .bg(palette.chrome.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .hover(|s| s.bg(palette.hover.gpui()))
                                            .flex()
                                            .items_center()
                                            .gap(px(3.0))
                                            .text_size(px(10.0))
                                            .text_color(palette.muted.gpui())
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |_this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copy_payload.clone(),
                                                ));
                                            }))
                                            .child(render_ui_icon(
                                                UiIcon::Copy,
                                                10.0,
                                                palette.muted.gpui(),
                                            ))
                                            .child(if is_tr { "Kopyala" } else { "Copy" }),
                                    )
                                    .child(
                                        div()
                                            .id(("notice-dismiss", entry_id))
                                            .px(px(4.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .hover(|s| s.bg(palette.hover.gpui()))
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.status_bar.update(cx, |bar, cx| {
                                                    bar.remove_notice(entry_id, cx);
                                                });
                                            }))
                                            .child(render_ui_icon(
                                                UiIcon::Close,
                                                10.0,
                                                palette.subtle.gpui(),
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .child(entry.summary),
                    );

                if let Some(detail) = entry.detail {
                    card = card.child(
                        div()
                            .id(("notice-detail", entry_id))
                            .w_full()
                            .max_h(px(140.0))
                            .overflow_y_scroll()
                            .px(px(7.0))
                            .py(px(5.0))
                            .rounded(px(4.0))
                            .bg(palette.chrome.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .font_family(crate::theme::active_code_font())
                            .text_size(px(10.5))
                            .text_color(palette.muted.gpui())
                            .child(detail),
                    );
                }

                list = list.child(card);
            }
        }

        div()
            .id("notice-log-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::rgba(0x00_00_00_30))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _, _, cx| {
                    cx.emit(NoticeLogDialogEvent::Dismiss);
                }),
            )
            .child(
                div()
                    .id("notice-log-drawer")
                    .absolute()
                    .bottom(px(28.0))
                    .right(px(10.0))
                    .w(px(540.0))
                    .max_h(px(460.0))
                    .p(px(12.0))
                    .rounded(px(8.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(render_ui_icon(
                                        if error_count > 0 {
                                            UiIcon::Warning
                                        } else {
                                            UiIcon::Info
                                        },
                                        14.0,
                                        if error_count > 0 {
                                            palette.danger.gpui()
                                        } else {
                                            palette.primary.gpui()
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(palette.text.gpui())
                                            .child(if is_tr {
                                                "Bildirimler ve Hatalar"
                                            } else {
                                                "Notifications & Errors"
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .id("notice-log-close-btn")
                                    .p(px(4.0))
                                    .rounded(px(4.0))
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|_this, _, _, cx| {
                                        cx.emit(NoticeLogDialogEvent::Dismiss);
                                    }))
                                    .child(render_ui_icon(
                                        UiIcon::Close,
                                        12.0,
                                        palette.muted.gpui(),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(filter_pill(
                                        "notice-filter-all",
                                        NoticeLogFilter::All,
                                        if is_tr {
                                            format!("Tümü ({total_count})")
                                        } else {
                                            format!("All ({total_count})")
                                        },
                                        palette.primary.gpui(),
                                    ))
                                    .child(filter_pill(
                                        "notice-filter-errors",
                                        NoticeLogFilter::Errors,
                                        if is_tr {
                                            format!("Hatalar ({error_count})")
                                        } else {
                                            format!("Errors ({error_count})")
                                        },
                                        palette.danger.gpui(),
                                    ))
                                    .child(filter_pill(
                                        "notice-filter-warnings",
                                        NoticeLogFilter::Warnings,
                                        if is_tr {
                                            format!("Uyarılar ({warning_count})")
                                        } else {
                                            format!("Warnings ({warning_count})")
                                        },
                                        palette.warning.gpui(),
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .when(
                                        filter == NoticeLogFilter::Errors && error_count > 0,
                                        |el| {
                                            el.child(
                                                div()
                                                    .id("notice-clear-errors-btn")
                                                    .px(px(7.0))
                                                    .py(px(3.0))
                                                    .rounded(px(5.0))
                                                    .bg(palette.card.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .hover(|s| s.bg(palette.hover.gpui()))
                                                    .text_size(px(10.5))
                                                    .text_color(palette.danger.gpui())
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.status_bar.update(cx, |bar, cx| {
                                                            bar.clear_errors(cx);
                                                        });
                                                    }))
                                                    .child(if is_tr {
                                                        "Hataları Temizle"
                                                    } else {
                                                        "Clear Errors"
                                                    }),
                                            )
                                        },
                                    )
                                    .when(total_count > 0, |el| {
                                        el.child(
                                            div()
                                                .id("notice-clear-all-btn")
                                                .px(px(7.0))
                                                .py(px(3.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .hover(|s| s.bg(palette.hover.gpui()))
                                                .text_size(px(10.5))
                                                .text_color(palette.muted.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.status_bar.update(cx, |bar, cx| {
                                                        bar.clear_notices(cx);
                                                    });
                                                }))
                                                .child(if is_tr {
                                                    "Tümünü Temizle"
                                                } else {
                                                    "Clear All"
                                                }),
                                        )
                                    }),
                            ),
                    )
                    .child(list),
            )
    }
}
