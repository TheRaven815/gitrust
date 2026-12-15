//! High-performance Split & Unified Diff Viewer with clean side-by-side gutters (`+` / `-` sign
//! columns, tinted line numbers, crisp edge bars), proportional interactive overview diff ruler,
//! combined inline word-level diff emphasis + async `syntect` syntax highlighting, per-hunk &
//! per-block staging/discard controls, binary/large-file guard, and image diff preview.

#[cfg(feature = "gui")]
use gpui::{
    Bounds, ClipboardItem, Context, FontStyle, FontWeight, HighlightStyle, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, PathBuilder, ScrollDelta, ScrollEvent,
    Styled, StyledText, canvas, div, fill, point, prelude::FluentBuilder, px, size,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    BlockApplyMode, ComputedDiff, DiffTone, DiffViewMode, Locale, SyntaxHighlightConfig,
    active_locale, highlight_computed_diff,
};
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
use crate::workspace::model::{CenterTab, FileChangeStatus, InspectorDock, SidebarTab};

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
            return self.render_diff_empty_state(is_commit_diff, cx);
        };

        let icon = icon_for_path(&diff.path);
        let icon_color = ColorToken::rgb(icon.hex_for_theme(palette.resolved.is_dark())).gpui();
        let mode = self.diff_options.mode;
        let full_ctx = self.diff_options.full_context;
        let ignore_ws = self.diff_options.ignore_whitespace;
        let active_working_file = (!is_commit_diff)
            .then(|| {
                self.changes
                    .working_files
                    .get(self.changes.selected_change_idx)
            })
            .flatten();
        let has_both_sides = active_working_file.is_some_and(|f| f.staged && f.unstaged);
        let viewing_staged = self.viewing_staged_diff;
        let selected_hunk_count = self.changes.selected_hunks.len();
        let undo_depth = if is_commit_diff {
            0
        } else {
            self.block_undo_stack.depth(&diff.path)
        };
        let scroll_x = self.diff_scroll_x;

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
            // Left: File badge, path, Staged|Unstaged pill (when partially staged), +additions/-deletions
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
                    .when(has_both_sides, |el| {
                        let cur_idx = self.changes.selected_change_idx;
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.0))
                                .flex_shrink_0()
                                .child(
                                    div()
                                        .id("diff-side-staged")
                                        .px(px(5.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(if viewing_staged {
                                            palette.select_soft.gpui()
                                        } else {
                                            palette.panel.gpui()
                                        })
                                        .border_1()
                                        .border_color(if viewing_staged {
                                            palette.success.gpui()
                                        } else {
                                            palette.border.gpui()
                                        })
                                        .text_size(px(10.0))
                                        .text_color(if viewing_staged {
                                            palette.success.gpui()
                                        } else {
                                            palette.muted.gpui()
                                        })
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.select_working_change_side(
                                                    cur_idx,
                                                    Some(true),
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child("Staged"),
                                )
                                .child(
                                    div()
                                        .id("diff-side-unstaged")
                                        .px(px(5.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(if viewing_staged {
                                            palette.panel.gpui()
                                        } else {
                                            palette.select_soft.gpui()
                                        })
                                        .border_1()
                                        .border_color(if viewing_staged {
                                            palette.border.gpui()
                                        } else {
                                            palette.warning.gpui()
                                        })
                                        .text_size(px(10.0))
                                        .text_color(if viewing_staged {
                                            palette.muted.gpui()
                                        } else {
                                            palette.warning.gpui()
                                        })
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.select_working_change_side(
                                                    cur_idx,
                                                    Some(false),
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child("Unstaged"),
                                ),
                        )
                    })
                    .when(
                        !is_commit_diff && selected_hunk_count > 0 && !ignore_ws && !full_ctx,
                        |el| {
                        el.child(
                            div()
                                .id("diff-stage-selected-hunks")
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(palette.select_soft.gpui())
                                .border_1()
                                .border_color(palette.active_border.gpui())
                                .text_size(px(10.0))
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .flex_shrink_0()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.execute_command(
                                            if viewing_staged {
                                                crate::components::overlays::CommandId::UnstageSelectedHunks
                                            } else {
                                                crate::components::overlays::CommandId::StageSelectedHunks
                                            },
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(if viewing_staged {
                                    format!("Unstage {selected_hunk_count}")
                                } else {
                                    format!("Stage {selected_hunk_count}")
                                }),
                        )
                        .when(!viewing_staged, |e2| {
                            e2.child(
                                div()
                                    .id("diff-commit-selected-hunks")
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(palette.primary.gpui())
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.primary_text.gpui())
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.execute_command(
                                                crate::components::overlays::CommandId::CommitSelectedHunks,
                                                window,
                                                cx,
                                            );
                                        }),
                                    )
                                    .child(format!("Commit {selected_hunk_count}")),
                            )
                        })
                    })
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
                                    this.changes.selected_hunks.clear();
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
                                    this.changes.selected_hunks.clear();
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
                    // Undo working-tree block edit (from bounded 20-step / 16 MiB stack)
                    .when(undo_depth > 0, |el| {
                        el.child(
                            div()
                                .id("diff-undo-block-btn")
                                .px(px(6.0))
                                .h(px(20.0))
                                .rounded(px(4.0))
                                .bg(palette.select_soft.gpui())
                                .border_1()
                                .border_color(palette.warning.gpui())
                                .flex()
                                .items_center()
                                .text_size(px(10.5))
                                .text_color(palette.warning.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.undo_last_block_edit(cx);
                                    }),
                                )
                                .child(if locale == Locale::Tr {
                                    format!("↺ Geri Al ({undo_depth})")
                                } else {
                                    format!("↺ Undo ({undo_depth})")
                                }),
                        )
                    })
                    // Horizontal pan controls for long lines (Shift+Wheel also scrolls horizontally)
                    .child(
                        div()
                            .id("diff-pan-left")
                            .px(px(4.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(palette.panel.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .text_size(px(10.0))
                            .text_color(if scroll_x > 0.0 {
                                palette.primary.gpui()
                            } else {
                                palette.subtle.gpui()
                            })
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.diff_scroll_x = (this.diff_scroll_x - 120.0).max(0.0);
                                    cx.notify();
                                }),
                            )
                            .child("◀"),
                    )
                    .child(
                        div()
                            .id("diff-pan-right")
                            .px(px(4.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(palette.panel.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .text_size(px(10.0))
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.diff_scroll_x = (this.diff_scroll_x + 120.0).min(4800.0);
                                    cx.notify();
                                }),
                            )
                            .child("▶"),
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

        let ignore_ws_banner = (!is_commit_diff && ignore_ws).then(|| {
            div()
                .w_full()
                .px(px(10.0))
                .py(px(5.0))
                .bg(palette.select_soft.gpui())
                .border_b_1()
                .border_color(palette.warning.gpui())
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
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
                        .child(if locale == Locale::Tr {
                            "Boşlukları yoksay (-w) açık — yanlış yama uygulamamak için hunk/blok stage devre dışı."
                        } else {
                            "Ignore whitespace (-w) is active — hunk/block staging is disabled to prevent mismatched patches."
                        }),
                )
                .child(
                    div()
                        .id("diff-disable-ignore-ws")
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.warning.gpui())
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.text.gpui())
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.diff_options.ignore_whitespace = false;
                                this.reload_active_diff(is_commit_diff, cx);
                            }),
                        )
                        .child(if locale == Locale::Tr {
                            "Boşlukları Göster"
                        } else {
                            "Show Whitespace"
                        }),
                )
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
                let allow_stage_controls = !is_commit_diff
                    && !this.diff_options.ignore_whitespace
                    && !this.diff_options.full_context;
                let staged_view = this.viewing_staged_diff;
                let scroll_x_px = this.diff_scroll_x;
                let sel_range = match (this.diff_selection_anchor, this.diff_selection_end) {
                    (Some(a), Some(b)) => Some((a.min(b), a.max(b))),
                    _ => None,
                };
                let sel_right = this.diff_selection_right_side;
                let full_ctx_now = this.diff_options.full_context;

                let mut items = Vec::with_capacity(range.len());
                for row_idx in range {
                    let row_selected = this.diff_list_state.selected_index == Some(row_idx)
                        || sel_range.is_some_and(|(lo, hi)| row_idx >= lo && row_idx <= hi);
                    match this.diff_options.mode {
                        DiffViewMode::Split => {
                            let Some(row) = d.split_rows.get(row_idx) else {
                                continue;
                            };
                            let is_block_first = row.block_index.is_some()
                                && row_idx
                                    .checked_sub(1)
                                    .and_then(|p| d.split_rows.get(p))
                                    .is_none_or(|prev| {
                                        prev.is_hunk_header
                                            || prev.hunk_index != row.hunk_index
                                            || prev.block_index != row.block_index
                                    });
                            let omitted = if row.is_hunk_header && !full_ctx_now {
                                d.omitted_lines_before_hunk(row.hunk_index)
                            } else {
                                None
                            };
                            let left_hl = hl
                                .and_then(|h| h.left_lines.get(row_idx))
                                .map(Vec::as_slice);
                            let right_hl = hl
                                .and_then(|h| h.right_lines.get(row_idx))
                                .map(Vec::as_slice);
                            let side_sel = sel_range
                                .is_some_and(|(lo, hi)| row_idx >= lo && row_idx <= hi)
                                .then_some(sel_right);
                            items.push(render_split_row(
                                row_idx,
                                row,
                                row_selected,
                                side_sel,
                                this.changes.selected_hunks.contains(&row.hunk_index),
                                is_block_first,
                                omitted,
                                is_commit_diff,
                                scroll_x_px,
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
                            let is_block_first = row.block_index.is_some()
                                && row_idx
                                    .checked_sub(1)
                                    .and_then(|p| d.unified_rows.get(p))
                                    .is_none_or(|prev| {
                                        prev.is_hunk_header
                                            || prev.hunk_index != row.hunk_index
                                            || prev.block_index != row.block_index
                                    });
                            let omitted = if row.is_hunk_header && !full_ctx_now {
                                d.omitted_lines_before_hunk(row.hunk_index)
                            } else {
                                None
                            };
                            let uni_hl = hl
                                .and_then(|h| h.unified_lines.get(row_idx))
                                .map(Vec::as_slice);
                            items.push(render_unified_row(
                                row_idx,
                                row,
                                row_selected,
                                this.changes.selected_hunks.contains(&row.hunk_index),
                                is_block_first,
                                omitted,
                                is_commit_diff,
                                scroll_x_px,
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

        // Canvas Overview Ruler: paints ALL change markers for active mode (Split or Unified)
        // plus a live viewport thumb with click/drag jump (no 120-DOM-div limit!).
        let markers = diff.overview_markers_for_mode(mode);
        let selected_ratio = self
            .diff_list_state
            .selected_index
            .map_or(0.0, |i| i as f32 / row_count.max(1) as f32);
        let ruler_add = palette.diff.add_ruler.gpui();
        let ruler_del = palette.diff.del_ruler.gpui();
        let ruler_mod = palette.diff.mod_ruler.gpui();
        let ruler_sub = palette.subtle.gpui();
        let thumb_color = ColorToken::rgba(palette.primary.0 >> 8, 0x55).gpui();
        let ruler_canvas = canvas(
            move |bounds, _, _| bounds,
            move |bounds: Bounds<gpui::Pixels>, _, window, _cx| {
                let h_px: f32 = bounds.size.height.into();
                let w_px: f32 = bounds.size.width.into();
                if h_px <= 1.0 || w_px <= 1.0 {
                    return;
                }
                for m in &markers {
                    let color = match m.tone {
                        DiffTone::Added => ruler_add,
                        DiffTone::Deleted => ruler_del,
                        DiffTone::Modified => ruler_mod,
                        DiffTone::Context => ruler_sub,
                    };
                    let top = m.ratio_start.clamp(0.0, 0.995) * h_px;
                    let span = ((m.ratio_end - m.ratio_start) * h_px).max(2.5);
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.origin.x + px(2.0), bounds.origin.y + px(top)),
                            size(px((w_px - 4.0).max(2.0)), px(span.min(h_px - top))),
                        ),
                        color,
                    ));
                }
                // Draggable viewport indicator thumb
                let thumb_h = (h_px * 0.08).clamp(14.0, 42.0);
                let thumb_top =
                    (selected_ratio * (h_px - thumb_h)).clamp(0.0, (h_px - thumb_h).max(0.0));
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.origin.x, bounds.origin.y + px(thumb_top)),
                        size(bounds.size.width, px(thumb_h)),
                    ),
                    thumb_color,
                ));
            },
        )
        .size_full();

        let ruler_bounds_entity = cx.entity();
        let ruler = div()
            .id("diff-canvas-overview-ruler")
            .w(px(12.0))
            .h_full()
            .bg(palette.diff.ruler_bg.gpui())
            .border_l_1()
            .border_color(palette.border.gpui())
            .relative()
            .overflow_hidden()
            .flex_shrink_0()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    let win_h: f32 = window.bounds().size.height.into();
                    let y: f32 = ev.position.y.into();
                    let frac = ((y - 96.0) / (win_h - 140.0).max(100.0)).clamp(0.0, 1.0);
                    let target =
                        ((frac * row_count as f32) as usize).min(row_count.saturating_sub(1));
                    this.diff_list_state.select(target, row_count);
                    cx.notify();
                }),
            )
            .child(ruler_canvas);
        let _ = ruler_bounds_entity;

        // Center S-curve BridgeBand canvas strip in Split mode
        let bridge_strip =
            (mode == DiffViewMode::Split && !diff.bridge_bands.is_empty()).then(|| {
                let bands = diff.bridge_bands.clone();
                let total_rows = diff.split_rows.len().max(1) as f32;
                let add_fill = ColorToken::rgba(palette.diff.add_gutter.0 >> 8, 0x3A).gpui();
                let del_fill = ColorToken::rgba(palette.diff.del_gutter.0 >> 8, 0x3A).gpui();
                let mod_fill = ColorToken::rgba(palette.diff.mod_gutter.0 >> 8, 0x3A).gpui();
                div()
                    .w(px(14.0))
                    .h_full()
                    .bg(palette.chrome.gpui())
                    .border_l_1()
                    .border_color(palette.border.gpui())
                    .flex_shrink_0()
                    .child(
                        canvas(
                            move |bounds, _, _| bounds,
                            move |bounds: Bounds<gpui::Pixels>, _, window, _cx| {
                                let h: f32 = bounds.size.height.into();
                                let w: f32 = bounds.size.width.into();
                                if h <= 1.0 || w <= 1.0 {
                                    return;
                                }
                                let x0 = bounds.origin.x;
                                let x1 = bounds.origin.x + px(w);
                                let mid_x = bounds.origin.x + px(w * 0.5);
                                for band in &bands {
                                    let y0 = (band.start_row as f32 / total_rows) * h;
                                    let y1 = ((band.end_row_exclusive as f32 / total_rows) * h)
                                        .max(y0 + 3.0);
                                    let color = match band.tone {
                                        DiffTone::Added => add_fill,
                                        DiffTone::Deleted => del_fill,
                                        DiffTone::Modified => mod_fill,
                                        DiffTone::Context => continue,
                                    };
                                    let mut pb = PathBuilder::fill();
                                    pb.move_to(point(x0, bounds.origin.y + px(y0)));
                                    pb.cubic_bezier_to(
                                        point(x1, bounds.origin.y + px(y0)),
                                        point(mid_x, bounds.origin.y + px(y0)),
                                        point(mid_x, bounds.origin.y + px(y0)),
                                    );
                                    pb.line_to(point(x1, bounds.origin.y + px(y1)));
                                    pb.cubic_bezier_to(
                                        point(x0, bounds.origin.y + px(y1)),
                                        point(mid_x, bounds.origin.y + px(y1)),
                                        point(mid_x, bounds.origin.y + px(y1)),
                                    );
                                    pb.close();
                                    if let Ok(path) = pb.build() {
                                        window.paint_path(path, color);
                                    }
                                }
                            },
                        )
                        .size_full(),
                    )
            });

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                if ev.modifiers.shift {
                    let dx: f32 = match ev.delta {
                        ScrollDelta::Pixels(p) => {
                            let x: f32 = p.x.into();
                            let y: f32 = p.y.into();
                            if x.abs() > 0.1 { x } else { y }
                        }
                        ScrollDelta::Lines(l) => {
                            if l.x.abs() > 0.01 {
                                l.x * 36.0
                            } else {
                                l.y * 36.0
                            }
                        }
                    };
                    this.diff_scroll_x = (this.diff_scroll_x - dx).clamp(0.0, 4800.0);
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(toolbar)
            .when_some(truncation_banner, ParentElement::child)
            .when_some(ignore_ws_banner, ParentElement::child)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(div().flex_1().h_full().overflow_hidden().child(list))
                    .when_some(bridge_strip, ParentElement::child)
                    .child(ruler),
            )
    }

    #[allow(clippy::too_many_lines)]
    fn render_diff_empty_state(
        &self,
        is_commit_diff: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let palette = active_palette();
        let is_tr = active_locale() == Locale::Tr;
        let is_dark = palette.resolved.is_dark();

        let mut card = div()
            .w(px(460.0))
            .max_w_full()
            .p(px(18.0))
            .rounded(px(8.0))
            .bg(palette.card.gpui())
            .border_1()
            .border_color(palette.border.gpui())
            .flex()
            .flex_col()
            .gap(px(10.0));

        if is_commit_diff {
            if let Some(commit) = self.selected_commit().cloned() {
                let active_parent_idx = self
                    .history
                    .selected_commit_parent_idx
                    .filter(|&i| i < commit.parent_diffs.len());
                let files = active_parent_idx
                    .and_then(|i| commit.parent_diffs.get(i).map(|(_, f)| f.as_slice()))
                    .unwrap_or(&commit.changed_files);

                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(palette.text.gpui())
                                .truncate()
                                .child(commit.summary.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(palette.sidebar_bg.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .font_family(crate::theme::active_code_font())
                                .text_size(px(10.5))
                                .text_color(palette.primary.gpui())
                                .child(commit.short_sha.clone()),
                        ),
                );

                if files.is_empty() {
                    card = card
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.muted.gpui())
                                .child(if is_tr {
                                    "Bu commit'te değişen dosya bulunmuyor."
                                } else {
                                    "This commit has no changed files to display."
                                }),
                        )
                        .child(
                            div().flex().gap(px(6.0)).child(
                                div()
                                    .id("diff-empty-open-log")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .bg(palette.select_soft.gpui())
                                    .border_1()
                                    .border_color(palette.active_border.gpui())
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(palette.primary.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.select_center_tab(CenterTab::Log, cx);
                                        }),
                                    )
                                    .child(if is_tr {
                                        "Geçmişe Dön"
                                    } else {
                                        "Back to History"
                                    }),
                            ),
                        );
                } else {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(if is_tr {
                                "Değişiklikleri incelemek için aşağıdan veya sağdaki Commit Detayı panelinden bir dosya seçin."
                            } else {
                                "Select a file below or from the Commit Details panel on the right to inspect its diff."
                            }),
                    );

                    let mut quick_files = div().flex().flex_col().gap(px(3.0)).w_full();
                    for (idx, file) in files.iter().take(8).enumerate() {
                        let icon = icon_for_path(&file.path);
                        let icon_color = ColorToken::rgb(icon.hex_for_theme(is_dark)).gpui();
                        let status_color = match file.status {
                            FileChangeStatus::Added => palette.success.gpui(),
                            FileChangeStatus::Deleted | FileChangeStatus::Conflicted => {
                                palette.danger.gpui()
                            }
                            FileChangeStatus::Untracked => palette.warning.gpui(),
                            FileChangeStatus::Modified
                            | FileChangeStatus::Renamed
                            | FileChangeStatus::Copied
                            | FileChangeStatus::TypeChanged => palette.remote.gpui(),
                        };
                        quick_files = quick_files.child(
                            div()
                                .id(("commit-diff-empty-file", idx))
                                .w_full()
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(5.0))
                                .bg(palette.panel.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.open_commit_file_diff(idx, false, cx);
                                    }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .min_w_0()
                                        .flex_1()
                                        .child(render_ui_icon(
                                            UiIcon::for_file_path(&file.path),
                                            13.0,
                                            icon_color,
                                        ))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .truncate()
                                                .text_xs()
                                                .font_family(crate::theme::active_code_font())
                                                .text_color(palette.text.gpui())
                                                .child(file.path.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .flex_shrink_0()
                                        .text_size(px(10.5))
                                        .font_family(crate::theme::active_code_font())
                                        .when(file.additions > 0, |e| {
                                            e.child(
                                                div()
                                                    .text_color(palette.success.gpui())
                                                    .child(format!("+{}", file.additions)),
                                            )
                                        })
                                        .when(file.deletions > 0, |e| {
                                            e.child(
                                                div()
                                                    .text_color(palette.danger.gpui())
                                                    .child(format!("-{}", file.deletions)),
                                            )
                                        })
                                        .child(
                                            div()
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(status_color)
                                                .child(file.status.badge()),
                                        ),
                                ),
                        );
                    }
                    card = card.child(quick_files);

                    if files.len() > 8 {
                        let extra = files.len() - 8;
                        card = card.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.subtle.gpui())
                                .child(if is_tr {
                                    format!("+{extra} dosya daha sağdaki Commit Detayı panelinde")
                                } else {
                                    format!("+{extra} more files in the Commit Details panel")
                                }),
                        );
                    }

                    if self.layout.inspector_dock == InspectorDock::Hidden {
                        card = card.child(
                            div().flex().gap(px(6.0)).child(
                                div()
                                    .id("diff-empty-show-inspector")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .bg(palette.select_soft.gpui())
                                    .border_1()
                                    .border_color(palette.active_border.gpui())
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(palette.primary.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.layout.inspector_dock = InspectorDock::Right;
                                            this.persist_layout_preferences();
                                            cx.notify();
                                        }),
                                    )
                                    .child(if is_tr {
                                        "Commit Detayı Panelini Göster"
                                    } else {
                                        "Show Commit Details Panel"
                                    }),
                            ),
                        );
                    }
                }
            } else {
                card = card
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.text.gpui())
                            .child(if is_tr {
                                "Henüz bir commit seçilmedi"
                            } else {
                                "No commit selected"
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(if is_tr {
                                "Commit değişikliklerini incelemek için Geçmiş sekmesinden bir commit seçin."
                            } else {
                                "Pick a commit from History to inspect its file changes."
                            }),
                    )
                    .child(
                        div().flex().gap(px(6.0)).child(
                            div()
                                .id("diff-empty-goto-history")
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(5.0))
                                .bg(palette.select_soft.gpui())
                                .border_1()
                                .border_color(palette.active_border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .text_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.select_center_tab(CenterTab::Log, cx);
                                    }),
                                )
                                .child(if is_tr {
                                    "Geçmişe Git"
                                } else {
                                    "Go to History"
                                }),
                        ),
                    );
            }
        } else if self.changes.working_files.is_empty() {
            card = card
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.text.gpui())
                        .child(if is_tr {
                            "Çalışma ağacı temiz"
                        } else {
                            "Working tree is clean"
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .child(if is_tr {
                            "Bu depoda bekleyen yerel değişiklik yok. Bir dosyayı düzenlediğinizde değişiklikler burada ve sol panelde görünür."
                        } else {
                            "There are no pending local changes in this repository. Modified files will appear here and in the left Changes tab."
                        }),
                )
                .child(
                    div().flex().gap(px(6.0)).child(
                        div()
                            .id("changes-empty-goto-log")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .bg(palette.panel.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.select_center_tab(CenterTab::Log, cx);
                                }),
                            )
                            .child(if is_tr {
                                "Commit Geçmişini Aç"
                            } else {
                                "Open Commit History"
                            }),
                    ),
                );
        } else {
            card = card
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.text.gpui())
                        .child(if is_tr {
                            "İncelemek için bir dosya seçin"
                        } else {
                            "Select a file to inspect its changes"
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .child(if is_tr {
                            "Aşağıdan veya sol kenar çubuğundaki Değişiklik sekmesinden bir dosya seçebilirsiniz."
                        } else {
                            "Pick a file below or from the Changes tab in the left sidebar."
                        }),
                );

            let mut quick_files = div().flex().flex_col().gap(px(3.0)).w_full();
            for (idx, file) in self.changes.working_files.iter().take(8).enumerate() {
                let icon = icon_for_path(&file.path);
                let icon_color = ColorToken::rgb(icon.hex_for_theme(is_dark)).gpui();
                let status_color = match file.status {
                    FileChangeStatus::Added => palette.success.gpui(),
                    FileChangeStatus::Deleted | FileChangeStatus::Conflicted => {
                        palette.danger.gpui()
                    }
                    FileChangeStatus::Untracked => palette.warning.gpui(),
                    FileChangeStatus::Modified
                    | FileChangeStatus::Renamed
                    | FileChangeStatus::Copied
                    | FileChangeStatus::TypeChanged => palette.remote.gpui(),
                };
                quick_files = quick_files.child(
                    div()
                        .id(("working-diff-empty-file", idx))
                        .w_full()
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(5.0))
                        .bg(palette.panel.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.select_working_change(idx, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .min_w_0()
                                .flex_1()
                                .child(render_ui_icon(
                                    UiIcon::for_file_path(&file.path),
                                    13.0,
                                    icon_color,
                                ))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .text_xs()
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.text.gpui())
                                        .child(file.path.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.5))
                                .font_family(crate::theme::active_code_font())
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(status_color)
                                .child(file.status.badge()),
                        ),
                );
            }
            card = card.child(quick_files);

            if !self.layout.sidebar_visible || self.sidebar.tab != SidebarTab::Changes {
                card = card.child(
                    div().flex().gap(px(6.0)).child(
                        div()
                            .id("changes-empty-open-sidebar")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .bg(palette.select_soft.gpui())
                            .border_1()
                            .border_color(palette.active_border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(palette.primary.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.layout.sidebar_visible = true;
                                    this.select_sidebar_tab(SidebarTab::Changes, cx);
                                }),
                            )
                            .child(if is_tr {
                                "Sol Panelde Değişiklikleri Aç"
                            } else {
                                "Open Changes Sidebar"
                            }),
                    ),
                );
            }
        }

        div()
            .flex_1()
            .h_full()
            .p(px(20.0))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }

    /// Shared virtualized Split/Unified read-only diff pane used by Stash, Shelf, and Compare
    /// views (replacing the old unvirtualized 1,500-line plain-text compact diff renderer).
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_readonly_diff_pane(
        &mut self,
        diff_opt: Option<std::sync::Arc<ComputedDiff>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let Some(diff) = diff_opt else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(palette.subtle.gpui())
                .child("Select a file to inspect its diff");
        };

        let mode = self.diff_options.mode;
        let dark = palette.resolved.is_dark();
        let hl = if !diff.is_binary && diff.split_rows.len() <= 1_500 {
            let key_matches = self.readonly_diff_highlight_key.as_ref().is_some_and(
                |(fp, is_dark, path)| {
                    *fp == diff.raw_diff_fingerprint
                        && *is_dark == dark
                        && path.as_str() == diff.path.as_str()
                },
            );
            if key_matches {
                self.readonly_diff_highlight.clone()
            } else {
                let in_flight_matches = self
                    .readonly_diff_highlight_in_flight
                    .as_ref()
                    .is_some_and(|(fp, is_dark, path)| {
                        *fp == diff.raw_diff_fingerprint
                            && *is_dark == dark
                            && path.as_str() == diff.path.as_str()
                    });
                if !in_flight_matches {
                    let key_bg = (diff.raw_diff_fingerprint, dark, diff.path.clone());
                    self.readonly_diff_highlight_in_flight = Some(key_bg.clone());
                    let diff_bg = std::sync::Arc::clone(&diff);
                    let hl_task = cx.background_executor().spawn(async move {
                        std::sync::Arc::new(highlight_computed_diff(
                            &diff_bg,
                            dark,
                            SyntaxHighlightConfig::default(),
                        ))
                    });
                    cx.spawn(async move |this, cx| {
                        let highlighted = hl_task.await;
                        let _ = this.update(cx, |ws, cx| {
                            if ws.readonly_diff_highlight_in_flight.as_ref() == Some(&key_bg) {
                                ws.readonly_diff_highlight_in_flight = None;
                                ws.readonly_diff_highlight_key = Some(key_bg);
                                ws.readonly_diff_highlight = Some(highlighted);
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                None
            }
        } else {
            None
        };
        let row_count = match mode {
            DiffViewMode::Split => diff.split_rows.len(),
            DiffViewMode::Unified => diff.unified_rows.len(),
        };
        let typography = self.typography.clone();
        let line_h = typography.code_line_height_px.max(18.0);
        let scroll_x_px = self.diff_scroll_x;
        let diff_for_list = std::sync::Arc::clone(&diff);
        let list = build_virtual_list(
            "readonly-virtual-diff-list",
            row_count,
            &self.readonly_diff_list_state,
            cx.processor(move |_this, range: std::ops::Range<usize>, _window, cx| {
                let mut items = Vec::with_capacity(range.len());
                for row_idx in range {
                    match mode {
                        DiffViewMode::Split => {
                            let Some(row) = diff_for_list.split_rows.get(row_idx) else {
                                continue;
                            };
                            let left_hl = hl
                                .as_deref()
                                .and_then(|h| h.left_lines.get(row_idx))
                                .map(Vec::as_slice);
                            let right_hl = hl
                                .as_deref()
                                .and_then(|h| h.right_lines.get(row_idx))
                                .map(Vec::as_slice);
                            items.push(render_split_row(
                                row_idx,
                                row,
                                false,
                                None,
                                false,
                                false,
                                None,
                                true,
                                scroll_x_px,
                                line_h,
                                &typography,
                                left_hl,
                                right_hl,
                                false,
                                false,
                                cx,
                            ));
                        }
                        DiffViewMode::Unified => {
                            let Some(row) = diff_for_list.unified_rows.get(row_idx) else {
                                continue;
                            };
                            let uni_hl = hl
                                .as_deref()
                                .and_then(|h| h.unified_lines.get(row_idx))
                                .map(Vec::as_slice);
                            items.push(render_unified_row(
                                row_idx,
                                row,
                                false,
                                false,
                                false,
                                None,
                                true,
                                scroll_x_px,
                                line_h,
                                &typography,
                                uni_hl,
                                false,
                                false,
                                cx,
                            ));
                        }
                    }
                }
                items
            }),
        );

        let header = div()
            .w_full()
            .h(px(24.0))
            .px(px(8.0))
            .bg(palette.card.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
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
                            .text_size(px(10.5))
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.success.gpui())
                            .child(format!("+{}", diff.additions)),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.danger.gpui())
                            .child(format!("-{}", diff.deletions)),
                    ),
            )
            .child(
                div()
                    .id("ro-diff-mode-toggle")
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(palette.panel.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .text_size(px(10.5))
                    .text_color(palette.muted.gpui())
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.diff_options.mode = match this.diff_options.mode {
                                DiffViewMode::Split => DiffViewMode::Unified,
                                DiffViewMode::Unified => DiffViewMode::Split,
                            };
                            cx.notify();
                        }),
                    )
                    .child(match mode {
                        DiffViewMode::Split => "Split",
                        DiffViewMode::Unified => "Unified",
                    }),
            );

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(list),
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
            let (start, end) =
                if let (Some(a), Some(b)) = (self.diff_selection_anchor, self.diff_selection_end) {
                    (a.min(b), a.max(b))
                } else {
                    let s = self.diff_list_state.selected_index.unwrap_or(0);
                    (s, s)
                };
            let text = diff.extract_selected_text(
                start,
                end,
                self.diff_options.mode,
                self.diff_selection_right_side,
            );
            if !text.is_empty() {
                let line_count = text.lines().count();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.status_bar.update(cx, |bar, cx| {
                    let msg = if active_locale() == Locale::Tr {
                        format!("{line_count} diff satırı panoya kopyalandı")
                    } else {
                        format!("Copied {line_count} diff line(s) to clipboard")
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
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::fn_params_excessive_bools
)]
fn render_split_row(
    row_idx: usize,
    row: &gitrust_core::SplitDiffRow,
    selected: bool,
    side_sel: Option<bool>,
    hunk_checked: bool,
    is_block_first: bool,
    omitted_lines: Option<usize>,
    is_commit_diff: bool,
    scroll_x_px: f32,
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
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
                    .when(allow_stage_controls, |el| {
                        el.child(
                            div()
                                .id(("split-hunk-chk", row_idx))
                                .w(px(14.0))
                                .h(px(14.0))
                                .rounded(px(3.0))
                                .border_1()
                                .border_color(if hunk_checked {
                                    palette.active_border.gpui()
                                } else {
                                    palette.border_strong.gpui()
                                })
                                .bg(if hunk_checked {
                                    palette.select_soft.gpui()
                                } else {
                                    palette.panel.gpui()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0))
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        if !this.changes.selected_hunks.remove(&hunk_idx) {
                                            this.changes.selected_hunks.insert(hunk_idx);
                                        }
                                        cx.notify();
                                    }),
                                )
                                .child(if hunk_checked { "✓" } else { "" }),
                        )
                    })
                    .when_some(omitted_lines, |el, n| {
                        el.child(
                            div()
                                .id(("split-omitted-expand", row_idx))
                                .px(px(5.0))
                                .py(px(0.5))
                                .rounded(px(3.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .text_size(px(10.0))
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .flex_shrink_0()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.diff_options.full_context = true;
                                        this.reload_active_diff(is_commit_diff, cx);
                                    }),
                                )
                                .child(format!("⋮ {n} unchanged omitted")),
                        )
                    })
                    .child(
                        div()
                            .font_family(crate::theme::active_code_font())
                            .text_xs()
                            .text_color(palette.diff.hunk_text.gpui())
                            .truncate()
                            .child(header_text),
                    ),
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
                                            this.request_discard_hunk_confirm(hunk_idx, cx);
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
    let left_sel_bg = (side_sel == Some(false)).then(|| palette.select_soft.gpui());
    let right_sel_bg = (side_sel == Some(true)).then(|| palette.select_soft.gpui());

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
        // Left side (Before / Removed): [3px accent][line#][−][code]
        .child(
            div()
                .id(("split-left", row_idx))
                .flex_1()
                .min_w_0()
                .h_full()
                .border_r_1()
                .border_color(palette.border.gpui())
                .flex()
                .items_center()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        this.diff_list_state.selected_index = Some(row_idx);
                        this.diff_selection_right_side = false;
                        if ev.modifiers.shift && this.diff_selection_anchor.is_some() {
                            this.diff_selection_end = Some(row_idx);
                        } else {
                            this.diff_selection_anchor = Some(row_idx);
                            this.diff_selection_end = Some(row_idx);
                        }
                        cx.notify();
                    }),
                )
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
                        .bg(left_sel_bg.unwrap_or(left_style.line_bg))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .child(
                            div()
                                .ml(px(-scroll_x_px))
                                .child(render_code_line_spans(
                                    &row.left_text,
                                    typography.tab_width,
                                    &row.left_spans,
                                    left_hl,
                                    left_style.word_bg,
                                )),
                        ),
                ),
        )
        // Right side (After / Added): [3px accent][line#][+][code + block actions]
        .child(
            div()
                .id(("split-right", row_idx))
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        this.diff_list_state.selected_index = Some(row_idx);
                        this.diff_selection_right_side = true;
                        if ev.modifiers.shift && this.diff_selection_anchor.is_some() {
                            this.diff_selection_end = Some(row_idx);
                        } else {
                            this.diff_selection_anchor = Some(row_idx);
                            this.diff_selection_end = Some(row_idx);
                        }
                        cx.notify();
                    }),
                )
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
                        .bg(right_sel_bg.unwrap_or(right_style.line_bg))
                        .flex()
                        .items_center()
                        .justify_between()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .ml(px(-scroll_x_px))
                                        .child(render_code_line_spans(
                                            &row.right_text,
                                            typography.tab_width,
                                            &row.right_spans,
                                            right_hl,
                                            right_style.word_bg,
                                        )),
                                ),
                        )
                        .when_some(
                            (allow_stage_controls && (is_block_first || selected))
                                .then_some(block_idx_opt)
                                .flatten(),
                            |el, b_idx| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(3.0))
                                        .flex_shrink_0()
                                        .child(
                                            div()
                                                .id(("block-stage-pill", row_idx))
                                                .px(px(5.0))
                                                .rounded(px(3.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.active_border.gpui())
                                                .text_size(px(10.0))
                                                .text_color(palette.primary.gpui())
                                                .cursor_pointer()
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
                                                        cx.stop_propagation();
                                                    }),
                                                )
                                                .child(if staged_view { "−Block" } else { "+Block" }),
                                        )
                                        .when(!staged_view, |e2| {
                                            e2.child(
                                                div()
                                                    .id(("block-discard-pill", row_idx))
                                                    .px(px(4.0))
                                                    .rounded(px(3.0))
                                                    .bg(palette.card.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .text_size(px(10.0))
                                                    .text_color(palette.danger.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                                            let mode = if ev.modifiers.control || ev.modifiers.alt {
                                                                BlockApplyMode::Append
                                                            } else {
                                                                BlockApplyMode::Replace
                                                            };
                                                            this.apply_working_block_with_undo(
                                                                hunk_idx,
                                                                b_idx,
                                                                mode,
                                                                cx,
                                                            );
                                                            cx.stop_propagation();
                                                        }),
                                                    )
                                                    .child("✕"),
                                            )
                                        }),
                                )
                            },
                        ),
                ),
        )
        .into_any_element()
}

