//! High-performance Split & Unified Diff Viewer with clean side-by-side gutters (`+` / `-` sign
//! columns, tinted line numbers, crisp edge bars), proportional interactive overview diff ruler,
//! combined inline word-level diff emphasis + async `syntect` syntax highlighting, per-hunk &
//! per-block staging/discard controls, binary/large-file guard, and image diff preview.

#[cfg(feature = "gui")]
use gpui::{
    ClipboardItem, Context, FontStyle, FontWeight, HighlightStyle, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Styled, StyledText, div, prelude::FluentBuilder, px, relative,
};

#[cfg(feature = "gui")]
use gitrust_core::{DiffTone, DiffViewMode, Locale, active_locale};
#[cfg(any(feature = "gui", test))]
use gitrust_core::{InlineSpan, SyntaxTokenSpan};

#[cfg(feature = "gui")]
use crate::components::status_bar::NoticeLevel;
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::components::virtual_list::build_virtual_list;
#[cfg(feature = "gui")]
use crate::icons::icon_for_path;
#[cfg(feature = "gui")]
use crate::theme::{ColorToken, active_palette};
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::CenterTab;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    /// Renders the interactive Split / Unified diff viewer for either the active working-tree file
    /// (`CenterTab::Changes`) or the selected historical commit file (`CenterTab::CommitDiff`).
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_diff_workspace(
        &mut self,
        is_commit_diff: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let locale = active_locale();
        let diff_opt = if is_commit_diff {
            self.active_commit_diff.clone()
        } else {
            self.active_working_diff.clone()
        };

        let Some(diff) = diff_opt else {
            let empty_msg = if locale == Locale::Tr {
                "Diff görüntülemek için soldan bir dosya seçin."
            } else {
                "Select a changed file to inspect its diff."
            };
            return div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(palette.subtle.gpui())
                .child(empty_msg);
        };

        let icon = icon_for_path(&diff.path);
        let icon_color = ColorToken::rgb(icon.hex_for_theme(palette.resolved.is_dark())).gpui();
        let mode = self.diff_options.mode;
        let full_ctx = self.diff_options.full_context;
        let ignore_ws = self.diff_options.ignore_whitespace;

        let toolbar = div()
            .w_full()
            .h(px(28.0))
            .px(px(8.0))
            .bg(palette.card.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            // Left: File badge, path, +additions/-deletions
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .px(px(4.0))
                            .rounded(px(3.0))
                            .bg(palette.chrome.gpui())
                            .font_family(crate::theme::active_code_font())
                            .text_size(px(10.5))
                            .text_color(icon_color)
                            .child(icon.badge),
                    )
                    .child(
                        div()
                            .font_family(crate::theme::active_code_font())
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .truncate()
                            .child(diff.path.clone()),
                    )
                    .child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(palette.diff.add_line_bg.gpui())
                            .font_family(crate::theme::active_code_font())
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.diff.add_gutter.gpui())
                            .flex_shrink_0()
                            .child(format!("+{}", diff.additions)),
                    )
                    .child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(palette.diff.del_line_bg.gpui())
                            .font_family(crate::theme::active_code_font())
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.diff.del_gutter.gpui())
                            .flex_shrink_0()
                            .child(format!("-{}", diff.deletions)),
                    ),
            )
            // Right: Mode toggles, hunk jumps, copy, expand / prev-next file
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .flex_shrink_0()
                    .when(is_commit_diff, |el| {
                        el.child(
                            div()
                                .id("diff-prev-file")
                                .px(px(5.0))
                                .h(px(20.0))
                                .rounded(px(4.0))
                                .bg(palette.panel.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .text_xs()
                                .text_color(palette.muted.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.step_commit_diff_file(-1, cx);
                                    }),
                                )
                                .child(render_ui_icon(UiIcon::ArrowLeft, 10.0, palette.muted.gpui())),
                        )
                        .child(
                            div()
                                .id("diff-next-file")
                                .px(px(5.0))
                                .h(px(20.0))
                                .rounded(px(4.0))
                                .bg(palette.panel.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .text_xs()
                                .text_color(palette.muted.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.step_commit_diff_file(1, cx);
                                    }),
                                )
                                .child(render_ui_icon(UiIcon::ArrowRight, 10.0, palette.muted.gpui())),
                        )
                    })
                    // Split | Unified toggle + View file/line on GitHub
                    .when(self.active_github_remote.is_some(), |el| {
                        let gh_path = diff.path.clone();
                        let gh_line = self
                            .diff_list_state
                            .selected_index
                            .and_then(|row_idx| {
                                diff.unified_rows
                                    .get(row_idx)
                                    .and_then(|r| r.new_line_no.or(r.old_line_no))
                            })
                            .map(|n| n as u32);
                        el.child(
                            div()
                                .id("diff-view-on-github")
                                .px(px(5.0))
                                .h(px(20.0))
                                .rounded(px(4.0))
                                .bg(palette.panel.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.execute_command(
                                            crate::components::overlays::CommandId::ViewFileOnGitHub {
                                                path: gh_path.clone(),
                                                line: gh_line,
                                            },
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .gap(px(3.0))
                                .child("GitHub")
                                .child(render_ui_icon(
                                    UiIcon::ExternalLink,
                                    10.0,
                                    palette.primary.gpui(),
                                )),
                        )
                    })
                    .child(
                        div()
                            .id("diff-toggle-split")
                            .px(px(6.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(if mode == DiffViewMode::Split {
                                palette.select_soft.gpui()
                            } else {
                                palette.panel.gpui()
                            })
                            .border_1()
                            .border_color(if mode == DiffViewMode::Split {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.diff_options.mode = DiffViewMode::Split;
                                    cx.notify();
                                }),
                            )
                            .child(if locale == Locale::Tr { "Yan Yana" } else { "Split" }),
                    )
                    .child(
                        div()
                            .id("diff-toggle-unified")
                            .px(px(6.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(if mode == DiffViewMode::Unified {
                                palette.select_soft.gpui()
                            } else {
                                palette.panel.gpui()
                            })
                            .border_1()
                            .border_color(if mode == DiffViewMode::Unified {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.diff_options.mode = DiffViewMode::Unified;
                                    cx.notify();
                                }),
                            )
                            .child(if locale == Locale::Tr { "Birleşik" } else { "Unified" }),
                    )
                    // Full Context (`--unified=999999`) toggle
                    .child(
                        div()
                            .id("diff-toggle-fullctx")
                            .px(px(5.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(if full_ctx {
                                palette.select_soft.gpui()
                            } else {
                                palette.panel.gpui()
                            })
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.diff_options.full_context = !this.diff_options.full_context;
                                    this.reload_active_diff(is_commit_diff, cx);
                                }),
                            )
                            .child(if locale == Locale::Tr { "Tam Bağlam" } else { "Full Ctx" }),
                    )
                    // Ignore whitespace (`-w`) toggle
                    .child(
                        div()
                            .id("diff-toggle-ignore-ws")
                            .px(px(5.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(if ignore_ws {
                                palette.select_soft.gpui()
                            } else {
                                palette.panel.gpui()
                            })
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.diff_options.ignore_whitespace =
                                        !this.diff_options.ignore_whitespace;
                                    this.reload_active_diff(is_commit_diff, cx);
                                }),
                            )
                            .child("-w"),
                    )
                    // Hunk jump ↑ / ↓
                    .child(
                        div()
                            .id("diff-hunk-prev")
                            .px(px(5.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(palette.panel.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.jump_diff_hunk(is_commit_diff, false, cx);
                                }),
                            )
                            .child(render_ui_icon(UiIcon::ArrowUp, 10.0, palette.muted.gpui())),
                    )
                    .child(
                        div()
                            .id("diff-hunk-next")
                            .px(px(5.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(palette.panel.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.jump_diff_hunk(is_commit_diff, true, cx);
                                }),
                            )
                            .child(render_ui_icon(UiIcon::ArrowDown, 10.0, palette.muted.gpui())),
                    )
                    // Copy selected / visible diff text
                    .child(
                        div()
                            .id("diff-copy-btn")
                            .px(px(5.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(palette.panel.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.copy_active_diff_selection(is_commit_diff, cx);
                                }),
                            )
                            .child(if locale == Locale::Tr { "Kopyala" } else { "Copy" }),
                    )
                    // Expand to Full Diff tab
                    .when(!is_commit_diff, |el| {
                        el.child(
                            div()
                                .id("diff-expand-full")
                                .px(px(5.0))
                                .h(px(20.0))
                                .rounded(px(4.0))
                                .bg(palette.panel.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .text_xs()
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_commit_diff = this.active_working_diff.clone();
                                        this.center_tab = CenterTab::CommitDiff;
                                        cx.notify();
                                    }),
                                )
                                .child("⤢"),
                        )
                    }),
            );

        // Special states: Image diff preview, Binary guard, Truncation notice
        if let Some(img) = &diff.image_diff {
            let old_kb = img.old_bytes.as_ref().map_or(0, Vec::len) as f64 / 1024.0;
            let new_kb = img.new_bytes.as_ref().map_or(0, Vec::len) as f64 / 1024.0;
            let overlay_mode = self.image_diff_overlay;
            let body = div()
                .flex_1()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(palette.text.gpui())
                                .child(format!(
                                    "{} ({})",
                                    if locale == Locale::Tr {
                                        "Görsel Diff Önizlemesi"
                                    } else {
                                        "Visual Image Diff Preview"
                                    },
                                    img.extension.to_uppercase()
                                )),
                        )
                        .child(
                            div()
                                .id("img-diff-toggle-mode")
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .text_xs()
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.image_diff_overlay = !this.image_diff_overlay;
                                        cx.notify();
                                    }),
                                )
                                .child(if overlay_mode {
                                    if locale == Locale::Tr {
                                        "Yan Yana Görünüme Geç"
                                    } else {
                                        "Switch to Side-by-Side"
                                    }
                                } else if locale == Locale::Tr {
                                    "Üst Üste (Overlay) Görünüm"
                                } else {
                                    "Switch to Overlay"
                                }),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .gap(px(12.0))
                        .child(
                            div()
                                .flex_1()
                                .p(px(14.0))
                                .rounded(px(8.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.diff.del_gutter.gpui())
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.danger.gpui())
                                        .child(if locale == Locale::Tr {
                                            "Önce (HEAD)"
                                        } else {
                                            "Before (HEAD)"
                                        }),
                                )
                                .child(
                                    div()
                                        .font_family(crate::theme::active_code_font())
                                        .text_xs()
                                        .text_color(palette.muted.gpui())
                                        .child(if img.old_bytes.is_some() {
                                            format!("{old_kb:.1} KiB")
                                        } else {
                                            "— (new file)".to_string()
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .p(px(14.0))
                                .rounded(px(8.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.diff.add_gutter.gpui())
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.success.gpui())
                                        .child(if locale == Locale::Tr {
                                            "Sonra (Yeni)"
                                        } else {
                                            "After (New)"
                                        }),
                                )
                                .child(
                                    div()
                                        .font_family(crate::theme::active_code_font())
                                        .text_xs()
                                        .text_color(palette.muted.gpui())
                                        .child(if img.new_bytes.is_some() {
                                            format!("{new_kb:.1} KiB")
                                        } else {
                                            "— (deleted)".to_string()
                                        }),
                                ),
                        ),
                );
            return div()
                .flex_1()
                .h_full()
                .flex()
                .flex_col()
                .child(toolbar)
                .child(body);
        }

        if diff.is_binary {
            return div()
                .flex_1()
                .h_full()
                .flex()
                .flex_col()
                .child(toolbar)
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .child(if locale == Locale::Tr {
                            "İkili (binary) dosya — metin diff önizlemesi devre dışı bırakıldı."
                        } else {
                            "Binary file — text diff preview is disabled for safety."
                        }),
                );
        }

        let truncation_banner = diff.is_truncated.then(|| {
            let reason = diff
                .truncated_reason
                .clone()
                .unwrap_or_else(|| "Diff truncated for responsiveness".to_string());
            div()
                .w_full()
                .px(px(10.0))
                .py(px(5.0))
                .bg(palette.select_soft.gpui())
                .border_b_1()
                .border_color(palette.warning.gpui())
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_xs()
                .text_color(palette.warning.gpui())
                .child(render_ui_icon(
                    UiIcon::Warning,
                    12.0,
                    palette.warning.gpui(),
                ))
                .child(reason)
        });

        let row_count = match mode {
            DiffViewMode::Split => diff.split_rows.len(),
            DiffViewMode::Unified => diff.unified_rows.len(),
        };

        let list = build_virtual_list(
            if is_commit_diff {
                "virtual-commit-diff"
            } else {
                "virtual-working-diff"
            },
            row_count,
            &self.diff_list_state,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let current_diff = if is_commit_diff {
                    this.active_commit_diff.as_ref()
                } else {
                    this.active_working_diff.as_ref()
                };
                let Some(d) = current_diff else {
                    return Vec::new();
                };
                let hl = this
                    .active_diff_highlight
                    .as_ref()
                    .filter(|h| h.diff_fingerprint == d.raw_diff_fingerprint);
                let line_h = this.typography.code_line_height_px.max(18.0);
                let allow_stage_controls = !is_commit_diff;
                let staged_view = this.viewing_staged_diff;

                let mut items = Vec::with_capacity(range.len());
                for row_idx in range {
                    let row_selected = this.diff_list_state.selected_index == Some(row_idx);
                    match this.diff_options.mode {
                        DiffViewMode::Split => {
                            let Some(row) = d.split_rows.get(row_idx) else {
                                continue;
                            };
                            let left_hl = hl
                                .and_then(|h| h.left_lines.get(row_idx))
                                .map(Vec::as_slice);
                            let right_hl = hl
                                .and_then(|h| h.right_lines.get(row_idx))
                                .map(Vec::as_slice);
                            items.push(render_split_row(
                                row_idx,
                                row,
                                row_selected,
                                line_h,
                                &this.typography,
                                left_hl,
                                right_hl,
                                allow_stage_controls,
                                staged_view,
                                cx,
                            ));
                        }
                        DiffViewMode::Unified => {
                            let Some(row) = d.unified_rows.get(row_idx) else {
                                continue;
                            };
                            let uni_hl = hl
                                .and_then(|h| h.unified_lines.get(row_idx))
                                .map(Vec::as_slice);
                            items.push(render_unified_row(
                                row_idx,
                                row,
                                row_selected,
                                line_h,
                                &this.typography,
                                uni_hl,
                                allow_stage_controls,
                                staged_view,
                                cx,
                            ));
                        }
                    }
                }
                items
            }),
        );

        // Interactive clickable proportional overview diff ruler on right edge
        let markers = diff.overview_markers.clone();
        let mut ruler = div()
            .w(px(10.0))
            .h_full()
            .bg(palette.diff.ruler_bg.gpui())
            .border_l_1()
            .border_color(palette.border.gpui())
            .relative()
            .overflow_hidden()
            .flex_shrink_0();
        for (idx, m) in markers.into_iter().take(120).enumerate() {
            let color = match m.tone {
                DiffTone::Added => palette.diff.add_ruler.gpui(),
                DiffTone::Deleted => palette.diff.del_ruler.gpui(),
                DiffTone::Modified => palette.diff.mod_ruler.gpui(),
                DiffTone::Context => palette.subtle.gpui(),
            };
            let target = m.target_row;
            let top_frac = m.ratio_start.clamp(0.0, 0.98);
            let span_frac = (m.ratio_end - m.ratio_start).clamp(0.008, 1.0 - top_frac);
            ruler = ruler.child(
                div()
                    .id(("diff-ruler-mark", idx))
                    .absolute()
                    .left(px(2.0))
                    .right(px(2.0))
                    .top(relative(top_frac))
                    .h(relative(span_frac))
                    .min_h(px(3.0))
                    .rounded(px(1.5))
                    .bg(color)
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.diff_list_state.select(target, row_count);
                            cx.notify();
                        }),
                    ),
            );
        }

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(toolbar)
            .when_some(truncation_banner, ParentElement::child)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(div().flex_1().h_full().overflow_hidden().child(list))
                    .child(ruler),
            )
    }

    pub(super) fn copy_active_diff_selection(
        &mut self,
        is_commit_diff: bool,
        cx: &mut Context<Self>,
    ) {
        let diff_opt = if is_commit_diff {
            self.active_commit_diff.as_ref()
        } else {
            self.active_working_diff.as_ref()
        };
        if let Some(diff) = diff_opt {
            let start = self.diff_list_state.selected_index.unwrap_or(0);
            let end = start.saturating_add(15);
            let text = diff.extract_selected_text(start, end, self.diff_options.mode, true);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.status_bar.update(cx, |bar, cx| {
                    let msg = if active_locale() == Locale::Tr {
                        "Diff metni panoya kopyalandı"
                    } else {
                        "Copied diff lines to clipboard"
                    };
                    bar.push_notice(NoticeLevel::Success, msg, cx);
                });
            }
        }
    }

    pub(super) fn jump_diff_hunk(
        &mut self,
        is_commit_diff: bool,
        forward: bool,
        cx: &mut Context<Self>,
    ) {
        let diff_opt = if is_commit_diff {
            self.active_commit_diff.as_ref()
        } else {
            self.active_working_diff.as_ref()
        };
        if let Some(diff) = diff_opt {
            let cur = self.diff_list_state.selected_index.unwrap_or(0);
            let total = match self.diff_options.mode {
                DiffViewMode::Split => diff.split_rows.len(),
                DiffViewMode::Unified => diff.unified_rows.len(),
            };
            if let Some(target) = diff.jump_hunk_row(cur, self.diff_options.mode, forward) {
                self.diff_list_state.select(target, total);
                cx.notify();
            }
        }
    }
}

