//! Isolated `HoveredHintBar` GPUI entity for the bottom status bar.
//!
//! Because hover hints update ONLY this entity (`cx.notify()` on `HoveredHintBar`), moving the
//! pointer across hundreds of buttons, files, or commit rows never repaints the main cockpit
//! window — keeping frame times sub-millisecond even on large repositories.

#[cfg(feature = "gui")]
use gpui::{
    Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use std::fmt::Write as _;

use gitrust_core::Locale;
#[cfg(feature = "gui")]
use gitrust_core::active_locale;

#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::strings::UiStrings;
#[cfg(feature = "gui")]
use crate::theme::active_palette;

/// Maximum number of recorded notices retained in memory for the status bar log drawer.
const MAX_NOTICE_HISTORY: usize = 200;

/// Severity level for status-bar notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// Single recorded notification/error item kept for inspection in the notice drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeEntry {
    pub id: u64,
    pub level: NoticeLevel,
    pub summary: String,
    pub detail: Option<String>,
    pub timestamp_unix: i64,
}

/// Events emitted by [`HoveredHintBar`] when the user clicks status badges or notices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusBarEvent {
    OpenNoticeLog { errors_only: bool },
    ResetZoom,
}

/// Collapses any newlines/tabs/repeated whitespace into a single line safe for the 22px status bar.
pub fn single_line_preview(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Formats raw multi-line `git pull` / `git merge` stdout into a concise single-line summary.
pub fn format_pull_summary(raw: &str, locale: Locale) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return match locale {
            Locale::Tr => "Pull tamamlandı".to_string(),
            Locale::En => "Pull completed".to_string(),
        };
    }

    let mut updating_range: Option<&str> = None;
    let mut stat_files: Option<usize> = None;
    let mut stat_ins: Option<usize> = None;
    let mut stat_del: Option<usize> = None;

    for line in trimmed.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Updating ")
            && let Some(range) = rest.split_whitespace().next()
        {
            updating_range = Some(range);
        }
        if l.contains("file changed") || l.contains("files changed") {
            for part in l.split(',') {
                let p = part.trim();
                let mut tokens = p.split_whitespace();
                if let Some(num) = tokens.next().and_then(|n| n.parse::<usize>().ok()) {
                    if p.contains("file") {
                        stat_files = Some(num);
                    } else if p.contains("insertion") {
                        stat_ins = Some(num);
                    } else if p.contains("deletion") {
                        stat_del = Some(num);
                    }
                }
            }
        }
    }

    let base = match locale {
        Locale::Tr => "Pull tamamlandı",
        Locale::En => "Pull completed",
    };

    if updating_range.is_some() || stat_files.is_some() {
        let mut out = String::from(base);
        if let Some(range) = updating_range {
            let _ = write!(out, " ({range})");
        }
        if let Some(files) = stat_files {
            let files_part = match locale {
                Locale::Tr => format!("{files} dosya değişti"),
                Locale::En => {
                    if files == 1 {
                        "1 file changed".to_string()
                    } else {
                        format!("{files} files changed")
                    }
                }
            };
            let diff_part = match (stat_ins, stat_del) {
                (Some(i), Some(d)) => format!(" (+{i} / -{d})"),
                (Some(i), None) => format!(" (+{i})"),
                (None, Some(d)) => format!(" (-{d})"),
                (None, None) => String::new(),
            };
            let _ = write!(out, " · {files_part}{diff_part}");
        }
        return out;
    }

    let first_line = trimmed
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(base);
    let compact = single_line_preview(first_line);
    if compact.chars().count() > 110 {
        let cut: String = compact.chars().take(109).collect();
        format!("{cut}…")
    } else {
        compact
    }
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
    pub entries: Vec<NoticeEntry>,
    pub next_notice_id: u64,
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
            entries: Vec::new(),
            next_notice_id: 1,
            zoom_percent: 100,
        }
    }
}

impl StatusBarState {
    fn recompute_counts(&mut self) {
        self.error_count = self
            .entries
            .iter()
            .filter(|e| e.level == NoticeLevel::Error)
            .count();
        self.notice_count = self
            .entries
            .iter()
            .filter(|e| e.level != NoticeLevel::Error)
            .count();
        self.last_notice = self.entries.last().map(|e| (e.level, e.summary.clone()));
    }