#[cfg(feature = "gui")]
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::fn_params_excessive_bools
)]
fn render_unified_row(
    row_idx: usize,
    row: &gitrust_core::UnifiedDiffRow,
    selected: bool,
    hunk_checked: bool,
    is_block_first: bool,
    omitted_lines: Option<usize>,
    is_commit_diff: bool,
    scroll_x_px: f32,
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
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
                    .when(allow_stage_controls, |el| {
                        el.child(
                            div()
                                .id(("uni-hunk-chk", row_idx))
                                .w(px(14.0))
                                .h(px(14.0))
                                .rounded(px(3.0))
                                .border_1()
                                .border_color(if hunk_checked {
                                    palette.active_border.gpui()
                                } else {
                                    palette.border_strong.gpui()
                                })
                                .bg(if hunk_checked {
                                    palette.select_soft.gpui()
                                } else {
                                    palette.panel.gpui()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0))
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        if !this.changes.selected_hunks.remove(&hunk_idx) {
                                            this.changes.selected_hunks.insert(hunk_idx);
                                        }
                                        cx.notify();
                                    }),
                                )
                                .child(if hunk_checked { "✓" } else { "" }),
                        )
                    })
                    .when_some(omitted_lines, |el, n| {
                        el.child(
                            div()
                                .id(("uni-omitted-expand", row_idx))
                                .px(px(5.0))
                                .py(px(0.5))
                                .rounded(px(3.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .text_size(px(10.0))
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .flex_shrink_0()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.diff_options.full_context = true;
                                        this.reload_active_diff(is_commit_diff, cx);
                                    }),
                                )
                                .child(format!("⋮ {n} unchanged omitted")),
                        )
                    })
                    .child(
                        div()
                            .font_family(crate::theme::active_code_font())
                            .text_xs()
                            .text_color(palette.diff.hunk_text.gpui())
                            .child(row.text.clone()),
                    ),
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
    let hunk_idx = row.hunk_index;
    let block_idx_opt = row.block_index;

    div()
        .id(("uni-row", row_idx))
        .w_full()
        .h(px(line_h))
        .bg(if selected {
            palette.select_soft.gpui()
        } else {
            style.line_bg
        })
        .when(selected, |el| {
            el.border_y_1().border_color(palette.active_border.gpui())
        })
        .flex()
        .items_center()
        .font_family(crate::theme::active_code_font())
        .text_xs()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.diff_list_state.selected_index = Some(row_idx);
                if ev.modifiers.shift && this.diff_selection_anchor.is_some() {
                    this.diff_selection_end = Some(row_idx);
                } else {
                    this.diff_selection_anchor = Some(row_idx);
                    this.diff_selection_end = Some(row_idx);
                }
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
                .flex()
                .items_center()
                .justify_between()
                .overflow_hidden()
                .child(div().flex_1().min_w_0().overflow_hidden().child(
                    div().ml(px(-scroll_x_px)).child(render_code_line_spans(
                        &row.text,
                        typography.tab_width,
                        &row.inline_spans,
                        syntax_hl,
                        style.word_bg,
                    )),
                ))
                .when_some(
                    (allow_stage_controls && (is_block_first || selected))
                        .then_some(block_idx_opt)
                        .flatten(),
                    |el, b_idx| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .flex_shrink_0()
                                .child(
                                    div()
                                        .id(("uni-block-stage-pill", row_idx))
                                        .px(px(5.0))
                                        .rounded(px(3.0))
                                        .bg(palette.card.gpui())
                                        .border_1()
                                        .border_color(palette.active_border.gpui())
                                        .text_size(px(10.0))
                                        .text_color(palette.primary.gpui())
                                        .cursor_pointer()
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
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child(if staged_view { "−Block" } else { "+Block" }),
                                )
                                .when(!staged_view, |e2| {
                                    e2.child(
                                        div()
                                            .id(("uni-block-discard-pill", row_idx))
                                            .px(px(4.0))
                                            .rounded(px(3.0))
                                            .bg(palette.card.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .text_size(px(10.0))
                                            .text_color(palette.danger.gpui())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(
                                                    move |this, ev: &MouseDownEvent, _, cx| {
                                                        let mode = if ev.modifiers.control
                                                            || ev.modifiers.alt
                                                        {
                                                            BlockApplyMode::Append
                                                        } else {
                                                            BlockApplyMode::Replace
                                                        };
                                                        this.apply_working_block_with_undo(
                                                            hunk_idx, b_idx, mode, cx,
                                                        );
                                                        cx.stop_propagation();
                                                    },
                                                ),
                                            )
                                            .child("✕"),
                                    )
                                }),
                        )
                    },
                ),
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
/// Maximum display byte length per code line (4 KiB cap protects GPUI text shaping on minified files).
#[cfg(feature = "gui")]
const MAX_DIFF_DISPLAY_LINE_BYTES: usize = 4 * 1024;

#[cfg(feature = "gui")]
fn truncate_display_line(raw: &str) -> (&str, bool) {
    if raw.len() <= MAX_DIFF_DISPLAY_LINE_BYTES {
        return (raw, false);
    }
    let mut end = MAX_DIFF_DISPLAY_LINE_BYTES;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    (&raw[..end], true)
}

#[cfg(feature = "gui")]
fn render_code_line_spans(
    raw_text: &str,
    tab_width: u8,
    inline_spans: &[InlineSpan],
    syntax_spans: Option<&[SyntaxTokenSpan]>,
    word_bg: gpui::Rgba,
) -> impl IntoElement + use<> {
    let palette = active_palette();
    let (clipped, was_truncated) = truncate_display_line(raw_text);
    let (mut expanded, runs) =
        build_line_style_runs(clipped, tab_width, inline_spans, syntax_spans);
    if was_truncated {
        expanded.push('…');
    }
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