#[cfg(feature = "gui")]
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_split_row(
    row_idx: usize,
    row: &gitrust_core::SplitDiffRow,
    selected: bool,
    line_h: f32,
    typography: &crate::theme::TypographyMetrics,
    left_hl: Option<&[SyntaxTokenSpan]>,
    right_hl: Option<&[SyntaxTokenSpan]>,
    allow_stage_controls: bool,
    staged_view: bool,
    cx: &mut Context<CockpitWorkspace>,
) -> gpui::AnyElement {
    let palette = active_palette();
    let locale = active_locale();

    if row.is_hunk_header {
        let hunk_idx = row.hunk_index;
        let header_text = row.hunk_header_text.clone().unwrap_or_default();
        return div()
            .id(("split-hunk", row_idx))
            .w_full()
            .h(px(line_h + 2.0))
            .px(px(8.0))
            .bg(palette.diff.hunk_bg.gpui())
            .border_y_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .font_family(crate::theme::active_code_font())
                    .text_xs()
                    .text_color(palette.diff.hunk_text.gpui())
                    .truncate()
                    .child(header_text),
            )
            .when(allow_stage_controls, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .id(("hunk-stage-btn", row_idx))
                                .px(px(7.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(palette.select_soft.gpui())
                                .border_1()
                                .border_color(palette.active_border.gpui())
                                .text_xs()
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.apply_hunk_action(hunk_idx, staged_view, false, cx);
                                    }),
                                )
                                .child(if staged_view {
                                    if locale == Locale::Tr {
                                        "Hunk Unstage Et"
                                    } else {
                                        "Unstage Hunk"
                                    }
                                } else if locale == Locale::Tr {
                                    "Hunk Stage Et"
                                } else {
                                    "Stage Hunk"
                                }),
                        )
                        .when(!staged_view, |el| {
                            el.child(
                                div()
                                    .id(("hunk-discard-btn", row_idx))
                                    .px(px(7.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(palette.card.gpui())
                                    .border_1()
                                    .border_color(palette.border.gpui())
                                    .text_xs()
                                    .text_color(palette.danger.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.apply_hunk_action(hunk_idx, false, true, cx);
                                        }),
                                    )
                                    .child(if locale == Locale::Tr {
                                        "Geri Al"
                                    } else {
                                        "Discard"
                                    }),
                            )
                        }),
                )
            })
            .into_any_element();
    }

    let left_style = split_side_style(palette, row.left_tone, false, row.left_line_no.is_some());
    let right_style = split_side_style(palette, row.right_tone, true, row.right_line_no.is_some());

    let left_num = row.left_line_no.map_or_else(String::new, |n| n.to_string());
    let right_num = row
        .right_line_no
        .map_or_else(String::new, |n| n.to_string());

    let hunk_idx = row.hunk_index;
    let block_idx_opt = row.block_index;

    div()
        .id(("split-row", row_idx))
        .w_full()
        .h(px(line_h))
        .bg(palette.panel.gpui())
        .when(selected, |el| {
            el.border_y_1().border_color(palette.active_border.gpui())
        })
        .flex()
        .items_center()
        .font_family(crate::theme::active_code_font())
        .text_xs()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.diff_list_state.selected_index = Some(row_idx);
                cx.notify();
            }),
        )
        // Left side (Before / Removed): [3px accent][line#][−][code]
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .border_r_1()
                .border_color(palette.border.gpui())
                .flex()
                .items_center()
                .overflow_hidden()
                .child(
                    div()
                        .w(px(3.0))
                        .h_full()
                        .bg(left_style.accent_bar)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .w(px(38.0))
                        .h_full()
                        .pr(px(5.0))
                        .bg(left_style.gutter_bg)
                        .border_r_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .items_center()
                        .justify_end()
                        .text_size(px(11.0))
                        .text_color(left_style.gutter_text)
                        .flex_shrink_0()
                        .child(left_num),
                )
                .child(
                    div()
                        .w(px(18.0))
                        .h_full()
                        .bg(left_style.line_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(left_style.sign_color)
                        .flex_shrink_0()
                        .child(left_style.sign),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .pr(px(6.0))
                        .bg(left_style.line_bg)
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .child(render_code_line_spans(
                            &row.left_text,
                            typography.tab_width,
                            &row.left_spans,
                            left_hl,
                            left_style.word_bg,
                        )),
                ),
        )
        // Right side (After / Added): [3px accent][line#][+][code]
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .overflow_hidden()
                .child(
                    div()
                        .w(px(3.0))
                        .h_full()
                        .bg(right_style.accent_bar)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .w(px(38.0))
                        .h_full()
                        .pr(px(5.0))
                        .bg(right_style.gutter_bg)
                        .border_r_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .items_center()
                        .justify_end()
                        .text_size(px(11.0))
                        .text_color(right_style.gutter_text)
                        .flex_shrink_0()
                        .child(right_num),
                )
                .child(
                    div()
                        .w(px(18.0))
                        .h_full()
                        .bg(right_style.line_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(right_style.sign_color)
                        .flex_shrink_0()
                        .child(right_style.sign),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .pr(px(6.0))
                        .bg(right_style.line_bg)
                        .flex()
                        .items_center()
                        .justify_between()
                        .overflow_hidden()
                        .child(render_code_line_spans(
                            &row.right_text,
                            typography.tab_width,
                            &row.right_spans,
                            right_hl,
                            right_style.word_bg,
                        ))
                        .when_some(
                            (allow_stage_controls && selected)
                                .then_some(block_idx_opt)
                                .flatten(),
                            |el, b_idx| {
                                el.child(
                                    div()
                                        .id(("block-stage-pill", row_idx))
                                        .px(px(5.0))
                                        .rounded(px(3.0))
                                        .bg(palette.card.gpui())
                                        .border_1()
                                        .border_color(palette.active_border.gpui())
                                        .text_color(palette.primary.gpui())
                                        .cursor_pointer()
                                        .flex_shrink_0()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.apply_block_action(
                                                    hunk_idx,
                                                    b_idx,
                                                    staged_view,
                                                    false,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child(if staged_view { "−Block" } else { "+Block" }),
                                )
                            },
                        ),
                ),
        )
        .into_any_element()
}

