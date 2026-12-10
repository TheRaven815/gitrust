//! Virtualized Commit History & High-DPI Vector Commit Graph with structured search
//! (`author:`, `branch:`, `after:`, `before:`, `path:`, SHA, keyword), 200-commit pagination,
//! cubic-bezier lane curves, double-ring `HEAD` node, and dimmed Conventional Commit prefixes.

#[cfg(feature = "gui")]
use gpui::{
    Bounds, Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    PathBuilder, ScrollWheelEvent, StatefulInteractiveElement, Styled, Window, canvas, div, fill,
    point, prelude::FluentBuilder, px, size,
};

#[cfg(feature = "gui")]
use gitrust_core::{Locale, active_locale, split_conventional_prefix};

#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::components::virtual_list::{
    build_virtual_list, compute_vertical_scrollbar_thumb, scroll_top_for_thumb_drag,
};
#[cfg(feature = "gui")]
use crate::theme::{active_palette, author_avatar_color, author_initials};
#[cfg(feature = "gui")]
use crate::workspace::model::RefKind;
#[cfg(feature = "gui")]
use crate::workspace::{CockpitWorkspace, DragTarget};

#[cfg(feature = "gui")]
const LANE_SPACING_PX: f32 = 12.0;
#[cfg(feature = "gui")]
const GRAPH_LEFT_PAD_PX: f32 = 8.0;
#[cfg(feature = "gui")]
pub(crate) const SCROLLBAR_TRACK_PAD_Y: f32 = 2.0;
#[cfg(feature = "gui")]
pub(crate) const SCROLLBAR_MIN_THUMB_PX: f32 = 24.0;
#[cfg(feature = "gui")]
const SCROLLBAR_WIDTH_PX: f32 = 10.0;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    /// Renders the structured history search bar + virtualized 200-commit paginated log with
    /// vector cubic-bezier lane graph.
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_history_log_view(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let locale = active_locale();
        let has_more = self.history.has_more;
        let count = self.history.commits.len();
        let max_lanes = self
            .history
            .commits
            .iter()
            .map(|commit| {
                commit
                    .graph
                    .as_ref()
                    .map_or(commit.lane + 1, |graph| graph.active_lane_count)
            })
            .max()
            .unwrap_or(1);
        let graph_span = max_lanes.clamp(1, 8) as f32 * LANE_SPACING_PX;
        let lane_spacing = graph_span / max_lanes as f32;
        let active_filter = !self.history.search_input.read(cx).text().trim().is_empty();

        let all_branches_scope =
            matches!(self.history.scope, gitrust_core::HistoryScope::AllBranches);
        let ref_scope_label = match &self.history.scope {
            gitrust_core::HistoryScope::Ref(r) => Some(r.clone()),
            _ => None,
        };
        let search_bar = div()
            .w_full()
            .h(px(28.0))
            .px(px(8.0))
            .bg(palette.card.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id("log-scope-toggle")
                    .px(px(6.0))
                    .py(px(1.5))
                    .rounded(px(4.0))
                    .bg(if all_branches_scope || ref_scope_label.is_some() {
                        palette.select_soft.gpui()
                    } else {
                        palette.panel.gpui()
                    })
                    .border_1()
                    .border_color(if all_branches_scope || ref_scope_label.is_some() {
                        palette.active_border.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(if all_branches_scope || ref_scope_label.is_some() {
                        palette.primary.gpui()
                    } else {
                        palette.muted.gpui()
                    })
                    .cursor_pointer()
                    .flex_shrink_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            let next = match this.history.scope {
                                gitrust_core::HistoryScope::Head => {
                                    gitrust_core::HistoryScope::AllBranches
                                }
                                gitrust_core::HistoryScope::AllBranches
                                | gitrust_core::HistoryScope::Ref(_) => {
                                    gitrust_core::HistoryScope::Head
                                }
                            };
                            this.execute_command(
                                crate::components::overlays::CommandId::SetHistoryScope(next),
                                window,
                                cx,
                            );
                        }),
                    )
                    .child(if let Some(ref r) = ref_scope_label {
                        format!("Ref: {r}")
                    } else if all_branches_scope {
                        if locale == Locale::Tr {
                            "Tüm Dallar".to_string()
                        } else {
                            "All Branches".to_string()
                        }
                    } else {
                        "HEAD".to_string()
                    }),
            )
            .child(render_ui_icon(UiIcon::Search, 12.0, palette.subtle.gpui()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.history.search_input.clone()),
            )
            .when(active_filter, |el| {
                el.child(
                    div()
                        .id("history-search-clear")
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(palette.panel.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.history
                                    .search_input
                                    .update(cx, crate::text_field::TextField::clear);
                                this.reload_commit_history(false, cx);
                            }),
                        )
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(render_ui_icon(UiIcon::Close, 10.0, palette.muted.gpui())),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .flex_shrink_0()
                    .when(self.history.selected_commit_indices.len() >= 2, |el| {
                        el.child(
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(palette.select_soft.gpui())
                                .border_1()
                                .border_color(palette.active_border.gpui())
                                .text_size(px(10.5))
                                .font_family(crate::theme::active_code_font())
                                .text_color(palette.primary.gpui())
                                .child(format!(
                                    "{} sel",
                                    self.history.selected_commit_indices.len()
                                )),
                        )
                    })
                    .child(
                        div()
                            .id("log-select-all-btn")
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(palette.panel.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_size(px(10.5))
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(
                                        crate::components::overlays::CommandId::SelectAllCommits,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child("All"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.subtle.gpui())
                            .child(format!("{count}{}", if has_more { "+" } else { "" })),
                    ),
            );

        let list = build_virtual_list(
            "virtual-commit-log",
            count,
            &self.history.log_list_state,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let palette = active_palette();
                let mut rows = Vec::with_capacity(range.len());

                for idx in range {
                    let Some(commit) = this.history.commits.get(idx) else {
                        continue;
                    };
                    let selected = this.history.log_list_state.selected_index == Some(idx)
                        || this.history.selected_commit_indices.contains(&idx);
                    let avatar_bg = author_avatar_color(palette, &commit.author);
                    let initials = author_initials(&commit.author);
                    let status_bar_hover = this.status_bar.clone();
                    let hover_text = format!(
                        "{} — {} · {} ({})",
                        commit.short_sha, commit.summary, commit.author, commit.iso_date
                    );

                    // Vector commit graph lane + cubic-bezier curve canvas (pixel-aligned)
                    let graph_opt = commit.graph.clone();
                    let fallback_lane = commit.lane;
                    let is_head_row = commit.refs.iter().any(|(k, _)| *k == RefKind::Head);
                    let graph_w = GRAPH_LEFT_PAD_PX * 2.0 + graph_span;
                    let lane_palette = palette.graph_lanes;
                    let panel_bg = if selected {
                        palette.select_soft.gpui()
                    } else {
                        palette.panel.gpui()
                    };

                    let graph_canvas = canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            let scale = window.scale_factor();
                            let snap = |raw: f32| px((raw * scale).round() / scale);
                            let rail_width = snap(1.75).max(px(1.0 / scale));
                            let x_for = |lane: usize| -> gpui::Pixels {
                                let raw = f32::from(bounds.origin.x)
                                    + GRAPH_LEFT_PAD_PX
                                    + (lane as f32) * lane_spacing;
                                snap(raw) + rail_width / 2.0
                            };
                            let top_y = bounds.origin.y;
                            let mid_y = snap(f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5);
                            let bot_y = bounds.origin.y + bounds.size.height;
                            let rail = |window: &mut Window, x, top, bottom, color| {
                                window.paint_quad(fill(Bounds::new(point(x - rail_width / 2.0, top), size(rail_width, bottom - top)), color));
                            };

                            if let Some(ref g) = graph_opt {
                                // 1. Pass-through rails
                                for &(lane_idx, color_idx) in &g.pass_through_lanes {
                                    rail(window, x_for(lane_idx), top_y, bot_y, lane_palette[color_idx % lane_palette.len()].gpui());
                                }

                                // 2. Outgoing edges (straight or smooth cubic-bezier curves)
                                for edge in &g.outgoing_edges {
                                    let x0 = x_for(edge.from_lane);
                                    let x1 = x_for(edge.to_lane);
                                    let color = lane_palette[edge.color_idx % lane_palette.len()].gpui();
                                    if edge.from_lane == edge.to_lane {
                                        rail(window, x0, mid_y, bot_y, color);
                                        continue;
                                    }
                                    let mut pb = PathBuilder::stroke(rail_width);
                                    pb.move_to(point(x0, mid_y));
                                        let ctrl_y =
                                            px(f32::midpoint(f32::from(mid_y), f32::from(bot_y)));
                                        pb.cubic_bezier_to(
                                            point(x1, bot_y),
                                            point(x0, ctrl_y),
                                            point(x1, ctrl_y),
                                        );
                                    if let Ok(path) = pb.build() {
                                        window.paint_path(path, color);
                                    }
                                }

                                if g.has_incoming {
                                    rail(window, x_for(g.lane), top_y, mid_y, lane_palette[g.color_idx % lane_palette.len()].gpui());
                                }

                                // 3. Commit node circle (+ double-ring halo for HEAD)
                                let node_x = x_for(g.lane);
                                let node_color =
                                    lane_palette[g.color_idx % lane_palette.len()].gpui();
                                if g.is_head || is_head_row {
                                    paint_circle(window, node_x, mid_y, px(5.5), node_color);
                                    paint_circle(window, node_x, mid_y, px(3.6), panel_bg);
                                    paint_circle(window, node_x, mid_y, px(2.2), node_color);
                                } else {
                                    paint_circle(window, node_x, mid_y, px(3.4), node_color);
                                }
                            } else {
                                let node_x = x_for(fallback_lane);
                                let node_color =
                                    lane_palette[fallback_lane % lane_palette.len()].gpui();
                                if is_head_row {
                                    paint_circle(window, node_x, mid_y, px(5.5), node_color);
                                    paint_circle(window, node_x, mid_y, px(3.6), panel_bg);
                                    paint_circle(window, node_x, mid_y, px(2.2), node_color);
                                } else {
                                    paint_circle(window, node_x, mid_y, px(3.4), node_color);
                                }
                            }
                        },
                    )
                    .w(px(graph_w))
                    .h_full()
                    .flex_shrink_0();

                    // Ref badges
                    let mut ref_badges = div().flex().items_center().gap(px(3.0)).flex_shrink_0();
                    for (kind, name) in &commit.refs {
                        let (bg, fg) = match kind {
                            RefKind::Head => (palette.select_soft.gpui(), palette.primary.gpui()),
                            RefKind::Local => (palette.card.gpui(), palette.text.gpui()),
                            RefKind::Remote => {
                                (palette.diff.mod_line_bg.gpui(), palette.remote.gpui())
                            }
                            RefKind::Tag => (palette.card.gpui(), palette.warning.gpui()),
                        };
                        ref_badges = ref_badges.child(
                            div()
                                .px(px(4.0))
                                .py(px(0.5))
                                .rounded(px(3.0))
                                .bg(bg)
                                .border_1()
                                .border_color(palette.border.gpui())
                                .text_size(px(10.5))
                                .font_family(crate::theme::active_code_font())
                                .text_color(fg)
                                .child(name.clone()),
                        );
                    }

                    // Dimmed Conventional Commit prefix + primary message body
                    let (conv_prefix, msg_rest) = split_conventional_prefix(&commit.summary);
                    let summary_el = div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .when_some(conv_prefix, |el, pfx| {
                            el.child(
                                div()
                                    .font_family(crate::theme::active_code_font())
                                    .text_xs()
                                    .text_color(palette.subtle.gpui())
                                    .flex_shrink_0()
                                    .child(pfx.to_string()),
                            )
                        })
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text.gpui())
                                .truncate()
                                .child(msg_rest.to_string()),
                        );

                    let sha_for_click = commit.sha.clone();
                    let sha_for_ctx = commit.sha.clone();
                    let ci_badge = this.render_ci_badge_pill(("commit-ci", idx), &commit.sha, cx);
                    rows.push(
                        div()
                            .id(("commit-row", idx))
                            .w_full()
                            .h(px(26.0))
                            .px(px(6.0))
                            .bg(panel_bg)
                            .border_b_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| hover_text.clone());
                                status_bar_hover.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    if ev.modifiers.shift {
                                        let anchor = this.history.log_list_state.selected_index.unwrap_or(idx);
                                        let (lo, hi) = if anchor <= idx { (anchor, idx) } else { (idx, anchor) };
                                        this.history.selected_commit_indices.clear();
                                        for i in lo..=hi {
                                            this.history.selected_commit_indices.insert(i);
                                        }
                                        this.history.log_list_state.selected_index = Some(idx);
                                        this.refresh_multi_commit_summary(cx);
                                    } else if ev.modifiers.control || ev.modifiers.platform {
                                        if let Some(prev) = this.history.log_list_state.selected_index
                                            && this.history.selected_commit_indices.is_empty()
                                        {
                                            this.history.selected_commit_indices.insert(prev);
                                        }
                                        if !this.history.selected_commit_indices.remove(&idx) {
                                            this.history.selected_commit_indices.insert(idx);
                                        }
                                        this.history.log_list_state.selected_index = Some(idx);
                                        this.refresh_multi_commit_summary(cx);
                                    } else {
                                        this.history.selected_commit_indices.clear();
                                        this.history.multi_commit_summary = None;
                                        this.select_commit_row(idx, &sha_for_click, cx);
                                    }
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    let x: f32 = ev.position.x.into();
                                    let y: f32 = ev.position.y.into();
                                    let loc = gitrust_core::active_locale();
                                    let is_tr = loc == gitrust_core::Locale::Tr;
                                    let rv_shas: Vec<String> = if this.history.selected_commit_indices.len() >= 2
                                        && this.history.selected_commit_indices.contains(&idx)
                                    {
                                        this.history.selected_commit_indices
                                            .iter()
                                            .filter_map(|&i| this.history.commits.get(i).map(|c| c.sha.clone()))
                                            .collect()
                                    } else {
                                        vec![sha_for_ctx.clone()]
                                    };
                                    // Cherry-pick replays chronologically (oldest -> newest); revert keeps newest -> oldest.
                                    let mut cp_shas = rv_shas.clone();
                                    cp_shas.reverse();
                                    let mut ctx_items = vec![
                                        crate::components::overlays::ContextMenuItem::Action {
                                            id: crate::components::overlays::CommandId::OpenCreateBranchAtCommit(
                                                sha_for_ctx.clone(),
                                            ),
                                            label: if is_tr {
                                                "Buradan Yeni Branch Oluştur...".to_string()
                                            } else {
                                                "New Branch from Here...".to_string()
                                            },
                                            shortcut: None,
                                            danger: false, enabled: true, subtitle: None, checked: None, },
                                        crate::components::overlays::ContextMenuItem::Action {
                                            id: crate::components::overlays::CommandId::OpenCreateTagAtCommit(
                                                sha_for_ctx.clone(),
                                            ),
                                            label: if is_tr {
                                                "Bu Commit'e Etiket (Tag) Ekle...".to_string()
                                            } else {
                                                "New Tag at Commit...".to_string()
                                            },
                                            shortcut: None,
                                            danger: false, enabled: true, subtitle: None, checked: None, },
                                        crate::components::overlays::ContextMenuItem::Separator,
                                        crate::components::overlays::ContextMenuItem::Action {
                                            id: crate::components::overlays::CommandId::OpenCherryPickDialog(cp_shas),
                                            label: if is_tr {
                                                format!("Cherry-Pick Uygula ({} commit)...", rv_shas.len())
                                            } else {
                                                format!("Cherry-Pick ({} commit)...", rv_shas.len())
                                            },
                                            shortcut: None,
                                            danger: false,
                                            enabled: true,
                                            subtitle: None,
                                            checked: None,
                                        },
                                        crate::components::overlays::ContextMenuItem::Action {
                                            id: crate::components::overlays::CommandId::OpenRevertDialog(rv_shas.clone()),
                                            label: if is_tr {
                                                "Revert (Geri Al)...".to_string()
                                            } else {
                                                "Revert Commit(s)...".to_string()
                                            },
                                            shortcut: None,
                                            danger: false, enabled: true, subtitle: None, checked: None, },
                                    ];
                                    if rv_shas.len() == 2 {
                                        ctx_items.push(crate::components::overlays::ContextMenuItem::Action {
                                            id: crate::components::overlays::CommandId::OpenCompareTab {
                                                left: rv_shas[1].clone(),
                                                right: rv_shas[0].clone(),
                                            },
                                            label: if is_tr {
                                                "Seçili 2 Commit'i Karşılaştır".to_string()
                                            } else {
                                                "Compare 2 Selected Commits".to_string()
                                            },
                                            shortcut: None,
                                            danger: false, enabled: true, subtitle: None, checked: None, });
                                    }
                                    ctx_items.extend([
                                        crate::components::overlays::ContextMenuItem::Separator,
                                        crate::components::overlays::ContextMenuItem::Action {
                                            id: crate::components::overlays::CommandId::OpenInteractiveRebaseDialog(
                                                sha_for_ctx.clone(),
                                            ),
                                            label: if is_tr {
                                                "Bu Commit'ten İnteraktif Rebase...".to_string()
                                            } else {
                                                "Interactive Rebase from Here...".to_string()
                                            },
                                            shortcut: None,
                                            danger: false, enabled: true, subtitle: None, checked: None, },
                                        crate::components::overlays::ContextMenuItem::Action {
                                            id: crate::components::overlays::CommandId::OpenCompareTab {
                                                left: sha_for_ctx.clone(),
                                                right: "HEAD".to_string(),
                                            },
                                            label: if is_tr {
                                                "HEAD ile Karşılaştır".to_string()
                                            } else {
                                                "Compare with HEAD".to_string()
                                            },
                                            shortcut: None,
                                            danger: false, enabled: true, subtitle: None, checked: None, },
                                        crate::components::overlays::ContextMenuItem::Separator,
                                        crate::components::overlays::ContextMenuItem::Action {
                                            id: crate::components::overlays::CommandId::OpenResetDialog(sha_for_ctx.clone()),
                                            label: if is_tr {
                                                "Bu Commit'e Reset (Soft/Mixed/Hard)...".to_string()
                                            } else {
                                                "Reset HEAD to Here (Soft/Mixed/Hard)...".to_string()
                                            },
                                            shortcut: None,
                                            danger: true, enabled: true, subtitle: None, checked: None, },
                                    ]);
                                    this.open_context_menu(x, y, ctx_items, cx);
                                }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .min_w_0()
                                    .flex_1()
                                    .h_full()
                                    .child(graph_canvas)
                                    .child(ref_badges)
                                    .child(summary_el),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .flex_shrink_0()
                                    .when_some(ci_badge, ParentElement::child)
                                    .child(
                                        div()
                                            .w(px(16.0))
                                            .h(px(16.0))
                                            .rounded(px(999.0))
                                            .bg(avatar_bg.gpui())
                                            .text_color(gpui::rgb(0xFF_FF_FF))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(9.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(initials),
                                    )
                                    .child(
                                        div()
                                            .w(px(52.0))
                                            .font_family(crate::theme::active_code_font())
                                            .text_size(px(11.0))
                                            .text_color(palette.muted.gpui())
                                            .child(commit.short_sha.clone()),
                                    )
                                    .child(
                                        div()
                                            .w(px(74.0))
                                            .text_right()
                                            .text_size(px(11.0))
                                            .text_color(palette.subtle.gpui())
                                            .truncate()
                                            .child(commit.relative_time.clone()),
                                    ),
                            ),
                    );
                }
                rows
            }),
        );

        let load_more_bar = has_more.then(|| {
            div()
                .id("history-load-more")
                .w_full()
                .h(px(26.0))
                .bg(palette.card.gpui())
                .border_t_1()
                .border_color(palette.border.gpui())
                .hover(|s| s.bg(palette.hover.gpui()))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(palette.primary.gpui())
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.reload_commit_history(true, cx);
                    }),
                )
                .child(if locale == Locale::Tr {
                    "Daha fazla commit yükle (+200)"
                } else {
                    "Load more commits (+200)"
                })
        });

        let body_el = if count == 0 {
            let empty_msg = if active_filter {
                if locale == Locale::Tr {
                    "Arama kriterine uyan commit bulunamadı."
                } else {
                    "No commits match your search filter."
                }
            } else if locale == Locale::Tr {
                "Bu depoda henüz commit yok — Değişiklikler sekmesinden ilk commit'inizi oluşturabilirsiniz."
            } else {
                "No commits in this repository yet — open the Changes tab to create your initial commit."
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.0))
                .text_xs()
                .text_color(palette.subtle.gpui())
                .child(empty_msg)
                .into_any_element()
        } else {
            let scrollbar_dragging =
                matches!(self.active_drag, Some((DragTarget::HistoryScrollbar, _)));
            let scrollbar_hovered = self.history.log_scrollbar_hovered;
            let scroll_handle_for_paint = self.history.log_list_state.scroll_handle.clone();
            let thumb_color = if scrollbar_dragging {
                palette.primary.gpui()
            } else if scrollbar_hovered {
                palette.subtle.gpui()
            } else {
                palette.border_strong.gpui()
            };
            let scrollbar_canvas = canvas(
                |_, _, _| (),
                move |bounds: Bounds<gpui::Pixels>, (), window, _cx| {
                    let state = scroll_handle_for_paint.0.borrow();
                    let viewport_h = f32::from(state.base_handle.bounds().size.height);
                    let max_scroll = f32::from(state.base_handle.max_offset().height);
                    let scroll_top = (-f32::from(state.base_handle.offset().y)).max(0.0);
                    drop(state);

                    let track_h =
                        (f32::from(bounds.size.height) - SCROLLBAR_TRACK_PAD_Y * 2.0).max(0.0);
                    let Some(thumb) = compute_vertical_scrollbar_thumb(
                        viewport_h,
                        max_scroll,
                        scroll_top,
                        track_h,
                        SCROLLBAR_MIN_THUMB_PX,
                    ) else {
                        return;
                    };

                    let thumb_w = (f32::from(bounds.size.width) - 4.0).max(4.0);
                    let thumb_x =
                        f32::from(bounds.origin.x) + (f32::from(bounds.size.width) - thumb_w) * 0.5;
                    let thumb_y = f32::from(bounds.origin.y) + SCROLLBAR_TRACK_PAD_Y + thumb.top;
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                point(px(thumb_x), px(thumb_y)),
                                size(px(thumb_w), px(thumb.height)),
                            ),
                            thumb_color,
                        )
                        .corner_radii(px(thumb_w * 0.5)),
                    );
                },
            )
            .size_full();

            let scrollbar = div()
                .id("commit-log-scrollbar")
                .w(px(SCROLLBAR_WIDTH_PX))
                .h_full()
                .flex_shrink_0()
                .bg(if scrollbar_dragging || scrollbar_hovered {
                    palette.chrome.gpui()
                } else {
                    palette.panel.gpui()
                })
                .border_l_1()
                .border_color(palette.border.gpui())
                .cursor_pointer()
                .on_hover(cx.listener(|this, hovered, _, cx| {
                    if this.history.log_scrollbar_hovered != *hovered {
                        this.history.log_scrollbar_hovered = *hovered;
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        let Some((track_top, thumb)) =
                            this.history.log_list_state.vertical_scrollbar_metrics(
                                SCROLLBAR_TRACK_PAD_Y,
                                SCROLLBAR_MIN_THUMB_PX,
                            )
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
                            this.history.log_list_state.set_scroll_top(next_top);
                            centered
                        };
                        this.history.log_scrollbar_grab_offset = grab_offset;
                        this.active_drag = Some((DragTarget::HistoryScrollbar, ev.position));
                        cx.notify();
                    }),
                )
                .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                    let delta = ev.delta.pixel_delta(px(26.0));
                    let dy = f32::from(delta.y);
                    if dy.abs() > 0.1 {
                        this.history.log_list_state.scroll_by_delta_y(dy);
                        cx.notify();
                    }
                }))
                .child(scrollbar_canvas);

            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .overflow_hidden()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .child(list),
                )
                .child(scrollbar)
                .into_any_element()
        };

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(search_bar)
            .child(body_el)
            .when_some(load_more_bar, ParentElement::child)
    }
}

#[cfg(feature = "gui")]
fn paint_circle(
    window: &mut Window,
    cx: gpui::Pixels,
    cy: gpui::Pixels,
    r: gpui::Pixels,
    color: gpui::Rgba,
) {
    // 4-segment cubic Bezier circle approximation (`k = 0.55228475`)
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::fill();
    pb.move_to(point(cx, cy - r));
    pb.cubic_bezier_to(
        point(cx + r, cy),
        point(cx + k, cy - r),
        point(cx + r, cy - k),
    );
    pb.cubic_bezier_to(
        point(cx, cy + r),
        point(cx + r, cy + k),
        point(cx + k, cy + r),
    );
    pb.cubic_bezier_to(
        point(cx - r, cy),
        point(cx - k, cy + r),
        point(cx - r, cy + k),
    );
    pb.cubic_bezier_to(
        point(cx, cy - r),
        point(cx - r, cy - k),
        point(cx - k, cy - r),
    );
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}
