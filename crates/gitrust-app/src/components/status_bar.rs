//! Isolated `HoveredHintBar` GPUI entity for the bottom status bar.
//!
//! Because hover hints update ONLY this entity (`cx.notify()` on `HoveredHintBar`), moving the
//! pointer across hundreds of buttons, files, or commit rows never repaints the main cockpit
//! window — keeping frame times sub-millisecond even on large repositories.

#[cfg(feature = "gui")]
use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, Render, SharedString, Styled, Window,
    div, px,
};

#[cfg(feature = "gui")]
use gitrust_core::active_locale;

#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::strings::UiStrings;
#[cfg(feature = "gui")]
use crate::theme::active_palette;

/// Severity level for status-bar notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// Snapshot of bottom status bar state.
#[derive(Debug, Clone)]
pub struct StatusBarState {
    pub hovered_hint: Option<String>,
    pub active_worktree_path: String,
    pub active_bg_tasks: usize,
    pub active_bg_label: Option<String>,
    pub notice_count: usize,
    pub error_count: usize,
    pub last_notice: Option<(NoticeLevel, String)>,
    pub zoom_percent: u16,
}

impl Default for StatusBarState {
    fn default() -> Self {
        Self {
            hovered_hint: None,
            active_worktree_path: String::new(),
            active_bg_tasks: 0,
            active_bg_label: None,
            notice_count: 0,
            error_count: 0,
            last_notice: None,
            zoom_percent: 100,
        }
    }
}

/// Isolated GPUI view entity for the bottom status bar.
#[derive(Debug, Default)]
pub struct HoveredHintBar {
    state: StatusBarState,
}

impl HoveredHintBar {
    pub fn new(worktree_path: impl Into<String>, zoom_percent: u16) -> Self {
        Self {
            state: StatusBarState {
                active_worktree_path: worktree_path.into(),
                zoom_percent,
                ..StatusBarState::default()
            },
        }
    }

    pub fn state(&self) -> &StatusBarState {
        &self.state
    }

    /// Updates only the hover hint text; skips notification when unchanged to avoid idle redraws.
    #[cfg(feature = "gui")]
    pub fn set_hover_hint(&mut self, hint: Option<String>, cx: &mut Context<Self>) {
        if self.state.hovered_hint != hint {
            self.state.hovered_hint = hint;
            cx.notify();
        }
    }

    #[cfg(feature = "gui")]
    pub fn set_worktree_path(&mut self, path: impl Into<String>, cx: &mut Context<Self>) {
        let next = path.into();
        if self.state.active_worktree_path != next {
            self.state.active_worktree_path = next;
            cx.notify();
        }
    }

    #[cfg(feature = "gui")]
    pub fn set_background_activity(
        &mut self,
        count: usize,
        label: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.state.active_bg_tasks != count || self.state.active_bg_label != label {
            self.state.active_bg_tasks = count;
            self.state.active_bg_label = label;
            cx.notify();
        }
    }

    #[cfg(feature = "gui")]
    pub fn push_notice(
        &mut self,
        level: NoticeLevel,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        match level {
            NoticeLevel::Error => self.state.error_count = self.state.error_count.saturating_add(1),
            _ => self.state.notice_count = self.state.notice_count.saturating_add(1),
        }
        self.state.last_notice = Some((level, message.into()));
        cx.notify();
    }

    #[cfg(feature = "gui")]
    pub fn clear_notices(&mut self, cx: &mut Context<Self>) {
        self.state.notice_count = 0;
        self.state.error_count = 0;
        self.state.last_notice = None;
        cx.notify();
    }

    #[cfg(feature = "gui")]
    pub fn set_zoom_percent(&mut self, zoom_percent: u16, cx: &mut Context<Self>) {
        if self.state.zoom_percent != zoom_percent {
            self.state.zoom_percent = zoom_percent;
            cx.notify();
        }
    }
}

#[cfg(feature = "gui")]
impl Render for HoveredHintBar {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());

        let left_text: SharedString = if let Some(hint) = &self.state.hovered_hint {
            hint.clone().into()
        } else if let Some((_, msg)) = &self.state.last_notice {
            msg.clone().into()
        } else {
            strings.status_ready.into()
        };

        let left_color = if self.state.hovered_hint.is_some() {
            palette.text.gpui()
        } else if let Some((level, _)) = &self.state.last_notice {
            match level {
                NoticeLevel::Info => palette.remote.gpui(),
                NoticeLevel::Success => palette.success.gpui(),
                NoticeLevel::Warning => palette.warning.gpui(),
                NoticeLevel::Error => palette.danger.gpui(),
            }
        } else {
            palette.muted.gpui()
        };

        let bg_badge = if self.state.active_bg_tasks > 0 {
            let label = self
                .state
                .active_bg_label
                .as_deref()
                .unwrap_or(strings.status_bg_tasks);
            div()
                .px(px(6.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(palette.select_soft.gpui())
                .text_color(palette.primary.gpui())
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(render_ui_icon(
                    UiIcon::Refresh,
                    11.0,
                    palette.primary.gpui(),
                ))
                .child(format!("{label} ({})", self.state.active_bg_tasks))
        } else {
            div()
                .text_color(palette.subtle.gpui())
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded(px(999.0))
                        .bg(palette.success.gpui()),
                )
                .child(strings.status_idle)
        };

        let mut badges = div().flex().items_center().gap(px(8.0));
        if self.state.error_count > 0 {
            badges = badges.child(
                div()
                    .id("status-error-badge")
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(palette.diff.del_line_bg.gpui())
                    .text_color(palette.danger.gpui())
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.clear_notices(cx)),
                    )
                    .child(render_ui_icon(UiIcon::Close, 10.0, palette.danger.gpui()))
                    .child(format!("{}", self.state.error_count)),
            );
        }
        if self.state.notice_count > 0 {
            badges = badges.child(
                div()
                    .id("status-notice-badge")
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .text_color(palette.remote.gpui())
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.clear_notices(cx)),
                    )
                    .child(render_ui_icon(UiIcon::Info, 11.0, palette.remote.gpui()))
                    .child(format!("{}", self.state.notice_count)),
            );
        }

        div()
            .w_full()
            .h(px(22.0))
            .px(px(8.0))
            .bg(palette.chrome.gpui())
            .border_t_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(11.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .flex_1()
                    .child(div().text_color(left_color).truncate().child(left_text)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.subtle.gpui())
                            .max_w(px(320.0))
                            .truncate()
                            .child(self.state.active_worktree_path.clone()),
                    )
                    .child(bg_badge)
                    .child(badges)
                    .child(
                        div()
                            .px(px(4.0))
                            .py(px(0.5))
                            .rounded(px(3.0))
                            .bg(palette.card.gpui())
                            .text_color(palette.muted.gpui())
                            .child(format!("{}%", self.state.zoom_percent)),
                    ),
            )
    }
}