#[cfg(feature = "gui")]
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_unified_row(
    row_idx: usize,
    row: &gitrust_core::UnifiedDiffRow,
    selected: bool,
    line_h: f32,
    typography: &crate::theme::TypographyMetrics,
    syntax_hl: Option<&[SyntaxTokenSpan]>,
    allow_stage_controls: bool,
    staged_view: bool,
    cx: &mut Context<CockpitWorkspace>,
) -> gpui::AnyElement {
    let palette = active_palette();

    if row.is_hunk_header {
        let hunk_idx = row.hunk_index;
        return div()
            .id(("uni-hunk", row_idx))
            .w_full()
            .h(px(line_h + 2.0))
            .px(px(8.0))
            .bg(palette.diff.hunk_bg.gpui())
            .border_y_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .font_family(crate::theme::active_code_font())
                    .text_xs()
                    .text_color(palette.diff.hunk_text.gpui())
                    .child(row.text.clone()),
            )
            .when(allow_stage_controls, |el| {
                el.child(
                    div()
                        .id(("uni-hunk-stage", row_idx))
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(palette.select_soft.gpui())
                        .text_xs()
                        .text_color(palette.primary.gpui())
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.apply_hunk_action(hunk_idx, staged_view, false, cx);
                            }),
                        )
                        .child(if staged_view {
                            "Unstage Hunk"
                        } else {
                            "Stage Hunk"
                        }),
                )
            })
            .into_any_element();
    }

    let style = unified_row_style(palette, row.tone);
    let old_s = row.old_line_no.map_or_else(String::new, |n| n.to_string());
    let new_s = row.new_line_no.map_or_else(String::new, |n| n.to_string());

    div()
        .id(("uni-row", row_idx))
        .w_full()
        .h(px(line_h))
        .bg(style.line_bg)
        .when(selected, |el| {
            el.border_y_1().border_color(palette.active_border.gpui())
        })
        .flex()
        .items_center()
        .font_family(crate::theme::active_code_font())
        .text_xs()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.diff_list_state.selected_index = Some(row_idx);
                cx.notify();
            }),
        )
        .child(
            div()
                .w(px(3.0))
                .h_full()
                .bg(style.accent_bar)
                .flex_shrink_0(),
        )
        .child(
            div()
                .w(px(36.0))
                .h_full()
                .pr(px(4.0))
                .bg(style.gutter_bg)
                .flex()
                .items_center()
                .justify_end()
                .text_size(px(11.0))
                .text_color(style.gutter_text)
                .flex_shrink_0()
                .child(old_s),
        )
        .child(
            div()
                .w(px(36.0))
                .h_full()
                .pr(px(5.0))
                .bg(style.gutter_bg)
                .border_r_1()
                .border_color(palette.border.gpui())
                .flex()
                .items_center()
                .justify_end()
                .text_size(px(11.0))
                .text_color(style.gutter_text)
                .flex_shrink_0()
                .child(new_s),
        )
        .child(
            div()
                .w(px(20.0))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(style.sign_color)
                .flex_shrink_0()
                .child(style.sign),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pr(px(6.0))
                .overflow_hidden()
                .child(render_code_line_spans(
                    &row.text,
                    typography.tab_width,
                    &row.inline_spans,
                    syntax_hl,
                    style.word_bg,
                )),
        )
        .into_any_element()
}

