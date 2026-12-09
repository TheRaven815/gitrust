//! High-performance Split & Unified Diff Viewer with centered dual line numbers, GPUI `canvas`
//! vector cubic-bezier bridge bands, interactive overview diff ruler, inline word-level diff
//! emphasis, async `syntect` syntax highlighting tokens, per-hunk & per-block staging/discard
//! controls, binary/large-file guard, and image diff preview.

#[cfg(feature = "gui")]
use gpui::{
    ClipboardItem, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    PathBuilder, Styled, canvas, div, point, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{DiffTone, DiffViewMode, InlineSpan, Locale, SyntaxTokenSpan, active_locale};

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
                            .font_family("JetBrains Mono")
                            .text_size(px(10.5))
                            .text_color(icon_color)
                            .child(icon.badge),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .truncate()
                            .child(diff.path.clone()),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.0))
                            .text_color(palette.success.gpui())
                            .flex_shrink_0()
                            .child(format!("+{}", diff.additions)),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.0))
                            .text_color(palette.danger.gpui())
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
                                        .font_family("JetBrains Mono")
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
                                        .font_family("JetBrains Mono")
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
                            items.push(render_unified_row(
                                row_idx,
                                row,
                                row_selected,
                                line_h,
                                &this.typography,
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

        // Interactive clickable overview diff ruler on right edge
        let markers = diff.overview_markers.clone();
        let mut ruler = div()
            .w(px(10.0))
            .h_full()
            .bg(palette.diff.ruler_bg.gpui())
            .border_l_1()
            .border_color(palette.border.gpui())
            .relative()
            .flex_shrink_0();
        for (idx, m) in markers.into_iter().take(120).enumerate() {
            let color = match m.tone {
                DiffTone::Added => palette.diff.add_ruler.gpui(),
                DiffTone::Deleted => palette.diff.del_ruler.gpui(),
                DiffTone::Modified => palette.diff.mod_ruler.gpui(),
                DiffTone::Context => palette.subtle.gpui(),
            };
            let target = m.target_row;
            ruler = ruler.child(
                div()
                    .id(("diff-ruler-mark", idx))
                    .w(px(6.0))
                    .h(px(((m.ratio_end - m.ratio_start) * 420.0).clamp(4.0, 24.0)))
                    .mt(px(2.0))
                    .ml(px(2.0))
                    .rounded(px(2.0))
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
                    .font_family("JetBrains Mono")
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

    let (left_bg, left_word_bg) = tone_colors(palette, row.left_tone);
    let (right_bg, right_word_bg) = tone_colors(palette, row.right_tone);
    let bridge_tone = if row.left_tone == DiffTone::Context {
        row.right_tone
    } else {
        row.left_tone
    };
    let bridge_color = match bridge_tone {
        DiffTone::Modified => Some(palette.diff.mod_gutter.gpui()),
        DiffTone::Added => Some(palette.diff.add_gutter.gpui()),
        DiffTone::Deleted => Some(palette.diff.del_gutter.gpui()),
        DiffTone::Context => None,
    };

    let left_num = row.left_line_no.map_or_else(String::new, |n| n.to_string());
    let right_num = row
        .right_line_no
        .map_or_else(String::new, |n| n.to_string());

    // Vector cubic-bezier bridge band drawn in the center gutter between left & right panels
    let bridge_canvas = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if let Some(color) = bridge_color {
                let x0 = bounds.origin.x;
                let x1 = bounds.origin.x + bounds.size.width;
                let y0 = bounds.origin.y + px(2.0);
                let y1 = bounds.origin.y + bounds.size.height - px(2.0);
                let mid_x = (x0 + x1) * 0.5;
                let mut builder = PathBuilder::fill();
                builder.move_to(point(x0, y0));
                builder.cubic_bezier_to(point(x1, y0), point(mid_x, y0), point(mid_x, y0));
                builder.line_to(point(x1, y1));
                builder.cubic_bezier_to(point(x0, y1), point(mid_x, y1), point(mid_x, y1));
                builder.close();
                if let Ok(path) = builder.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .w(px(12.0))
    .h_full()
    .flex_shrink_0();

    let hunk_idx = row.hunk_index;
    let block_idx_opt = row.block_index;

    div()
        .id(("split-row", row_idx))
        .w_full()
        .h(px(line_h))
        .bg(if selected {
            palette.select_soft.gpui()
        } else {
            palette.panel.gpui()
        })
        .flex()
        .items_center()
        .font_family("JetBrains Mono")
        .text_xs()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.diff_list_state.selected_index = Some(row_idx);
                cx.notify();
            }),
        )
        // Left code column
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .px(px(6.0))
                .bg(left_bg)
                .flex()
                .items_center()
                .overflow_hidden()
                .child(render_code_line_spans(
                    &typography.expand_tabs(&row.left_text),
                    &row.left_spans,
                    left_hl,
                    left_word_bg,
                )),
        )
        // Centered dual line numbers + cubic-bezier bridge gutter
        .child(
            div()
                .w(px(32.0))
                .h_full()
                .px(px(3.0))
                .bg(palette.diff.gutter_bg.gpui())
                .border_l_1()
                .border_color(palette.border.gpui())
                .flex()
                .items_center()
                .justify_end()
                .text_color(palette.diff.gutter_text.gpui())
                .flex_shrink_0()
                .child(left_num),
        )
        .child(bridge_canvas)
        .child(
            div()
                .w(px(32.0))
                .h_full()
                .px(px(3.0))
                .bg(palette.diff.gutter_bg.gpui())
                .border_r_1()
                .border_color(palette.border.gpui())
                .flex()
                .items_center()
                .justify_end()
                .text_color(palette.diff.gutter_text.gpui())
                .flex_shrink_0()
                .child(right_num),
        )
        // Right code column (+ subtle block stage button when row is selected on a change block)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .px(px(6.0))
                .bg(right_bg)
                .flex()
                .items_center()
                .justify_between()
                .overflow_hidden()
                .child(render_code_line_spans(
                    &typography.expand_tabs(&row.right_text),
                    &row.right_spans,
                    right_hl,
                    right_word_bg,
                ))
                .when_some(
                    (allow_stage_controls && selected).then_some(block_idx_opt).flatten(),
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
                    .font_family("JetBrains Mono")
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

    let (row_bg, word_bg) = tone_colors(palette, row.tone);
    let gutter_bar = match row.tone {
        DiffTone::Added => palette.diff.add_gutter.gpui(),
        DiffTone::Deleted => palette.diff.del_gutter.gpui(),
        DiffTone::Modified => palette.diff.mod_gutter.gpui(),
        DiffTone::Context => gpui::rgba(0x0000_0000),
    };
    let old_s = row.old_line_no.map_or_else(String::new, |n| n.to_string());
    let new_s = row.new_line_no.map_or_else(String::new, |n| n.to_string());

    div()
        .id(("uni-row", row_idx))
        .w_full()
        .h(px(line_h))
        .bg(if selected {
            palette.select_soft.gpui()
        } else {
            row_bg
        })
        .flex()
        .items_center()
        .font_family("JetBrains Mono")
        .text_xs()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.diff_list_state.selected_index = Some(row_idx);
                cx.notify();
            }),
        )
        .child(div().w(px(3.0)).h_full().bg(gutter_bar).flex_shrink_0())
        .child(
            div()
                .w(px(32.0))
                .h_full()
                .px(px(3.0))
                .bg(palette.diff.gutter_bg.gpui())
                .flex()
                .items_center()
                .justify_end()
                .text_color(palette.diff.gutter_text.gpui())
                .flex_shrink_0()
                .child(old_s),
        )
        .child(
            div()
                .w(px(32.0))
                .h_full()
                .px(px(3.0))
                .bg(palette.diff.gutter_bg.gpui())
                .border_r_1()
                .border_color(palette.border.gpui())
                .flex()
                .items_center()
                .justify_end()
                .text_color(palette.diff.gutter_text.gpui())
                .flex_shrink_0()
                .child(new_s),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(6.0))
                .overflow_hidden()
                .child(render_code_line_spans(
                    &typography.expand_tabs(&row.text),
                    &row.inline_spans,
                    None,
                    word_bg,
                )),
        )
        .into_any_element()
}

