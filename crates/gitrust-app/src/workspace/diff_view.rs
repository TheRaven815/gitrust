//! High-performance Split & Unified Diff Viewer with clean side-by-side gutters (`+` / `-` sign
//! columns, tinted line numbers, crisp edge bars), proportional interactive overview diff ruler,
//! combined inline word-level diff emphasis + async `syntect` syntax highlighting, per-hunk &
//! per-block staging/discard controls, binary/large-file guard, and image diff preview.

#[cfg(feature = "gui")]
use std::sync::Arc;

#[cfg(feature = "gui")]
use gpui::{
    AnyElement, Bounds, ClipboardItem, Context, FontStyle, FontWeight, HighlightStyle, Image,
    ImageFormat, ImageSource, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ObjectFit, ParentElement, ScrollDelta, ScrollEvent, StatefulInteractiveElement,
    Styled, StyledImage, StyledText, canvas, div, fill, img, point, prelude::FluentBuilder, px,
    size,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    BlockApplyMode, ComputedDiff, DiffTone, DiffViewMode, ImageDiffData, Locale,
    SyntaxHighlightConfig, active_locale, highlight_computed_diff,
};
#[cfg(any(feature = "gui", test))]
use gitrust_core::{InlineSpan, SyntaxTokenSpan};

#[cfg(feature = "gui")]
use crate::components::status_bar::NoticeLevel;
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::components::virtual_list::{
    build_virtual_list, compute_vertical_scrollbar_thumb, scroll_top_for_thumb_drag,
};
#[cfg(feature = "gui")]
use crate::icons::icon_for_path;
#[cfg(feature = "gui")]
use crate::theme::{ColorToken, active_palette};
#[cfg(feature = "gui")]
use crate::workspace::model::{CenterTab, InspectorDock, SidebarTab};
#[cfg(feature = "gui")]
use crate::workspace::{CockpitWorkspace, DragTarget};

#[cfg(feature = "gui")]
pub(crate) const RULER_TRACK_PAD_Y: f32 = 2.0;
#[cfg(feature = "gui")]
pub(crate) const RULER_MIN_THUMB_PX: f32 = 16.0;

#[cfg(feature = "gui")]
#[derive(Clone)]
pub(crate) struct ImageDiffCache {
    path: String,
    extension: String,
    old_image: Option<Arc<Image>>,
    new_image: Option<Arc<Image>>,
}

#[cfg(feature = "gui")]
fn image_format_from_extension(ext: &str) -> Option<ImageFormat> {
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "webp" => Some(ImageFormat::Webp),
        "gif" => Some(ImageFormat::Gif),
        "svg" => Some(ImageFormat::Svg),
        "bmp" => Some(ImageFormat::Bmp),
        "ico" => Some(ImageFormat::Ico),
        "tif" | "tiff" => Some(ImageFormat::Tiff),
        _ => None,
    }
}

#[cfg(any(feature = "gui", test))]
fn format_image_size_delta(old_len: Option<usize>, new_len: Option<usize>) -> String {
    let old_b = old_len.unwrap_or(0) as i64;
    let new_b = new_len.unwrap_or(0) as i64;
    let delta_kb = (new_b - old_b) as f64 / 1024.0;
    if delta_kb.abs() < 0.05 {
        "0.0 KiB".to_string()
    } else if delta_kb > 0.0 {
        format!("+{delta_kb:.1} KiB")
    } else {
        format!("{delta_kb:.1} KiB")
    }
}