#[cfg(feature = "gui")]
#[derive(Clone, Copy)]
struct DiffLineStyle {
    accent_bar: gpui::Rgba,
    gutter_bg: gpui::Rgba,
    gutter_text: gpui::Rgba,
    sign: &'static str,
    sign_color: gpui::Rgba,
    line_bg: gpui::Rgba,
    word_bg: gpui::Rgba,
}

#[cfg(feature = "gui")]
fn tint_token(token: ColorToken, alpha: u8) -> gpui::Rgba {
    ColorToken::rgba(token.0 >> 8, alpha).gpui()
}

#[cfg(feature = "gui")]
fn split_side_style(
    palette: &crate::theme::ThemePalette,
    tone: DiffTone,
    is_right: bool,
    has_line: bool,
) -> DiffLineStyle {
    let transparent = gpui::rgba(0x0000_0000);
    if !has_line {
        return DiffLineStyle {
            accent_bar: transparent,
            gutter_bg: palette.diff.ruler_bg.gpui(),
            gutter_text: transparent,
            sign: "",
            sign_color: transparent,
            line_bg: palette.diff.ruler_bg.gpui(),
            word_bg: transparent,
        };
    }

    let gutter_alpha = if palette.resolved.is_dark() {
        0x20
    } else {
        0x1A
    };
    let num_alpha = if palette.resolved.is_dark() {
        0xCC
    } else {
        0xDD
    };

    match (tone, is_right) {
        (DiffTone::Added, _) | (DiffTone::Modified, true) => DiffLineStyle {
            accent_bar: palette.diff.add_gutter.gpui(),
            gutter_bg: tint_token(palette.diff.add_gutter, gutter_alpha),
            gutter_text: tint_token(palette.diff.add_gutter, num_alpha),
            sign: "+",
            sign_color: palette.diff.add_gutter.gpui(),
            line_bg: palette.diff.add_line_bg.gpui(),
            word_bg: palette.diff.add_word_bg.gpui(),
        },
        (DiffTone::Deleted, _) | (DiffTone::Modified, false) => DiffLineStyle {
            accent_bar: palette.diff.del_gutter.gpui(),
            gutter_bg: tint_token(palette.diff.del_gutter, gutter_alpha),
            gutter_text: tint_token(palette.diff.del_gutter, num_alpha),
            sign: "-",
            sign_color: palette.diff.del_gutter.gpui(),
            line_bg: palette.diff.del_line_bg.gpui(),
            word_bg: palette.diff.del_word_bg.gpui(),
        },
        (DiffTone::Context, _) => DiffLineStyle {
            accent_bar: transparent,
            gutter_bg: palette.diff.gutter_bg.gpui(),
            gutter_text: palette.diff.gutter_text.gpui(),
            sign: "",
            sign_color: transparent,
            line_bg: palette.panel.gpui(),
            word_bg: transparent,
        },
    }
}