#[cfg(feature = "gui")]
fn tone_colors(palette: &crate::theme::ThemePalette, tone: DiffTone) -> (gpui::Rgba, gpui::Rgba) {
    match tone {
        DiffTone::Added => (
            palette.diff.add_line_bg.gpui(),
            palette.diff.add_word_bg.gpui(),
        ),
        DiffTone::Deleted => (
            palette.diff.del_line_bg.gpui(),
            palette.diff.del_word_bg.gpui(),
        ),
        DiffTone::Modified => (
            palette.diff.mod_line_bg.gpui(),
            palette.diff.mod_word_bg.gpui(),
        ),
        DiffTone::Context => (palette.panel.gpui(), gpui::rgba(0x0000_0000)),
    }
}

#[cfg(feature = "gui")]
fn render_code_line_spans(
    text: &str,
    inline_spans: &[InlineSpan],
    syntax_spans: Option<&[SyntaxTokenSpan]>,
    word_bg: gpui::Rgba,
) -> impl IntoElement + use<> {
    let palette = active_palette();
    let mut row = div().flex().items_center().whitespace_nowrap();

    // If inline word-diff spans are present and valid for this expanded string, render emphasized spans.
    if !inline_spans.is_empty()
        && inline_spans
            .last()
            .is_some_and(|s| s.end_byte <= text.len())
    {
        for span in inline_spans {
            if let Some(seg) = text.get(span.start_byte..span.end_byte) {
                row = row.child(
                    div()
                        .rounded(px(2.0))
                        .when(span.emphasized, |el| el.bg(word_bg))
                        .text_color(palette.text.gpui())
                        .child(seg.to_string()),
                );
            }
        }
        return row;
    }

    // Otherwise, if async `syntect` syntax highlighting spans arrived, render colored syntax tokens!
    if let Some(tokens) = syntax_spans
        && !tokens.is_empty()
        && tokens.last().is_some_and(|t| t.end_byte <= text.len())
    {
        for tok in tokens {
            if let Some(seg) = text.get(tok.start_byte..tok.end_byte) {
                row = row.child(
                    div()
                        .text_color(ColorToken::rgb(tok.rgb).gpui())
                        .when(tok.bold, |el| el.font_weight(gpui::FontWeight::SEMIBOLD))
                        .child(seg.to_string()),
                );
            }
        }
        return row;
    }

    row.child(
        div()
            .text_color(palette.text.gpui())
            .child(text.to_string()),
    )
}