    pub fn record_notice(
        &mut self,
        level: NoticeLevel,
        message: impl Into<String>,
        detail: Option<String>,
    ) {
        let raw = message.into();
        let summary = single_line_preview(&raw);
        let effective_detail = detail
            .and_then(|d| {
                let trimmed = d.trim().to_string();
                (!trimmed.is_empty()).then_some(trimmed)
            })
            .or_else(|| {
                if raw.contains('\n') || raw.contains('\r') {
                    let trimmed = raw.trim().to_string();
                    (!trimmed.is_empty()).then_some(trimmed)
                } else {
                    None
                }
            });
        let id = self.next_notice_id;
        self.next_notice_id = self.next_notice_id.saturating_add(1);
        self.entries.push(NoticeEntry {
            id,
            level,
            summary,
            detail: effective_detail,
            timestamp_unix: gitrust_core::current_unix_secs(),
        });
        if self.entries.len() > MAX_NOTICE_HISTORY {
            let overflow = self.entries.len() - MAX_NOTICE_HISTORY;
            self.entries.drain(0..overflow);
        }
        self.recompute_counts();
    }

    pub fn remove_entry(&mut self, id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        if self.entries.len() == before {
            false
        } else {
            self.recompute_counts();
            true
        }
    }

    pub fn clear_errors_only(&mut self) {
        self.entries.retain(|e| e.level != NoticeLevel::Error);
        self.recompute_counts();
    }

    pub fn clear_all(&mut self) {
        self.entries.clear();
        self.error_count = 0;
        self.notice_count = 0;
        self.last_notice = None;
    }

    pub fn latest_error_summary(&self) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.level == NoticeLevel::Error)
            .map(|e| e.summary.as_str())
    }
}

/// Isolated GPUI view entity for the bottom status bar.
#[derive(Debug, Default)]
pub struct HoveredHintBar {
    state: StatusBarState,
}