#[cfg(feature = "gui")]
fn unified_row_style(palette: &crate::theme::ThemePalette, tone: DiffTone) -> DiffLineStyle {
    let transparent = gpui::rgba(0x0000_0000);
    let gutter_alpha = if palette.resolved.is_dark() {
        0x20
    } else {
        0x1A
    };
    let num_alpha = if palette.resolved.is_dark() {
        0xCC
    } else {
        0xDD
    };
    match tone {
        DiffTone::Added => DiffLineStyle {
            accent_bar: palette.diff.add_gutter.gpui(),
            gutter_bg: tint_token(palette.diff.add_gutter, gutter_alpha),
            gutter_text: tint_token(palette.diff.add_gutter, num_alpha),
            sign: "+",
            sign_color: palette.diff.add_gutter.gpui(),
            line_bg: palette.diff.add_line_bg.gpui(),
            word_bg: palette.diff.add_word_bg.gpui(),
        },
        DiffTone::Deleted => DiffLineStyle {
            accent_bar: palette.diff.del_gutter.gpui(),
            gutter_bg: tint_token(palette.diff.del_gutter, gutter_alpha),
            gutter_text: tint_token(palette.diff.del_gutter, num_alpha),
            sign: "-",
            sign_color: palette.diff.del_gutter.gpui(),
            line_bg: palette.diff.del_line_bg.gpui(),
            word_bg: palette.diff.del_word_bg.gpui(),
        },
        DiffTone::Modified => DiffLineStyle {
            accent_bar: palette.diff.mod_gutter.gpui(),
            gutter_bg: tint_token(palette.diff.mod_gutter, gutter_alpha),
            gutter_text: tint_token(palette.diff.mod_gutter, num_alpha),
            sign: "~",
            sign_color: palette.diff.mod_gutter.gpui(),
            line_bg: palette.diff.mod_line_bg.gpui(),
            word_bg: palette.diff.mod_word_bg.gpui(),
        },
        DiffTone::Context => DiffLineStyle {
            accent_bar: transparent,
            gutter_bg: palette.diff.gutter_bg.gpui(),
            gutter_text: palette.diff.gutter_text.gpui(),
            sign: "",
            sign_color: transparent,
            line_bg: palette.panel.gpui(),
            word_bg: transparent,
        },
    }
}