#[cfg(feature = "gui")]
fn render_image_preview_surface(
    image: Option<Arc<Image>>,
    empty_label: String,
    decode_fallback: String,
    muted_color: gpui::Rgba,
    bg_color: gpui::Rgba,
    border_color: gpui::Rgba,
) -> AnyElement {
    div()
        .flex_1()
        .w_full()
        .min_h(px(180.0))
        .p(px(10.0))
        .rounded(px(6.0))
        .bg(bg_color)
        .border_1()
        .border_color(border_color)
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .child(if let Some(arc_img) = image {
            img(ImageSource::Image(arc_img))
                .size_full()
                .object_fit(ObjectFit::Contain)
                .with_fallback(move || {
                    div()
                        .text_xs()
                        .text_color(muted_color)
                        .child(decode_fallback.clone())
                        .into_any_element()
                })
                .into_any_element()
        } else {
            div()
                .text_xs()
                .text_color(muted_color)
                .child(empty_label)
                .into_any_element()
        })
        .into_any_element()
}

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    fn resolve_cached_image_diff(
        &mut self,
        path: &str,
        data: &ImageDiffData,
    ) -> (Option<Arc<Image>>, Option<Arc<Image>>) {
        let old_slice = data.old_bytes.as_deref().filter(|b| !b.is_empty());
        let new_slice = data.new_bytes.as_deref().filter(|b| !b.is_empty());
        if let Some(cache) = self.image_diff_cache.as_ref()
            && cache.path == path
            && cache.extension == data.extension
            && cache.old_image.as_deref().map(|i| i.bytes.as_slice()) == old_slice
            && cache.new_image.as_deref().map(|i| i.bytes.as_slice()) == new_slice
        {
            return (cache.old_image.clone(), cache.new_image.clone());
        }

        let fmt = image_format_from_extension(&data.extension);
        let old_image = fmt.and_then(|f| old_slice.map(|b| Arc::new(Image::from_bytes(f, b.to_vec()))));
        let new_image = fmt.and_then(|f| new_slice.map(|b| Arc::new(Image::from_bytes(f, b.to_vec()))));
        self.image_diff_cache = Some(ImageDiffCache {
            path: path.to_string(),
            extension: data.extension.clone(),
            old_image: old_image.clone(),
            new_image: new_image.clone(),
        });
        (old_image, new_image)
    }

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
        let sb_ws = self.status_bar.clone();
        let sb_prev = self.status_bar.clone();
        let sb_next = self.status_bar.clone();
        let sb_pan_l = self.status_bar.clone();
        let sb_pan_r = self.status_bar.clone();
        let sb_expand = self.status_bar.clone();
        let sb_find = self.status_bar.clone();
        let diff_find_sc = crate::keymap::format_keystroke_for_platform("secondary-f");

        let toolbar = div()
            .w_full()
            .min_h(px(28.0))
            .px(px(8.0))
            .py(px(3.0))
            .bg(palette.card.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .flex_wrap()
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
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                this.select_working_change_side(
                                                    cur_idx,
                                                    Some(true),
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child(if locale == Locale::Tr {
                                            "Hazır (Staged)"
                                        } else {
                                            "Staged"
                                        }),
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
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                this.select_working_change_side(
                                                    cur_idx,
                                                    Some(false),
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child(if locale == Locale::Tr {
                                            "Bekleyen"
                                        } else {
                                            "Unstaged"
                                        }),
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
                                .on_click(cx.listener(move |this, _, window, cx| {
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
                                    if locale == Locale::Tr {
                                        format!("Unstage ({selected_hunk_count})")
                                    } else {
                                        format!("Unstage {selected_hunk_count}")
                                    }
                                } else if locale == Locale::Tr {
                                    format!("Stage Et ({selected_hunk_count})")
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
                                    .on_click(cx.listener(|this, _, window, cx| {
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
                                .on_click(cx.listener(|this, _, _, cx| {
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
                                .on_click(cx.listener(|this, _, _, cx| {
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
                                .on_click(cx.listener(move |this, _, window, cx| {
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
                            .on_click(cx.listener(|this, _, _, cx| {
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
                            .on_click(cx.listener(|this, _, _, cx| {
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
                            .on_click(cx.listener(move |this, _, _, cx| {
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
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if locale == Locale::Tr {
                                        "Boşluk değişikliklerini yoksay (-w)".to_string()
                                    } else {
                                        "Ignore whitespace changes (-w)".to_string()
                                    }
                                });
                                sb_ws.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                    this.diff_options.ignore_whitespace =
                                        !this.diff_options.ignore_whitespace;
                                    this.changes.selected_hunks.clear();
                                    this.reload_active_diff(is_commit_diff, cx);
                                }),
                            )
                            .child("-w"),
                    )
                    // In-diff text search (`Ctrl+F` / `Cmd+F`)
                    .child(
                        div()
                            .id("diff-toggle-search")
                            .px(px(5.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(if self.diff_search_open {
                                palette.select_soft.gpui()
                            } else {
                                palette.panel.gpui()
                            })
                            .border_1()
                            .border_color(if self.diff_search_open {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if locale == Locale::Tr {
                                        format!("Diff içinde ara ({diff_find_sc})")
                                    } else {
                                        format!("Find in diff ({diff_find_sc})")
                                    }
                                });
                                sb_find.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_diff_search(window, cx);
                                }),
                            )
                            .child(render_ui_icon(
                                UiIcon::Search,
                                11.0,
                                if self.diff_search_open {
                                    palette.primary.gpui()
                                } else {
                                    palette.muted.gpui()
                                },
                            )),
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
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if locale == Locale::Tr {
                                        "Önceki hunk'a atla".to_string()
                                    } else {
                                        "Jump to previous hunk".to_string()
                                    }
                                });
                                sb_prev.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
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
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if locale == Locale::Tr {
                                        "Sonraki hunk'a atla".to_string()
                                    } else {
                                        "Jump to next hunk".to_string()
                                    }
                                });
                                sb_next.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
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
                                .on_click(cx.listener(|this, _, _, cx| {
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
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if locale == Locale::Tr {
                                        "Sola kaydır (Shift+Tekerlek ile yatay kaydırma)".to_string()
                                    } else {
                                        "Pan left (Shift+Wheel scrolls horizontally)".to_string()
                                    }
                                });
                                sb_pan_l.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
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
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if locale == Locale::Tr {
                                        "Sağa kaydır (Shift+Tekerlek ile yatay kaydırma)".to_string()
                                    } else {
                                        "Pan right (Shift+Wheel scrolls horizontally)".to_string()
                                    }
                                });
                                sb_pan_r.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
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
                            .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy_active_diff_selection(is_commit_diff, cx);
                                }),
                            )
                            .child(if locale == Locale::Tr { "Kopyala" } else { "Copy" }),
                    )
                    // Expand / restore fullscreen diff without overwriting `active_commit_diff`
                    // or hiding working-tree hunk/block staging controls.
                    .child({
                        let is_fullscreen = self.diff_fullscreen;
                        div()
                            .id("diff-expand-full")
                            .px(px(5.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(if is_fullscreen {
                                palette.select_soft.gpui()
                            } else {
                                palette.panel.gpui()
                            })
                            .border_1()
                            .border_color(if is_fullscreen {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(palette.primary.gpui())
                            .cursor_pointer()
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if is_fullscreen {
                                        if locale == Locale::Tr {
                                            "Tam ekran diff görünümünden çık".to_string()
                                        } else {
                                            "Exit fullscreen diff".to_string()
                                        }
                                    } else if locale == Locale::Tr {
                                        "Tam ekran diff görünümüne genişlet".to_string()
                                    } else {
                                        "Expand to fullscreen diff".to_string()
                                    }
                                });
                                sb_expand.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                    this.diff_fullscreen = !this.diff_fullscreen;
                                    cx.notify();
                                }),
                            )
                            .child(if is_fullscreen { "⤡" } else { "⤢" })
                    }),
            );

        // Special states: Image diff preview, Binary guard, Truncation notice
        if let Some(img_data) = &diff.image_diff {
            let old_len = img_data.old_bytes.as_ref().map(Vec::len);
            let new_len = img_data.new_bytes.as_ref().map(Vec::len);
            let old_kb = old_len.unwrap_or(0) as f64 / 1024.0;
            let new_kb = new_len.unwrap_or(0) as f64 / 1024.0;
            let delta_label = format_image_size_delta(old_len, new_len);
            let (old_image, new_image) = self.resolve_cached_image_diff(&diff.path, img_data);
            let can_overlay = old_image.is_some() && new_image.is_some();
            let overlay_mode = self.image_diff_overlay && can_overlay;
            let overlay_opacity = self.image_diff_overlay_opacity.clamp(0.0, 1.0);
            let decode_fallback = if locale == Locale::Tr {
                "Görsel çözümlenemedi".to_string()
            } else {
                "Unable to decode image".to_string()
            };
            let old_meta = if old_len.is_some() {
                format!("{old_kb:.1} KiB")
            } else if locale == Locale::Tr {
                "— (yeni dosya)".to_string()
            } else {
                "— (new file)".to_string()
            };
            let new_meta = if new_len.is_some() {
                format!("{new_kb:.1} KiB")
            } else if locale == Locale::Tr {
                "— (silindi)".to_string()
            } else {
                "— (deleted)".to_string()
            };

            let preview_content = if overlay_mode {
                let Some(old_arc) = old_image else {
                    unreachable!("can_overlay guarantees old_image is Some");
                };
                let Some(new_arc) = new_image else {
                    unreachable!("can_overlay guarantees new_image is Some");
                };
                let fallback_old = decode_fallback.clone();
                let fallback_new = decode_fallback.clone();
                let muted = palette.muted.gpui();
                let pct = (overlay_opacity * 100.0).round() as u32;
                let presets: &[(u32, f32)] =
                    &[(0, 0.0), (25, 0.25), (50, 0.5), (75, 0.75), (100, 1.0)];

                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h(px(220.0))
                            .w_full()
                            .rounded(px(8.0))
                            .bg(palette.chrome.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .overflow_hidden()
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .p(px(14.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        img(ImageSource::Image(old_arc))
                                            .size_full()
                                            .object_fit(ObjectFit::Contain)
                                            .with_fallback(move || {
                                                div()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(fallback_old.clone())
                                                    .into_any_element()
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .p(px(14.0))
                                    .opacity(overlay_opacity)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        img(ImageSource::Image(new_arc))
                                            .size_full()
                                            .object_fit(ObjectFit::Contain)
                                            .with_fallback(move || {
                                                div()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(fallback_new.clone())
                                                    .into_any_element()
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.danger.gpui())
                                            .child(if locale == Locale::Tr {
                                                format!("Önce ({old_meta})")
                                            } else {
                                                format!("Before ({old_meta})")
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.subtle.gpui())
                                            .child("·"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.success.gpui())
                                            .child(if locale == Locale::Tr {
                                                format!("Sonra ({new_meta})")
                                            } else {
                                                format!("After ({new_meta})")
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.muted.gpui())
                                            .child(if locale == Locale::Tr {
                                                format!("Opaklık: {pct}%")
                                            } else {
                                                format!("Blend: {pct}%")
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("img-overlay-minus")
                                            .px(px(5.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(palette.panel.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .text_xs()
                                            .text_color(palette.text.gpui())
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                    this.image_diff_overlay_opacity =
                                                        (this.image_diff_overlay_opacity - 0.1)
                                                            .clamp(0.0, 1.0);
                                                    cx.notify();
                                                }),
                                            )
                                            .child("−"),
                                    )
                                    .children(presets.iter().map(|&(label_pct, value)| {
                                        let active = (overlay_opacity - value).abs() < 0.03;
                                        div()
                                            .id(("img-overlay-preset", label_pct as usize))
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(if active {
                                                palette.select_soft.gpui()
                                            } else {
                                                palette.panel.gpui()
                                            })
                                            .border_1()
                                            .border_color(if active {
                                                palette.active_border.gpui()
                                            } else {
                                                palette.border.gpui()
                                            })
                                            .text_size(px(10.5))
                                            .text_color(if active {
                                                palette.primary.gpui()
                                            } else {
                                                palette.muted.gpui()
                                            })
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.image_diff_overlay_opacity = value;
                                                    cx.notify();
                                                }),
                                            )
                                            .child(format!("{label_pct}%"))
                                    }))
                                    .child(
                                        div()
                                            .id("img-overlay-plus")
                                            .px(px(5.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(palette.panel.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .text_xs()
                                            .text_color(palette.text.gpui())
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                    this.image_diff_overlay_opacity =
                                                        (this.image_diff_overlay_opacity + 0.1)
                                                            .clamp(0.0, 1.0);
                                                    cx.notify();
                                                }),
                                            )
                                            .child("+"),
                                    ),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .p(px(10.0))
                            .rounded(px(8.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.diff.del_gutter.gpui())
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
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
                                            .child(old_meta.clone()),
                                    ),
                            )
                            .child(render_image_preview_surface(
                                old_image,
                                old_meta,
                                decode_fallback.clone(),
                                palette.muted.gpui(),
                                palette.chrome.gpui(),
                                palette.border.gpui(),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .p(px(10.0))
                            .rounded(px(8.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.diff.add_gutter.gpui())
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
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
                                            .child(new_meta.clone()),
                                    ),
                            )
                            .child(render_image_preview_surface(
                                new_image,
                                new_meta,
                                decode_fallback,
                                palette.muted.gpui(),
                                palette.chrome.gpui(),
                                palette.border.gpui(),
                            )),
                    )
                    .into_any_element()
            };

            let body = div()
                .flex_1()
                .min_h_0()
                .p(px(14.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.text.gpui())
                                        .child(format!(
                                            "{} ({})",
                                            if locale == Locale::Tr {
                                                "Görsel Diff Önizlemesi"
                                            } else {
                                                "Visual Image Diff Preview"
                                            },
                                            img_data.extension.to_uppercase()
                                        )),
                                )
                                .child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(palette.card.gpui())
                                        .border_1()
                                        .border_color(palette.border.gpui())
                                        .font_family(crate::theme::active_code_font())
                                        .text_size(px(10.5))
                                        .text_color(palette.muted.gpui())
                                        .child(delta_label),
                                ),
                        )
                        .when(can_overlay, |el| {
                            el.child(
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
                                    .on_click(cx.listener(|this, _, _, cx| {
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
                            )
                        }),
                )
                .child(preview_content);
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
            let reason = diff.truncated_reason.clone().unwrap_or_else(|| {
                if locale == Locale::Tr {
                    "Performans için diff kısaltıldı".to_string()
                } else {
                    "Diff truncated for responsiveness".to_string()
                }
            });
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
                        .on_click(cx.listener(move |this, _, _, cx| {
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
        // plus a live scroll-tracked viewport thumb with accurate click, drag, and wheel scroll.
        let markers = diff.overview_markers_for_mode(mode);
        let ruler_add = palette.diff.add_ruler.gpui();
        let ruler_del = palette.diff.del_ruler.gpui();
        let ruler_mod = palette.diff.mod_ruler.gpui();
        let ruler_sub = palette.subtle.gpui();
        let ruler_dragging = matches!(self.active_drag, Some((DragTarget::DiffOverviewRuler, _)));
        let ruler_hovered = self.diff_ruler_hovered;
        let thumb_alpha = if ruler_dragging {
            0x99
        } else if ruler_hovered {
            0x77
        } else {
            0x55
        };
        let thumb_color = ColorToken::rgba(palette.primary.0 >> 8, thumb_alpha).gpui();
        let scroll_handle_for_ruler = self.diff_list_state.scroll_handle.clone();
        let ruler_canvas = canvas(
            |_, _, _| (),
            move |bounds: Bounds<gpui::Pixels>, (), window, _cx| {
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

                // Live scroll-tracked draggable viewport indicator thumb
                let state = scroll_handle_for_ruler.0.borrow();
                let viewport_h = f32::from(state.base_handle.bounds().size.height);
                let max_scroll = f32::from(state.base_handle.max_offset().y);
                let scroll_top = (-f32::from(state.base_handle.offset().y)).max(0.0);
                drop(state);

                let track_h = (h_px - RULER_TRACK_PAD_Y * 2.0).max(0.0);
                if let Some(thumb) = compute_vertical_scrollbar_thumb(
                    viewport_h,
                    max_scroll,
                    scroll_top,
                    track_h,
                    RULER_MIN_THUMB_PX,
                ) {
                    let thumb_y = f32::from(bounds.origin.y) + RULER_TRACK_PAD_Y + thumb.top;
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                point(bounds.origin.x, px(thumb_y)),
                                size(bounds.size.width, px(thumb.height)),
                            ),
                            thumb_color,
                        )
                        .corner_radii(px(2.0)),
                    );
                }
            },
        )
        .size_full();

        let ruler = div()
            .id("diff-canvas-overview-ruler")
            .w(px(12.0))
            .h_full()
            .bg(if ruler_dragging || ruler_hovered {
                palette.chrome.gpui()
            } else {
                palette.diff.ruler_bg.gpui()
            })
            .border_l_1()
            .border_color(palette.border.gpui())
            .relative()
            .overflow_hidden()
            .flex_shrink_0()
            .cursor_pointer()
            .on_hover(cx.listener(|this, hovered, _, cx| {
                if this.diff_ruler_hovered != *hovered {
                    this.diff_ruler_hovered = *hovered;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    let Some((track_top, thumb)) = this
                        .diff_list_state
                        .vertical_scrollbar_metrics(RULER_TRACK_PAD_Y, RULER_MIN_THUMB_PX)
                    else {
                        return;
                    };
                    let pointer_y = f32::from(ev.position.y);
                    let local_y = pointer_y - track_top;
                    let hit_thumb = local_y >= thumb.top && local_y <= thumb.top + thumb.height;
                    let grab_offset = if hit_thumb {
                        local_y - thumb.top
                    } else {
                        let centered = thumb.height * 0.5;
                        let next_top =
                            scroll_top_for_thumb_drag(pointer_y, track_top, centered, thumb);
                        this.diff_list_state.set_scroll_top(next_top);
                        centered
                    };
                    this.diff_ruler_grab_offset = grab_offset;
                    this.active_drag = Some((DragTarget::DiffOverviewRuler, ev.position));
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                if !ev.modifiers.shift {
                    let delta = ev.delta.pixel_delta(px(24.0));
                    let dy = f32::from(delta.y);
                    if dy.abs() > 0.1 {
                        this.diff_list_state.scroll_by_delta_y(dy);
                        cx.notify();
                        cx.stop_propagation();
                    }
                }
            }))
            .child(ruler_canvas);

        let list_with_scrollbar = self.wrap_virtual_list_scrollbar(
            if is_commit_diff {
                "commit-diff-scrollbar"
            } else {
                "working-diff-scrollbar"
            },
            &self.diff_list_state,
            list,
            self.typography.code_line_height_px.max(18.0),
            cx,
        );

        let search_bar = self.diff_search_open.then(|| {
            let query = self.diff_search_input.read(cx).text().to_string();
            let matches = Self::diff_search_matching_rows(&diff, mode, &query);
            let total = matches.len();
            let active_display = if total == 0 {
                0
            } else {
                (self.diff_search_match_idx % total) + 1
            };
            let sb_close = self.status_bar.clone();
            div()
                .w_full()
                .px(px(8.0))
                .py(px(4.0))
                .bg(palette.chrome.gpui())
                .border_b_1()
                .border_color(palette.border.gpui())
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(div().w(px(200.0)).child(self.diff_search_input.clone()))
                .child(
                    div()
                        .text_xs()
                        .font_family(crate::theme::active_code_font())
                        .text_color(if total > 0 {
                            palette.primary.gpui()
                        } else {
                            palette.subtle.gpui()
                        })
                        .child(if query.is_empty() {
                            String::new()
                        } else if total == 0 {
                            if locale == Locale::Tr {
                                "0 eşleşme".to_string()
                            } else {
                                "0 matches".to_string()
                            }
                        } else {
                            format!("{active_display}/{total}")
                        }),
                )
                .child(Self::action_chip(
                    "diff-search-prev",
                    "↑",
                    false,
                    false,
                    cx.listener(|this, _, _, cx| this.step_diff_search_match(false, cx)),
                ))
                .child(Self::action_chip(
                    "diff-search-next",
                    "↓",
                    false,
                    false,
                    cx.listener(|this, _, _, cx| this.step_diff_search_match(true, cx)),
                ))
                .child(
                    div()
                        .id("diff-search-close")
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(palette.panel.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .cursor_pointer()
                        .on_hover(move |hovered, _, cx| {
                            let hint = hovered.then(|| {
                                if locale == Locale::Tr {
                                    "Diff aramasını kapat (Esc)".to_string()
                                } else {
                                    "Close diff search (Esc)".to_string()
                                }
                            });
                            sb_close.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                                this.diff_search_open = false;
                                cx.notify();
                            }),
                        )
                        .child(render_ui_icon(UiIcon::Close, 10.0, palette.muted.gpui())),
                )
        });

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                let key = &ev.keystroke;
                if (key.modifiers.control || key.modifiers.platform) && key.key.as_str() == "f" {
                    this.open_diff_search(window, cx);
                    cx.stop_propagation();
                } else if key.key.as_str() == "escape" && this.diff_search_open {
                    this.diff_search_open = false;
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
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
            .when_some(search_bar, ParentElement::child)
            .when_some(truncation_banner, ParentElement::child)
            .when_some(ignore_ws_banner, ParentElement::child)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(list_with_scrollbar)
                    .child(ruler),
            )
    }

    pub(crate) fn open_diff_search(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.diff_search_open = true;
        self.diff_search_input
            .update(cx, |f, cx| f.select_all_and_focus(window, cx));
        cx.notify();
    }

    pub(crate) fn toggle_diff_search(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.diff_search_open {
            self.diff_search_open = false;
            cx.notify();
        } else {
            self.open_diff_search(window, cx);
        }
    }

    pub(crate) fn diff_search_matching_rows(
        diff: &ComputedDiff,
        mode: DiffViewMode,
        query: &str,
    ) -> Vec<usize> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        match mode {
            DiffViewMode::Split => diff
                .split_rows
                .iter()
                .enumerate()
                .filter_map(|(idx, row)| {
                    let hit = row.left_text.to_lowercase().contains(&needle)
                        || row.right_text.to_lowercase().contains(&needle);
                    hit.then_some(idx)
                })
                .collect(),
            DiffViewMode::Unified => diff
                .unified_rows
                .iter()
                .enumerate()
                .filter_map(|(idx, row)| {
                    row.text.to_lowercase().contains(&needle).then_some(idx)
                })
                .collect(),
        }
    }

    pub(crate) fn jump_to_current_diff_search_match(&mut self, cx: &mut Context<Self>) {
        let is_commit_diff = self.center_tab == CenterTab::CommitDiff;
        let diff_opt = if is_commit_diff {
            self.active_commit_diff.clone()
        } else {
            self.active_working_diff.clone()
        };
        let Some(diff) = diff_opt else {
            cx.notify();
            return;
        };
        let mode = self.diff_options.mode;
        let query = self.diff_search_input.read(cx).text().to_string();
        let matches = Self::diff_search_matching_rows(&diff, mode, &query);
        if matches.is_empty() {
            cx.notify();
            return;
        }
        let target_idx = self.diff_search_match_idx % matches.len();
        self.diff_search_match_idx = target_idx;
        let row_idx = matches[target_idx];
        let total_rows = match mode {
            DiffViewMode::Split => diff.split_rows.len(),
            DiffViewMode::Unified => diff.unified_rows.len(),
        };
        self.diff_list_state.select_centered(row_idx, total_rows);
        cx.notify();
    }

    pub(crate) fn step_diff_search_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        let is_commit_diff = self.center_tab == CenterTab::CommitDiff;
        let diff_opt = if is_commit_diff {
            self.active_commit_diff.clone()
        } else {
            self.active_working_diff.clone()
        };
        let Some(diff) = diff_opt else {
            return;
        };
        let mode = self.diff_options.mode;
        let query = self.diff_search_input.read(cx).text().to_string();
        let matches = Self::diff_search_matching_rows(&diff, mode, &query);
        if matches.is_empty() {
            return;
        }
        let len = matches.len();
        self.diff_search_match_idx = if forward {
            (self.diff_search_match_idx + 1) % len
        } else if self.diff_search_match_idx == 0 {
            len - 1
        } else {
            self.diff_search_match_idx - 1
        };
        let row_idx = matches[self.diff_search_match_idx];
        let total_rows = match mode {
            DiffViewMode::Split => diff.split_rows.len(),
            DiffViewMode::Unified => diff.unified_rows.len(),
        };
        self.diff_list_state.select_centered(row_idx, total_rows);
        cx.notify();
    }

    #[allow(clippy::too_many_lines)]
    fn render_diff_empty_state(&self, is_commit_diff: bool, cx: &mut Context<Self>) -> gpui::Div {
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
                    card =
                        card.child(div().text_xs().text_color(palette.muted.gpui()).child(
                            if is_tr {
                                "Bu commit'te değişen dosya bulunmuyor."
                            } else {
                                "This commit has no changed files to display."
                            },
                        ))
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
                                    .on_click(cx.listener(|this, _, _, cx| {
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
                        let status_color = file.status.status_color(palette);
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
                                .on_click(cx.listener(move |this, _, _, cx| {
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
                                        .child(render_ui_icon(icon.ui_icon, 13.0, icon_color))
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
                                    .on_click(cx.listener(|this, _, _, cx| {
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
                                .on_click(cx.listener(|this, _, _, cx| {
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
                            .on_click(cx.listener(|this, _, _, cx| {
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
                let status_color = file.status.status_color(palette);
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
                        .on_click(cx.listener(move |this, _, _, cx| {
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
                                .child(render_ui_icon(icon.ui_icon, 13.0, icon_color))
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
                            .on_click(cx.listener(|this, _, _, cx| {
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
        let locale = active_locale();
        let Some(diff) = diff_opt else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(palette.subtle.gpui())
                .child(if locale == Locale::Tr {
                    "Diff'ini incelemek için bir dosya seçin"
                } else {
                    "Select a file to inspect its diff"
                });
        };

        let mode = self.diff_options.mode;
        let dark = palette.resolved.is_dark();
        let hl = if !diff.is_binary && diff.split_rows.len() <= 1_500 {
            let key_matches =
                self.readonly_diff_highlight_key
                    .as_ref()
                    .is_some_and(|(fp, is_dark, path)| {
                        *fp == diff.raw_diff_fingerprint
                            && *is_dark == dark
                            && path.as_str() == diff.path.as_str()
                    });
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
                    .on_click(cx.listener(|this, _, _, cx| {
                            this.diff_options.mode = match this.diff_options.mode {
                                DiffViewMode::Split => DiffViewMode::Unified,
                                DiffViewMode::Unified => DiffViewMode::Split,
                            };
                            cx.notify();
                        }),
                    )
                    .child(match mode {
                        DiffViewMode::Split => {
                            if locale == Locale::Tr { "Yan Yana" } else { "Split" }
                        }
                        DiffViewMode::Unified => {
                            if locale == Locale::Tr { "Birleşik" } else { "Unified" }
                        }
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
            .child(self.wrap_virtual_list_scrollbar(
                "readonly-diff-scrollbar",
                &self.readonly_diff_list_state,
                list,
                line_h,
                cx,
            ))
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
                self.diff_list_state.select_centered(target, total);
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
fn render_hunk_header_row(
    is_split: bool,
    row_idx: usize,
    hunk_idx: usize,
    header_text: String,
    omitted_lines: Option<usize>,
    hunk_checked: bool,
    allow_stage_controls: bool,
    staged_view: bool,
    is_commit_diff: bool,
    line_h: f32,
    cx: &mut Context<CockpitWorkspace>,
) -> gpui::AnyElement {
    let palette = active_palette();
    let locale = active_locale();
    let (row_id, chk_id, omit_id, stage_id, discard_id) = if is_split {
        (
            "split-hunk",
            "split-hunk-chk",
            "split-omitted-expand",
            "hunk-stage-btn",
            "hunk-discard-btn",
        )
    } else {
        (
            "uni-hunk",
            "uni-hunk-chk",
            "uni-omitted-expand",
            "uni-hunk-stage",
            "uni-hunk-discard",
        )
    };
    div()
        .id((row_id, row_idx))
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
                            .id((chk_id, row_idx))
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
                            .on_click(cx.listener(move |this, _, _, cx| {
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
                            .id((omit_id, row_idx))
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
                            .on_click(cx.listener(move |this, _, _, cx| {
                                    this.diff_options.full_context = true;
                                    this.reload_active_diff(is_commit_diff, cx);
                                }),
                            )
                            .child(if locale == Locale::Tr {
                                format!("⋮ {n} değişmemiş satır gizli")
                            } else {
                                format!("⋮ {n} unchanged omitted")
                            }),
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
                            .id((stage_id, row_idx))
                            .px(px(7.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(palette.select_soft.gpui())
                            .border_1()
                            .border_color(palette.active_border.gpui())
                            .text_xs()
                            .text_color(palette.primary.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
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
                                .id((discard_id, row_idx))
                                .px(px(7.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .text_xs()
                                .text_color(palette.danger.gpui())
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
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
        .into_any_element()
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

    if row.is_hunk_header {
        let header_text = row
            .hunk_header_text
            .as_deref()
            .unwrap_or_default()
            .to_string();
        return render_hunk_header_row(
            true,
            row_idx,
            row.hunk_index,
            header_text,
            omitted_lines,
            hunk_checked,
            allow_stage_controls,
            staged_view,
            is_commit_diff,
            line_h,
            cx,
        );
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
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
        return render_hunk_header_row(
            false,
            row_idx,
            row.hunk_index,
            row.text.to_string(),
            omitted_lines,
            hunk_checked,
            allow_stage_controls,
            staged_view,
            is_commit_diff,
            line_h,
            cx,
        );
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
                                        .on_click(cx.listener(move |this, _, _, cx| {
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
/// char-boundary-safe style runs over the tab-expanded line text using a single linear
/// two-pointer merge scan (`O(W + S)`).
#[cfg(any(feature = "gui", test))]
#[allow(clippy::too_many_lines)]
fn build_line_style_runs(
    raw_text: &str,
    tab_width: u8,
    inline_spans: &[InlineSpan],
    syntax_spans: Option<&[SyntaxTokenSpan]>,
) -> (String, Vec<LineStyleRun>) {
    let has_word = inline_spans.iter().any(|s| s.emphasized);
    let has_syn = syntax_spans.is_some_and(|s| !s.is_empty());
    if !has_word && !has_syn {
        if !raw_text.contains('\t') {
            return (raw_text.to_string(), Vec::new());
        }
        return (expand_tabs_with_map(raw_text, tab_width).0, Vec::new());
    }

    let (expanded, byte_map) = expand_tabs_with_map(raw_text, tab_width);
    let map_offset = |raw_off: usize| -> usize {
        byte_map.as_ref().map_or(raw_off, |m| {
            m.get(raw_off).copied().unwrap_or(expanded.len())
        })
    };

    let mut word_ranges: Vec<(usize, usize)> = Vec::new();
    let mut word_sorted = true;
    if has_word {
        word_ranges.reserve(inline_spans.len());
        let mut prev_start = 0usize;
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
                    if a < prev_start {
                        word_sorted = false;
                    }
                    prev_start = a;
                    word_ranges.push((a, b));
                }
            }
        }
        if !word_sorted {
            word_ranges.sort_unstable_by_key(|&(a, b)| (a, b));
        }
        // Coalesce overlapping/adjacent word-diff ranges so the two-pointer scan sees
        // strictly disjoint sorted intervals.
        if word_ranges.len() > 1 {
            let mut write = 0usize;
            for read in 1..word_ranges.len() {
                let (a, b) = word_ranges[read];
                if a <= word_ranges[write].1 {
                    word_ranges[write].1 = word_ranges[write].1.max(b);
                } else {
                    write += 1;
                    word_ranges[write] = (a, b);
                }
            }
            word_ranges.truncate(write + 1);
        }
    }

    let mut syn_ranges: Vec<(usize, usize, u32, bool, bool)> = Vec::new();
    let mut syn_sorted = true;
    if let Some(tokens) = syntax_spans.filter(|t| !t.is_empty()) {
        syn_ranges.reserve(tokens.len());
        let mut prev_start = 0usize;
        for t in tokens {
            if t.start_byte < t.end_byte
                && t.end_byte <= raw_text.len()
                && raw_text.is_char_boundary(t.start_byte)
                && raw_text.is_char_boundary(t.end_byte)
            {
                let a = map_offset(t.start_byte);
                let b = map_offset(t.end_byte);
                if a < b && b <= expanded.len() {
                    if a < prev_start {
                        syn_sorted = false;
                    }
                    prev_start = a;
                    syn_ranges.push((a, b, t.rgb, t.bold, t.italic));
                }
            }
        }
        if !syn_sorted {
            syn_ranges.sort_unstable_by_key(|&(a, b, _, _, _)| (a, b));
        }
    }

    if word_ranges.is_empty() && syn_ranges.is_empty() {
        return (expanded, Vec::new());
    }

    let mut runs: Vec<LineStyleRun> = Vec::with_capacity(word_ranges.len() + syn_ranges.len());
    let mut wi = 0usize;
    let mut si = 0usize;
    let mut cursor = 0usize;
    let max_len = expanded.len();

    while wi < word_ranges.len() || si < syn_ranges.len() {
        while wi < word_ranges.len() && word_ranges[wi].1 <= cursor {
            wi += 1;
        }
        while si < syn_ranges.len() && syn_ranges[si].1 <= cursor {
            si += 1;
        }
        let w = word_ranges.get(wi).copied();
        let s = syn_ranges.get(si).copied();
        if w.is_none() && s.is_none() {
            break;
        }

        let in_word = w.is_some_and(|(wa, wb)| wa <= cursor && cursor < wb);
        let active_syn = s.filter(|&(sa, sb, _, _, _)| sa <= cursor && cursor < sb);

        if !in_word && active_syn.is_none() {
            let next_w = w.map_or(usize::MAX, |(wa, _)| wa);
            let next_s = s.map_or(usize::MAX, |(sa, _, _, _, _)| sa);
            cursor = next_w.min(next_s).min(max_len);
            if cursor >= max_len {
                break;
            }
            continue;
        }

        let word_next = w.map_or(usize::MAX, |(wa, wb)| if in_word { wb } else { wa });
        let syn_next = s.map_or(usize::MAX, |(sa, sb, _, _, _)| {
            if active_syn.is_some() { sb } else { sa }
        });
        let end = word_next.min(syn_next).min(max_len);
        if end <= cursor {
            cursor = cursor.saturating_add(1);
            continue;
        }

        let a = cursor;
        let b = end;
        cursor = end;

        if !expanded.is_char_boundary(a) || !expanded.is_char_boundary(b) {
            continue;
        }

        let fg_rgb = active_syn.map(|t| t.2);
        let bold = active_syn.is_some_and(|t| t.3);
        let italic = active_syn.is_some_and(|t| t.4);
        let bg_word = in_word;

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

    #[test]
    fn formats_image_size_delta_for_added_removed_and_unchanged_sizes() {
        assert_eq!(super::format_image_size_delta(None, Some(2048)), "+2.0 KiB");
        assert_eq!(super::format_image_size_delta(Some(3072), None), "-3.0 KiB");
        assert_eq!(
            super::format_image_size_delta(Some(1024), Some(1024)),
            "0.0 KiB"
        );
    }

    #[test]
    fn build_line_style_runs_merges_overlapping_word_spans_and_unsorted_inputs_linearly() {
        let raw = "fn compute(alpha: i32, beta: i32) -> i32";
        // Unsorted + overlapping word-diff spans covering "alpha: i32" and "i32, beta".
        let a_start = raw.find("alpha").unwrap();
        let b_end = raw.find("beta").unwrap() + 4;
        let inline = vec![
            InlineSpan {
                start_byte: a_start + 7,
                end_byte: b_end,
                emphasized: true,
            },
            InlineSpan {
                start_byte: a_start,
                end_byte: a_start + 10,
                emphasized: true,
            },
        ];
        let syntax = vec![
            SyntaxTokenSpan {
                start_byte: 0,
                end_byte: 2, // "fn"
                rgb: 0xAA_00_00,
                bold: true,
                italic: false,
            },
            SyntaxTokenSpan {
                start_byte: a_start,
                end_byte: a_start + 5, // "alpha"
                rgb: 0x00_AA_00,
                bold: false,
                italic: true,
            },
        ];

        let (expanded, runs) = build_line_style_runs(raw, 4, &inline, Some(&syntax));
        assert_eq!(expanded, raw);
        // Verify sorted, non-overlapping runs covering both syntax and merged word spans.
        for win in runs.windows(2) {
            assert!(win[0].end <= win[1].start, "overlapping runs: {runs:?}");
        }
        assert_eq!(&expanded[runs[0].start..runs[0].end], "fn");
        assert!(runs[0].bold && !runs[0].bg_word);
        assert_eq!(&expanded[runs[1].start..runs[1].end], "alpha");
        assert!(runs[1].italic && runs[1].bg_word && runs[1].fg_rgb == Some(0x00_AA_00));
        assert_eq!(&expanded[runs[2].start..runs[2].end], ": i32, beta");
        assert!(runs[2].bg_word && runs[2].fg_rgb.is_none());
    }
}