#[cfg(feature = "gui")]
impl EventEmitter<StatusBarEvent> for HoveredHintBar {}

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
        let clean = hint.map(|h| single_line_preview(&h));
        if self.state.hovered_hint != clean {
            self.state.hovered_hint = clean;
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
        self.state.record_notice(level, message, None);
        cx.notify();
    }

    #[cfg(feature = "gui")]
    pub fn push_notice_with_detail(
        &mut self,
        level: NoticeLevel,
        summary: impl Into<String>,
        detail: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.state.record_notice(level, summary, detail);
        cx.notify();
    }

    #[cfg(feature = "gui")]
    pub fn remove_notice(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.state.remove_entry(id) {
            cx.notify();
        }
    }

    #[cfg(feature = "gui")]
    pub fn clear_errors(&mut self, cx: &mut Context<Self>) {
        self.state.clear_errors_only();
        cx.notify();
    }

    #[cfg(feature = "gui")]
    pub fn clear_notices(&mut self, cx: &mut Context<Self>) {
        self.state.clear_all();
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
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;
        let strings = UiStrings::for_locale(locale);

        let left_text: SharedString = if let Some(hint) = &self.state.hovered_hint {
            single_line_preview(hint).into()
        } else if let Some((_, msg)) = &self.state.last_notice {
            single_line_preview(msg).into()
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

        let mut badges = div().flex().items_center().gap(px(6.0));
        if self.state.error_count > 0 {
            let err_count = self.state.error_count;
            let latest_err = self.state.latest_error_summary().map(str::to_string);
            let err_hover = if is_tr {
                match latest_err {
                    Some(last) => format!("{err_count} hata — Son: {last} (görmek için tıklayın)"),
                    None => format!("{err_count} hata — görmek için tıklayın"),
                }
            } else {
                match latest_err {
                    Some(last) => format!("{err_count} error(s) — Latest: {last} (click to view)"),
                    None => format!("{err_count} error(s) — click to view"),
                }
            };
            let err_label = if is_tr {
                format!("{err_count} hata")
            } else if err_count == 1 {
                "1 error".to_string()
            } else {
                format!("{err_count} errors")
            };
            badges = badges.child(
                div()
                    .id("status-error-badge")
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(palette.diff.del_line_bg.gpui())
                    .border_1()
                    .border_color(palette.danger.gpui())
                    .text_color(palette.danger.gpui())
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover_hint((*hovered).then(|| err_hover.clone()), cx);
                    }))
                    .on_click(cx.listener(|_this, _, _, cx| {
                        cx.emit(StatusBarEvent::OpenNoticeLog { errors_only: true });
                    }))
                    .child(render_ui_icon(UiIcon::Warning, 11.0, palette.danger.gpui()))
                    .child(err_label),
            );
        }
        if self.state.notice_count > 0 {
            let notice_count = self.state.notice_count;
            let notice_hover = if is_tr {
                format!("{notice_count} bildirim — işlem geçmişini görmek için tıklayın")
            } else {
                format!("{notice_count} notice(s) — click to view activity log")
            };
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
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover_hint((*hovered).then(|| notice_hover.clone()), cx);
                    }))
                    .on_click(cx.listener(|_this, _, _, cx| {
                        cx.emit(StatusBarEvent::OpenNoticeLog { errors_only: false });
                    }))
                    .child(render_ui_icon(UiIcon::Info, 11.0, palette.remote.gpui()))
                    .child(format!("{notice_count}")),
            );
        }

        let has_entries = !self.state.entries.is_empty();
        let last_is_error = matches!(self.state.last_notice, Some((NoticeLevel::Error, _)));

        div()
            .w_full()
            .h(px(22.0))
            .px(px(8.0))
            .overflow_hidden()
            .bg(palette.chrome.gpui())
            .border_t_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .text_size(px(11.0))
            .child(
                div()
                    .id("status-left-notice")
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .when(has_entries, |el| {
                        el.cursor_pointer()
                            .on_click(cx.listener(move |_this, _, _, cx| {
                                cx.emit(StatusBarEvent::OpenNoticeLog {
                                    errors_only: last_is_error,
                                });
                            }))
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_color(left_color)
                            .truncate()
                            .child(left_text),
                    ),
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
                    .child({
                        let zoom_reset_hint = {
                            let sc = crate::keymap::format_keystroke_for_platform("secondary-0");
                            if is_tr {
                                format!("Yakınlaştırmayı %100'e sıfırla ({sc})")
                            } else {
                                format!("Reset zoom to 100% ({sc})")
                            }
                        };
                        div()
                            .id("status-zoom-badge")
                            .px(px(5.0))
                            .py(px(0.5))
                            .rounded(px(3.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(if self.state.zoom_percent == 100 {
                                palette.border.gpui()
                            } else {
                                palette.active_border.gpui()
                            })
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_color(if self.state.zoom_percent == 100 {
                                palette.muted.gpui()
                            } else {
                                palette.primary.gpui()
                            })
                            .cursor_pointer()
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                this.set_hover_hint(
                                    (*hovered).then(|| zoom_reset_hint.clone()),
                                    cx,
                                );
                            }))
                            .on_click(cx.listener(|_this, _, _, cx| {
                                cx.emit(StatusBarEvent::ResetZoom);
                            }))
                            .child(format!("{}%", self.state.zoom_percent))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_line_preview_collapses_newlines_and_whitespace() {
        let raw = "Updating fd7f240..23f01ef\nFast-forward\n  index.html | 465 +++\r\n";
        let clean = single_line_preview(raw);
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('\r'));
        assert_eq!(
            clean,
            "Updating fd7f240..23f01ef Fast-forward index.html | 465 +++"
        );
    }

    #[test]
    fn format_pull_summary_parses_fast_forward_diffstat() {
        let raw = "Updating fd7f240..23f01ef\nFast-forward\n RavenWallpaper/index.html | 465 ++++\n landscape.js | 66 ++++\n 2 files changed, 531 insertions(+)\n";
        assert_eq!(
            format_pull_summary(raw, Locale::Tr),
            "Pull tamamlandı (fd7f240..23f01ef) · 2 dosya değişti (+531)"
        );
        assert_eq!(
            format_pull_summary(raw, Locale::En),
            "Pull completed (fd7f240..23f01ef) · 2 files changed (+531)"
        );
    }

    #[test]
    fn status_bar_state_records_multiline_details_and_removes_individual_entries() {
        let mut st = StatusBarState::default();
        st.record_notice(NoticeLevel::Error, "line one\nline two", None);
        st.record_notice(NoticeLevel::Success, "ok", Some("raw detail".to_string()));
        assert_eq!(st.error_count, 1);
        assert_eq!(st.notice_count, 1);
        assert_eq!(st.entries.len(), 2);
        assert_eq!(st.entries[0].summary, "line one line two");
        assert_eq!(st.entries[0].detail.as_deref(), Some("line one\nline two"));
        assert_eq!(st.entries[1].detail.as_deref(), Some("raw detail"));
        assert_eq!(st.latest_error_summary(), Some("line one line two"));

        let err_id = st.entries[0].id;
        assert!(st.remove_entry(err_id));
        assert_eq!(st.error_count, 0);
        assert_eq!(st.notice_count, 1);
        assert_eq!(st.latest_error_summary(), None);
    }
}