#[cfg(any(feature = "gui", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LineStyleRun {
    start: usize,
    end: usize,
    fg_rgb: Option<u32>,
    bg_word: bool,
    bold: bool,
    italic: bool,
}

/// Expands `\t` characters to spaces while optionally returning a `raw_byte -> expanded_byte`
/// mapping table (`len == raw.len() + 1`) so inline word-diff and syntax spans stay aligned.
#[cfg(any(feature = "gui", test))]
fn expand_tabs_with_map(raw: &str, tab_width: u8) -> (String, Option<Vec<usize>>) {
    if !raw.contains('\t') {
        return (raw.to_string(), None);
    }
    let tab = usize::from(tab_width.max(1));
    let mut expanded = String::with_capacity(raw.len() + 16);
    let mut map = vec![0usize; raw.len() + 1];
    let mut col = 0usize;

    for (raw_byte_idx, ch) in raw.char_indices() {
        map[raw_byte_idx] = expanded.len();
        if ch == '\t' {
            let spaces = tab - (col % tab);
            for _ in 0..spaces {
                expanded.push(' ');
            }
            col += spaces;
        } else {
            expanded.push(ch);
            col += 1;
        }
    }
    map[raw.len()] = expanded.len();
    (expanded, Some(map))
}

/// Intersects inline word-diff spans and syntax highlight spans into sorted, non-overlapping,
/// char-boundary-safe style runs over the tab-expanded line text.
#[cfg(any(feature = "gui", test))]
fn build_line_style_runs(
    raw_text: &str,
    tab_width: u8,
    inline_spans: &[InlineSpan],
    syntax_spans: Option<&[SyntaxTokenSpan]>,
) -> (String, Vec<LineStyleRun>) {
    let (expanded, byte_map) = expand_tabs_with_map(raw_text, tab_width);
    let map_offset = |raw_off: usize| -> usize {
        byte_map.as_ref().map_or(raw_off, |m| {
            m.get(raw_off).copied().unwrap_or(expanded.len())
        })
    };

    let mut word_ranges: Vec<(usize, usize)> = Vec::new();
    for s in inline_spans {
        if s.emphasized
            && s.start_byte < s.end_byte
            && s.end_byte <= raw_text.len()
            && raw_text.is_char_boundary(s.start_byte)
            && raw_text.is_char_boundary(s.end_byte)
        {
            let a = map_offset(s.start_byte);
            let b = map_offset(s.end_byte);
            if a < b && b <= expanded.len() {
                word_ranges.push((a, b));
            }
        }
    }

    let mut syn_ranges: Vec<(usize, usize, u32, bool, bool)> = Vec::new();
    if let Some(tokens) = syntax_spans {
        for t in tokens {
            if t.start_byte < t.end_byte
                && t.end_byte <= raw_text.len()
                && raw_text.is_char_boundary(t.start_byte)
                && raw_text.is_char_boundary(t.end_byte)
            {
                let a = map_offset(t.start_byte);
                let b = map_offset(t.end_byte);
                if a < b && b <= expanded.len() {
                    syn_ranges.push((a, b, t.rgb, t.bold, t.italic));
                }
            }
        }
    }

    if word_ranges.is_empty() && syn_ranges.is_empty() {
        return (expanded, Vec::new());
    }

    let mut cuts = Vec::with_capacity(word_ranges.len() * 2 + syn_ranges.len() * 2 + 2);
    cuts.push(0usize);
    cuts.push(expanded.len());
    for &(a, b) in &word_ranges {
        cuts.push(a);
        cuts.push(b);
    }
    for &(a, b, _, _, _) in &syn_ranges {
        cuts.push(a);
        cuts.push(b);
    }
    cuts.sort_unstable();
    cuts.dedup();

    let mut runs: Vec<LineStyleRun> = Vec::with_capacity(cuts.len());
    for win in cuts.windows(2) {
        let (a, b) = (win[0], win[1]);
        if a >= b
            || b > expanded.len()
            || !expanded.is_char_boundary(a)
            || !expanded.is_char_boundary(b)
        {
            continue;
        }
        let bg_word = word_ranges.iter().any(|&(wa, wb)| wa <= a && b <= wb);
        let syn = syn_ranges
            .iter()
            .find(|&&(sa, sb, _, _, _)| sa <= a && b <= sb);
        let fg_rgb = syn.map(|s| s.2);
        let bold = syn.is_some_and(|s| s.3);
        let italic = syn.is_some_and(|s| s.4);

        if fg_rgb.is_none() && !bg_word && !bold && !italic {
            continue;
        }

        if let Some(prev) = runs.last_mut()
            && prev.end == a
            && prev.fg_rgb == fg_rgb
            && prev.bg_word == bg_word
            && prev.bold == bold
            && prev.italic == italic
        {
            prev.end = b;
        } else {
            runs.push(LineStyleRun {
                start: a,
                end: b,
                fg_rgb,
                bg_word,
                bold,
                italic,
            });
        }
    }

    (expanded, runs)
}

/// Renders an entire code line inside a single GPUI [`StyledText`] layout so character spacing,
/// indentation columns, and kerning remain 100% stable before and after syntax highlighting.
#[cfg(feature = "gui")]
fn render_code_line_spans(
    raw_text: &str,
    tab_width: u8,
    inline_spans: &[InlineSpan],
    syntax_spans: Option<&[SyntaxTokenSpan]>,
    word_bg: gpui::Rgba,
) -> impl IntoElement + use<> {
    let palette = active_palette();
    let (expanded, runs) = build_line_style_runs(raw_text, tab_width, inline_spans, syntax_spans);
    let word_bg_hsla: gpui::Hsla = word_bg.into();

    let styled = if runs.is_empty() {
        StyledText::new(expanded)
    } else {
        let highlights = runs.into_iter().map(|run| {
            let style = HighlightStyle {
                color: run.fg_rgb.map(|rgb| ColorToken::rgb(rgb).hsla()),
                background_color: run.bg_word.then_some(word_bg_hsla),
                font_weight: run.bold.then_some(FontWeight::SEMIBOLD),
                font_style: run.italic.then_some(FontStyle::Italic),
                ..HighlightStyle::default()
            };
            (run.start..run.end, style)
        });
        StyledText::new(expanded).with_highlights(highlights)
    };

    div()
        .whitespace_nowrap()
        .text_color(palette.text.gpui())
        .child(styled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tabs_and_remaps_inline_and_syntax_offsets_cleanly() {
        let raw = "\tlet ışık = 42;";
        let raw_let_start = 1; // right after '\t'
        let raw_let_end = 4; // "let"
        let raw_val_start = raw.find("42").expect("value present");
        let raw_val_end = raw_val_start + 2;

        let inline = vec![InlineSpan {
            start_byte: raw_val_start,
            end_byte: raw_val_end,
            emphasized: true,
        }];
        let syntax = vec![
            SyntaxTokenSpan {
                start_byte: raw_let_start,
                end_byte: raw_let_end,
                rgb: 0xAA_BB_CC,
                bold: true,
                italic: false,
            },
            SyntaxTokenSpan {
                start_byte: raw_val_start,
                end_byte: raw_val_end,
                rgb: 0x11_22_33,
                bold: false,
                italic: false,
            },
        ];

        let (expanded, runs) = build_line_style_runs(raw, 4, &inline, Some(&syntax));
        assert_eq!(expanded, "    let ışık = 42;");
        assert_eq!(runs.len(), 2);
        assert_eq!(&expanded[runs[0].start..runs[0].end], "let");
        assert_eq!(runs[0].fg_rgb, Some(0xAA_BB_CC));
        assert!(runs[0].bold);
        assert!(!runs[0].bg_word);

        assert_eq!(&expanded[runs[1].start..runs[1].end], "42");
        assert_eq!(runs[1].fg_rgb, Some(0x11_22_33));
        assert!(runs[1].bg_word);
    }

    #[test]
    fn intersects_overlapping_syntax_and_word_diff_without_overlaps() {
        let raw = "let alpha = beta;";
        let inline = vec![InlineSpan {
            start_byte: 4,
            end_byte: 9, // "alpha"
            emphasized: true,
        }];
        let syntax = vec![SyntaxTokenSpan {
            start_byte: 0,
            end_byte: 17,
            rgb: 0xDD_EE_FF,
            bold: false,
            italic: false,
        }];

        let (expanded, runs) = build_line_style_runs(raw, 4, &inline, Some(&syntax));
        assert_eq!(expanded, raw);
        assert_eq!(runs.len(), 3);
        assert_eq!(&expanded[runs[0].start..runs[0].end], "let ");
        assert!(!runs[0].bg_word);
        assert_eq!(&expanded[runs[1].start..runs[1].end], "alpha");
        assert!(runs[1].bg_word);
        assert_eq!(runs[1].fg_rgb, Some(0xDD_EE_FF));
        assert_eq!(&expanded[runs[2].start..runs[2].end], " = beta;");
        assert!(!runs[2].bg_word);
    }
}
