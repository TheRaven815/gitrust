//! Far-Left Activity Rail + Resizable Left Sidebar:
//! - Activity Rail: Git Workspace, Project Files, GitHub/PRs, Settings
//! - Top segmented tabs with adaptive counter pills (`Repos`, `Changes`, `Worktree`, `Stash`, `PRs`)
//! - Resizable & collapsible bottom **Branches & Tags** drawer (`HEAD`, `Favorites`, `Local`,
//!   `Remote`, `Tags`, `/` folder grouping, instant filter `TextField`)
//! - Fixed bottom strip: active `Upstream` (1-click connect when unbound) + last `Fetched` time.

#[cfg(feature = "gui")]
use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    CONVENTIONAL_PREFIXES, Locale, StagingMode, StatusTreeNode, SummaryLengthStatus, TriCheckState,
    active_locale, apply_conventional_prefix, build_filtered_compacted_status_tree,
    build_status_tree, compact_status_tree, evaluate_summary_guide,
};

#[cfg(feature = "gui")]
use crate::components::overlays::{CommandId, ContextMenuItem};
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::fuzzy::fuzzy_match;
#[cfg(feature = "gui")]
use crate::icons::icon_for_path;
#[cfg(feature = "gui")]
use crate::strings::UiStrings;
#[cfg(feature = "gui")]
use crate::theme::{ColorToken, active_palette};
#[cfg(feature = "gui")]
use crate::workspace::model::{
    ActivityRailTab, BranchEntry, CenterTab, ChangesListLayout, EffectiveLayout, FileChangeStatus,
    RefKind, SidebarTab, group_branches_by_folder,
};
#[cfg(feature = "gui")]
use crate::workspace::{CockpitWorkspace, DragTarget};

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_activity_rail(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());

        let items = [
            (ActivityRailTab::Git, UiIcon::GitBranch, strings.rail_git),
            (ActivityRailTab::Files, UiIcon::Folder, strings.rail_files),
            (
                ActivityRailTab::GitHub,
                UiIcon::PullRequest,
                strings.rail_github,
            ),
            (
                ActivityRailTab::Settings,
                UiIcon::Settings,
                strings.rail_settings,
            ),
        ];

        let mut col = div()
            .w(px(36.0))
            .h_full()
            .py(px(6.0))
            .bg(palette.rail_bg.gpui())
            .border_r_1()
            .border_color(palette.border.gpui())
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0();

        for (idx, (tab, icon, tooltip)) in items.into_iter().enumerate() {
            let active = self.rail_tab == tab;
            let status_bar_hover = self.status_bar.clone();
            let icon_color = if active {
                palette.primary.gpui()
            } else {
                palette.muted.gpui()
            };
            col = col.child(
                div()
                    .id(("activity-rail-btn", idx))
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        palette.active.gpui()
                    } else {
                        gpui::rgba(0x0000_0000)
                    })
                    .border_1()
                    .border_color(if active {
                        palette.active_border.gpui()
                    } else {
                        gpui::rgba(0x0000_0000)
                    })
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| tooltip.to_string());
                        status_bar_hover.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.rail_tab = tab;
                            match tab {
                                ActivityRailTab::Files => {
                                    this.center_tab = CenterTab::FileViewer;
                                    this.reload_project_files(cx);
                                }
                                ActivityRailTab::GitHub => {
                                    this.sidebar_tab = SidebarTab::Prs;
                                    this.center_tab = CenterTab::PrDiff;
                                    if this.pull_requests.is_empty() && !this.github_loading {
                                        this.refresh_github_context(cx);
                                    }
                                }
                                ActivityRailTab::Git => {
                                    if this.sidebar_tab == SidebarTab::Prs {
                                        this.sidebar_tab = if this.working_files.is_empty() {
                                            SidebarTab::Repos
                                        } else {
                                            SidebarTab::Changes
                                        };
                                    }
                                    if matches!(
                                        this.center_tab,
                                        CenterTab::FileViewer | CenterTab::PrDiff
                                    ) {
                                        this.center_tab = CenterTab::Log;
                                    }
                                }
                                ActivityRailTab::Settings => {}
                            }
                            cx.notify();
                        }),
                    )
                    .child(render_ui_icon(icon, 15.0, icon_color)),
            );
        }

        col
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn render_left_sidebar(
        &mut self,
        effective: EffectiveLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());
        let repo_count = self.repos.len();
        let dirty_count = self.working_files.len();
        let wt_count = self.detailed_worktrees.len().max(self.real_worktrees.len());
        let stash_count =
            self.detailed_stashes.len().max(self.real_stashes.len()) + self.shelves.len();

        let tabs = [
            (
                SidebarTab::Repos,
                strings.tab_repos,
                UiIcon::Repo,
                repo_count,
            ),
            (
                SidebarTab::Changes,
                strings.tab_changes,
                UiIcon::Changes,
                dirty_count,
            ),
            (
                SidebarTab::Worktrees,
                strings.tab_worktrees,
                UiIcon::Worktree,
                wt_count,
            ),
            (
                SidebarTab::Stashes,
                strings.tab_stashes,
                UiIcon::Stash,
                stash_count,
            ),
            (
                SidebarTab::Prs,
                strings.tab_prs,
                UiIcon::PullRequest,
                self.pull_requests.len(),
            ),
        ];

        let active_tab_title = match self.sidebar_tab {
            SidebarTab::Repos => strings.tab_repos,
            SidebarTab::Changes => strings.tab_changes,
            SidebarTab::Worktrees => strings.tab_worktrees,
            SidebarTab::Stashes => strings.tab_stashes,
            SidebarTab::Prs => strings.tab_prs,
        };

        // Single-row, never-wrapping icon + counter segmented strip
        let mut tab_row = div()
            .w_full()
            .px(px(5.0))
            .pt(px(4.0))
            .pb(px(3.0))
            .flex()
            .items_center()
            .gap(px(3.0))
            .flex_shrink_0();

        for (idx, (tab, full_label, icon, count)) in tabs.into_iter().enumerate() {
            let active = self.sidebar_tab == tab;
            let status_bar_hover = self.status_bar.clone();
            let icon_color = if active {
                palette.primary.gpui()
            } else {
                palette.muted.gpui()
            };
            tab_row = tab_row.child(
                div()
                    .id(("sidebar-seg-tab", idx))
                    .flex_1()
                    .min_w_0()
                    .h(px(22.0))
                    .px(px(3.0))
                    .rounded(px(4.0))
                    .bg(if active {
                        palette.active.gpui()
                    } else {
                        palette.card.gpui()
                    })
                    .border_1()
                    .border_color(if active {
                        palette.active_border.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(3.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .on_hover(move |hovered, _, cx| {
                        let hint =
                            hovered.then(|| format!("{full_label} ({count}) · Ctrl+{}", idx + 1));
                        status_bar_hover.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.select_sidebar_tab(tab, cx);
                        }),
                    )
                    .child(render_ui_icon(icon, 12.0, icon_color))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_family(crate::theme::active_code_font())
                            .font_weight(if active {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(if active {
                                palette.primary.gpui()
                            } else {
                                palette.subtle.gpui()
                            })
                            .child(format!("{count}")),
                    ),
            );
        }

        let status_bar_refresh = self.status_bar.clone();
        let refresh_locale = active_locale();
        let tab_strip = div()
            .w_full()
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(tab_row)
            .child(
                div()
                    .w_full()
                    .px(px(7.0))
                    .pb(px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.muted.gpui())
                            .child(active_tab_title),
                    )
                    .child(
                        div()
                            .id("sidebar-refresh-repo-btn")
                            .px(px(5.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .text_size(px(10.5))
                            .text_color(palette.subtle.gpui())
                            .cursor_pointer()
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if refresh_locale == Locale::Tr {
                                        "Depo durumunu, dalları ve geçmişi yenile".to_string()
                                    } else {
                                        "Refresh repository status, branches & history".to_string()
                                    }
                                });
                                status_bar_refresh
                                    .update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.refresh_active_repo(cx);
                                    if this.sidebar_tab == SidebarTab::Prs {
                                        this.refresh_github_context(cx);
                                    }
                                }),
                            )
                            .child(render_ui_icon(UiIcon::Refresh, 11.0, palette.subtle.gpui())),
                    ),
            );

        // Upper sidebar content according to active segmented tab
        let upper_content = self.render_sidebar_tab_body(window, cx);

        // Collapsible + drag-resizable bottom Branches & Tags drawer (when not detached into Log)
        let branches_drawer = if effective.show_detached_branches {
            None
        } else {
            Some(self.render_branches_drawer(false, window, cx))
        };

        // Fixed bottom strip: Upstream + Fetched time
        let repo = self.active_repo().cloned();
        let upstream = repo.as_ref().and_then(|r| r.upstream.clone());
        let fetched = repo
            .as_ref()
            .and_then(|r| r.last_fetched.clone())
            .unwrap_or_else(|| strings.fetched_never.to_string());

        let bottom_strip = div()
            .w_full()
            .h(px(22.0))
            .px(px(7.0))
            .bg(palette.chrome.gpui())
            .border_t_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(5.0))
            .flex_shrink_0()
            .text_size(px(11.0))
            .child(if let Some(up) = upstream {
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .min_w_0()
                    .child(render_ui_icon(
                        UiIcon::SyncArrows,
                        12.0,
                        palette.remote.gpui(),
                    ))
                    .child(
                        div()
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.muted.gpui())
                            .truncate()
                            .child(up),
                    )
                    .into_any_element()
            } else if repo.is_some() {
                div()
                    .text_color(palette.subtle.gpui())
                    .truncate()
                    .child(strings.upstream_none)
                    .into_any_element()
            } else {
                div()
                    .text_color(palette.subtle.gpui())
                    .child("—")
                    .into_any_element()
            })
            .child(
                div()
                    .text_color(palette.subtle.gpui())
                    .flex_shrink_0()
                    .child(format!("{}: {fetched}", strings.fetched_label)),
            );

        // Right-edge resize splitter handle (crisp 1px hairline inside a 3px drag zone)
        let resize_handle = div()
            .id("sidebar-resize-handle")
            .w(px(3.0))
            .h_full()
            .bg(palette.sidebar_bg.gpui())
            .border_r_1()
            .border_color(palette.border.gpui())
            .hover(|s| s.bg(palette.active_border.gpui()))
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.active_drag = Some((DragTarget::SidebarWidth, ev.position));
                    cx.notify();
                }),
            );

        div()
            .h_full()
            .flex()
            .flex_shrink_0()
            .child(
                div()
                    .w(px(effective.sidebar_width))
                    .h_full()
                    .bg(palette.sidebar_bg.gpui())
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(tab_strip)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(upper_content),
                    )
                    .when_some(branches_drawer, ParentElement::child)
                    .child(bottom_strip),
            )
            .child(resize_handle)
    }

    #[allow(clippy::too_many_lines)]
    fn render_sidebar_tab_body(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());
        let is_dark = palette.resolved.is_dark();

        let mut list = div()
            .id("sidebar-tab-body-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(5.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .overflow_y_scroll();

        match self.sidebar_tab {
            SidebarTab::Repos => {
                let locale = active_locale();
                // Quick Repo Lifecycle actions strip (+ Add, Clone, Init)
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .pb(px(3.0))
                        .border_b_1()
                        .border_color(palette.border.gpui())
                        .child(
                            div()
                                .id("repos-add-local-btn")
                                .flex_1()
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.0))
                                .text_color(palette.text.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::OpenAddRepoDialog,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(if locale == Locale::Tr {
                                    "+ Ekle"
                                } else {
                                    "+ Add"
                                }),
                        )
                        .child(
                            div()
                                .id("repos-clone-btn")
                                .flex_1()
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.0))
                                .text_color(palette.text.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::OpenCloneRepoDialog,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(if locale == Locale::Tr {
                                    "Klonla"
                                } else {
                                    "Clone"
                                }),
                        )
                        .child(
                            div()
                                .id("repos-init-btn")
                                .flex_1()
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.0))
                                .text_color(palette.text.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::OpenInitRepoDialog,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child("Init"),
                        ),
                );

                // Multi-Repo Groups & Batch Fetch toolbar
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .pb(px(3.0))
                        .child(Self::action_chip(
                            "repos-new-group-btn",
                            if locale == Locale::Tr {
                                "+ Grup"
                            } else {
                                "+ Group"
                            },
                            false,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::OpenCreateGroupDialog, window, cx);
                            }),
                        ))
                        .child(Self::action_chip(
                            "repos-scan-nested-btn",
                            if locale == Locale::Tr {
                                "Alt Tara"
                            } else {
                                "Nested"
                            },
                            false,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::ScanNestedReposActive, window, cx);
                            }),
                        ))
                        .child(Self::action_chip(
                            "repos-batch-fetch-all",
                            if locale == Locale::Tr {
                                "Toplu Fetch"
                            } else {
                                "Fetch All"
                            },
                            false,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::BatchFetchAllRepos, window, cx);
                            }),
                        )),
                );

                // Custom Repository Groups (collapsible with total ↓/↑/dirty badges & reorder)
                for (g_idx, group) in self.repo_groups.iter().enumerate() {
                    let gid = group.id;
                    let gname = group.name.clone();
                    let gname_ctx = gname.clone();
                    let collapsed = group.collapsed;
                    let member_ids = self
                        .group_memberships
                        .get(&gid)
                        .cloned()
                        .unwrap_or_default();
                    let mut sum_ahead = 0_u32;
                    let mut sum_behind = 0_u32;
                    let mut sum_dirty = 0_usize;
                    let mut member_indices = Vec::new();
                    for wt_id in &member_ids {
                        if let Some(pos) = self
                            .repos
                            .iter()
                            .position(|r| r.worktree_id == Some(*wt_id))
                        {
                            sum_ahead = sum_ahead.saturating_add(self.repos[pos].ahead);
                            sum_behind = sum_behind.saturating_add(self.repos[pos].behind);
                            sum_dirty = sum_dirty.saturating_add(self.repos[pos].dirty_count);
                            member_indices.push((pos, *wt_id));
                        }
                    }

                    list = list.child(
                        div()
                            .id(("repo-group-hdr", g_idx))
                            .px(px(5.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .bg(palette.chrome.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.0))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::ToggleGroupCollapsed(gid),
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    let x: f32 = ev.position.x.into();
                                    let y: f32 = ev.position.y.into();
                                    let is_tr = active_locale() == Locale::Tr;
                                    this.open_context_menu(
                                        x,
                                        y,
                                        vec![
                                            ContextMenuItem::Action {
                                                id: CommandId::BatchFetchGroup(gid),
                                                label: if is_tr {
                                                    "Grubu Toplu Fetch Et".to_string()
                                                } else {
                                                    "Batch Fetch Group".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                            },
                                            ContextMenuItem::Action {
                                                id: CommandId::OpenRenameGroupDialog {
                                                    group_id: gid,
                                                    current_name: gname_ctx.clone(),
                                                },
                                                label: if is_tr {
                                                    "Grubu Yeniden Adlandır...".to_string()
                                                } else {
                                                    "Rename Group...".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                            },
                                            ContextMenuItem::Action {
                                                id: CommandId::MoveGroupOrder {
                                                    group_id: gid,
                                                    delta: -1,
                                                },
                                                label: if is_tr {
                                                    "Grubu Yukarı Taşı".to_string()
                                                } else {
                                                    "Move Group Up".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                            },
                                            ContextMenuItem::Action {
                                                id: CommandId::MoveGroupOrder {
                                                    group_id: gid,
                                                    delta: 1,
                                                },
                                                label: if is_tr {
                                                    "Grubu Aşağı Taşı".to_string()
                                                } else {
                                                    "Move Group Down".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                            },
                                            ContextMenuItem::Separator,
                                            ContextMenuItem::Action {
                                                id: CommandId::DeleteGroup(gid),
                                                label: if is_tr {
                                                    "Grubu Sil".to_string()
                                                } else {
                                                    "Delete Group".to_string()
                                                },
                                                shortcut: None,
                                                danger: true,
                                            },
                                        ],
                                        cx,
                                    );
                                }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .min_w_0()
                                    .child(render_ui_icon(
                                        if collapsed {
                                            UiIcon::ChevronRight
                                        } else {
                                            UiIcon::ChevronDown
                                        },
                                        10.0,
                                        palette.muted.gpui(),
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.text.gpui())
                                            .truncate()
                                            .child(format!("{gname} ({})", member_indices.len())),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .flex_shrink_0()
                                    .font_family(crate::theme::active_code_font())
                                    .text_size(px(10.0))
                                    .when(sum_ahead > 0 || sum_behind > 0, |el| {
                                        el.child(
                                            div()
                                                .text_color(palette.muted.gpui())
                                                .child(format!("↑{sum_ahead} ↓{sum_behind}")),
                                        )
                                    })
                                    .when(sum_dirty > 0, |el| {
                                        el.child(
                                            div()
                                                .text_color(palette.warning.gpui())
                                                .child(format!("●{sum_dirty}")),
                                        )
                                    }),
                            ),
                    );

                    if !collapsed {
                        for (m_ord, (r_idx, wt_id)) in member_indices.into_iter().enumerate() {
                            let r = &self.repos[r_idx];
                            let is_act = r_idx == self.active_repo_idx;
                            list = list.child(
                                div()
                                    .id(("grp-repo", g_idx * 1000 + m_ord))
                                    .pl(px(12.0))
                                    .pr(px(5.0))
                                    .py(px(3.0))
                                    .rounded(px(4.0))
                                    .bg(if is_act {
                                        palette.select_soft.gpui()
                                    } else {
                                        gpui::rgba(0x0000_0000)
                                    })
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.0))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.switch_repo(r_idx, cx);
                                        }),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                            let x: f32 = ev.position.x.into();
                                            let y: f32 = ev.position.y.into();
                                            let is_tr = active_locale() == Locale::Tr;
                                            this.open_context_menu(
                                                x,
                                                y,
                                                vec![
                                                    ContextMenuItem::Action {
                                                        id: CommandId::MoveRepoInGroup {
                                                            group_id: gid,
                                                            worktree_id: wt_id,
                                                            delta: -1,
                                                        },
                                                        label: if is_tr {
                                                            "Grupta Yukarı Taşı".to_string()
                                                        } else {
                                                            "Move Up in Group".to_string()
                                                        },
                                                        shortcut: None,
                                                        danger: false,
                                                    },
                                                    ContextMenuItem::Action {
                                                        id: CommandId::MoveRepoInGroup {
                                                            group_id: gid,
                                                            worktree_id: wt_id,
                                                            delta: 1,
                                                        },
                                                        label: if is_tr {
                                                            "Grupta Aşağı Taşı".to_string()
                                                        } else {
                                                            "Move Down in Group".to_string()
                                                        },
                                                        shortcut: None,
                                                        danger: false,
                                                    },
                                                    ContextMenuItem::Separator,
                                                    ContextMenuItem::Action {
                                                        id: CommandId::RemoveRepoFromGroup {
                                                            group_id: gid,
                                                            worktree_id: wt_id,
                                                        },
                                                        label: if is_tr {
                                                            "Gruptan Çıkar".to_string()
                                                        } else {
                                                            "Remove from Group".to_string()
                                                        },
                                                        shortcut: None,
                                                        danger: true,
                                                    },
                                                ],
                                                cx,
                                            );
                                        }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.text.gpui())
                                            .truncate()
                                            .child(format!("{} · {}", r.name, r.active_branch)),
                                    )
                                    .when(r.dirty_count > 0, |el| {
                                        el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(palette.warning.gpui())
                                                .child(format!("●{}", r.dirty_count)),
                                        )
                                    }),
                            );
                        }
                    }
                }

                if self.repos.is_empty() {
                    list = list.child(
                        div()
                            .p(px(10.0))
                            .rounded(px(6.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(if locale == Locale::Tr {
                                "Henüz kayıtlı depo yok. Yukarıdan ekleyin, klonlayın veya bir klasörü sürükleyip bırakın."
                            } else {
                                "No repositories added yet. Use Add, Clone, Init, or drag-and-drop a folder."
                            }),
                    );
                }

                let grouped_ids: std::collections::HashSet<gitrust_core::WorktreeId> =
                    self.group_memberships.values().flatten().copied().collect();
                let nested_child_ids: std::collections::HashSet<gitrust_core::WorktreeId> = self
                    .nested_repos
                    .iter()
                    .filter(|(parent_id, _)| {
                        !grouped_ids.contains(parent_id)
                            && self
                                .repos
                                .iter()
                                .any(|r| r.worktree_id == Some(**parent_id))
                    })
                    .flat_map(|(_, children)| children.iter().map(|c| c.child_worktree_id))
                    .collect();

                for (idx, repo) in self.repos.iter().enumerate() {
                    if let Some(wt_id) = repo.worktree_id
                        && (grouped_ids.contains(&wt_id) || nested_child_ids.contains(&wt_id))
                    {
                        continue;
                    }
                    let active = idx == self.active_repo_idx;
                    let status_bar_hover = self.status_bar.clone();
                    let repo_path = repo.path.clone();
                    let is_missing = repo.is_missing;
                    list = list.child(
                        div()
                            .id(("sidebar-repo-item", idx))
                            .px(px(6.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .bg(if active {
                                palette.select_soft.gpui()
                            } else {
                                gpui::rgba(0x0000_0000)
                            })
                            .border_1()
                            .border_color(if is_missing {
                                palette.danger.gpui()
                            } else if active {
                                palette.active_border.gpui()
                            } else {
                                gpui::rgba(0x0000_0000)
                            })
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| repo_path.clone());
                                status_bar_hover.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.switch_repo(idx, cx);
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    this.active_repo_idx = idx;
                                    let x: f32 = ev.position.x.into();
                                    let y: f32 = ev.position.y.into();
                                    let loc = active_locale();
                                    let mut menu_items = vec![
                                        ContextMenuItem::Action {
                                            id: CommandId::RevealRepoInExplorer,
                                            label: if loc == Locale::Tr {
                                                "Dosya Gezgininde Göster".to_string()
                                            } else {
                                                "Reveal in Explorer".to_string()
                                            },
                                            shortcut: None,
                                            danger: false,
                                        },
                                        ContextMenuItem::Action {
                                            id: CommandId::OpenRepoInTerminal,
                                            label: if loc == Locale::Tr {
                                                "Terminalde Aç".to_string()
                                            } else {
                                                "Open in Terminal".to_string()
                                            },
                                            shortcut: None,
                                            danger: false,
                                        },
                                        ContextMenuItem::Action {
                                            id: CommandId::OpenRepoInEditor,
                                            label: if loc == Locale::Tr {
                                                "Harici Editörde Aç".to_string()
                                            } else {
                                                "Open in External Editor".to_string()
                                            },
                                            shortcut: None,
                                            danger: false,
                                        },
                                        ContextMenuItem::Action {
                                            id: CommandId::CopyRepoPath,
                                            label: if loc == Locale::Tr {
                                                "Depo Yolunu Kopyala".to_string()
                                            } else {
                                                "Copy Repository Path".to_string()
                                            },
                                            shortcut: None,
                                            danger: false,
                                        },
                                        ContextMenuItem::Separator,
                                        ContextMenuItem::Action {
                                            id: CommandId::ScanNestedReposActive,
                                            label: if loc == Locale::Tr {
                                                "İç İçe Alt Depoları Tara...".to_string()
                                            } else {
                                                "Scan Nested Sub-Repos...".to_string()
                                            },
                                            shortcut: None,
                                            danger: false,
                                        },
                                    ];
                                    if let Some(wt_id) =
                                        this.repos.get(idx).and_then(|r| r.worktree_id)
                                    {
                                        if this
                                            .nested_repos
                                            .get(&wt_id)
                                            .is_some_and(|v| !v.is_empty())
                                        {
                                            menu_items.push(ContextMenuItem::Action {
                                                id: CommandId::BatchFetchParentAndNested(wt_id),
                                                label: if loc == Locale::Tr {
                                                    "Üst + Tüm Alt Depoları Fetch Et".to_string()
                                                } else {
                                                    "Batch Fetch Parent + Nested".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                            });
                                        }
                                        for g in &this.repo_groups {
                                            menu_items.push(ContextMenuItem::Action {
                                                id: CommandId::AddRepoToGroup {
                                                    group_id: g.id,
                                                    worktree_id: wt_id,
                                                },
                                                label: format!(
                                                    "{} → {}",
                                                    if loc == Locale::Tr {
                                                        "Gruba Ekle"
                                                    } else {
                                                        "Add to Group"
                                                    },
                                                    g.name
                                                ),
                                                shortcut: None,
                                                danger: false,
                                            });
                                        }
                                    }
                                    menu_items.push(ContextMenuItem::Separator);
                                    menu_items.push(ContextMenuItem::Action {
                                        id: CommandId::RepairMissingRepo(idx),
                                        label: if loc == Locale::Tr {
                                            "Yolu Onar / Yeniden Bağla...".to_string()
                                        } else {
                                            "Repair / Re-link Path...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false,
                                    });
                                    menu_items.push(ContextMenuItem::Action {
                                        id: CommandId::RemoveRepo(idx),
                                        label: if loc == Locale::Tr {
                                            "Listeden Kaldır".to_string()
                                        } else {
                                            "Remove from List".to_string()
                                        },
                                        shortcut: None,
                                        danger: true,
                                    });
                                    this.open_context_menu(x, y, menu_items, cx);
                                }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .min_w_0()
                                            .when(is_missing, |el| {
                                                el.child(render_ui_icon(
                                                    UiIcon::Warning,
                                                    12.0,
                                                    palette.danger.gpui(),
                                                ))
                                            })
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .truncate()
                                                    .text_color(if is_missing {
                                                        palette.danger.gpui()
                                                    } else {
                                                        palette.text.gpui()
                                                    })
                                                    .child(repo.name.clone()),
                                            ),
                                    )
                                    .when(repo.ahead > 0 || repo.behind > 0, |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(10.5))
                                                .font_family(crate::theme::active_code_font())
                                                .text_color(palette.muted.gpui())
                                                .child(format!("↑{} ↓{}", repo.ahead, repo.behind)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.0))
                                    .text_xs()
                                    .text_color(palette.subtle.gpui())
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .min_w_0()
                                            .child(render_ui_icon(
                                                UiIcon::GitBranch,
                                                11.0,
                                                palette.subtle.gpui(),
                                            ))
                                            .child(
                                                div()
                                                    .font_family(crate::theme::active_code_font())
                                                    .truncate()
                                                    .child(repo.active_branch.clone()),
                                            ),
                                    )
                                    .when(repo.dirty_count > 0, |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(palette.warning.gpui())
                                                .child(format!("● {}", repo.dirty_count)),
                                        )
                                    }),
                            )
                            .when(is_missing, |el| {
                                el.child(
                                    div()
                                        .pt(px(4.0))
                                        .flex()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id(("repo-repair-btn", idx))
                                                .px(px(6.0))
                                                .py(px(1.0))
                                                .rounded(px(4.0))
                                                .bg(palette.select_soft.gpui())
                                                .text_xs()
                                                .text_color(palette.primary.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.execute_command(
                                                            CommandId::RepairMissingRepo(idx),
                                                            window,
                                                            cx,
                                                        );
                                                        cx.stop_propagation();
                                                    }),
                                                )
                                                .child(if locale == Locale::Tr {
                                                    "Yolu Onar"
                                                } else {
                                                    "Repair Path"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id(("repo-remove-btn", idx))
                                                .px(px(6.0))
                                                .py(px(1.0))
                                                .rounded(px(4.0))
                                                .bg(palette.card.gpui())
                                                .text_xs()
                                                .text_color(palette.danger.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.execute_command(
                                                            CommandId::RemoveRepo(idx),
                                                            window,
                                                            cx,
                                                        );
                                                        cx.stop_propagation();
                                                    }),
                                                )
                                                .child(if locale == Locale::Tr {
                                                    "Kaldır"
                                                } else {
                                                    "Remove"
                                                }),
                                        ),
                                )
                            }),
                    );

                    // Nested sub-repository child tree rendered directly beneath parent repo
                    if let Some(parent_wt_id) = repo.worktree_id
                        && let Some(children) = self.nested_repos.get(&parent_wt_id)
                    {
                        for (c_ord, child) in children.iter().enumerate() {
                            if let Some(child_idx) = self
                                .repos
                                .iter()
                                .position(|r| r.worktree_id == Some(child.child_worktree_id))
                            {
                                let cr = &self.repos[child_idx];
                                let child_active = child_idx == self.active_repo_idx;
                                list = list.child(
                                    div()
                                        .id(("nested-child-repo", idx * 1000 + c_ord))
                                        .ml(px(12.0))
                                        .px(px(6.0))
                                        .py(px(2.5))
                                        .rounded(px(4.0))
                                        .bg(if child_active {
                                            palette.select_soft.gpui()
                                        } else {
                                            gpui::rgba(0x0000_0000)
                                        })
                                        .border_l_2()
                                        .border_color(palette.border_strong.gpui())
                                        .hover(|s| s.bg(palette.hover.gpui()))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(4.0))
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.switch_repo(child_idx, cx);
                                            }),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_family(crate::theme::active_code_font())
                                                .text_color(palette.muted.gpui())
                                                .truncate()
                                                .child(format!(
                                                    "↳ {} ({})",
                                                    cr.name, cr.active_branch
                                                )),
                                        )
                                        .when(cr.dirty_count > 0, |el| {
                                            el.child(
                                                div()
                                                    .text_size(px(10.0))
                                                    .text_color(palette.warning.gpui())
                                                    .child(format!("●{}", cr.dirty_count)),
                                            )
                                        }),
                                );
                            }
                        }
                    }
                }
            }
            SidebarTab::Changes => {
                list = list.child(self.render_changes_panel(is_dark, &strings, cx));
            }
            SidebarTab::Worktrees => {
                let locale = active_locale();
                let is_tr = locale == Locale::Tr;
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .pb(px(4.0))
                        .border_b_1()
                        .border_color(palette.border.gpui())
                        .child(Self::action_chip(
                            "wt-create-btn",
                            "+ Worktree",
                            true,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(
                                    CommandId::OpenCreateWorktreeDialog,
                                    window,
                                    cx,
                                );
                            }),
                        ))
                        .child(Self::action_chip(
                            "wt-prune-btn",
                            "Prune",
                            false,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::PruneWorktrees, window, cx);
                            }),
                        )),
                );

                if self.detailed_worktrees.is_empty() {
                    list = list.child(
                        div()
                            .p(px(10.0))
                            .rounded(px(6.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(if is_tr {
                                "Aktif depoda kayıtlı worktree bulunamadı."
                            } else {
                                "No worktrees found for the active repository."
                            }),
                    );
                } else {
                    let active_ctx_path = self.active_real_repo_path();
                    for (i, wt) in self.detailed_worktrees.iter().enumerate() {
                        let wt_path_str = wt.path.to_string_lossy().into_owned();
                        let is_current_ctx =
                            active_ctx_path.as_ref().is_some_and(|p| p == &wt.path);
                        let switch_name = wt.name.clone();
                        let switch_path = wt_path_str.clone();
                        let sync_path = wt_path_str.clone();
                        let lock_path = wt_path_str.clone();
                        let is_locked = wt.is_locked;
                        let rem_path = wt_path_str.clone();
                        let rem_branch = wt.branch.clone();

                        list = list.child(
                            div()
                                .id(("sidebar-wt-item", i))
                                .px(px(6.0))
                                .py(px(5.0))
                                .rounded(px(5.0))
                                .bg(if is_current_ctx {
                                    palette.select_soft.gpui()
                                } else {
                                    palette.card.gpui()
                                })
                                .border_1()
                                .border_color(if is_current_ctx {
                                    palette.active_border.gpui()
                                } else {
                                    palette.border.gpui()
                                })
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::SwitchToWorktreeContext {
                                                name: switch_name.clone(),
                                                path: switch_path.clone(),
                                            },
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .min_w_0()
                                                .child(render_ui_icon(
                                                    UiIcon::GitBranch,
                                                    11.0,
                                                    palette.primary.gpui(),
                                                ))
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_family(
                                                            crate::theme::active_code_font(),
                                                        )
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .text_color(palette.text.gpui())
                                                        .truncate()
                                                        .child(wt.branch.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(3.0))
                                                .flex_shrink_0()
                                                .when(wt.is_main, |el| {
                                                    el.child(
                                                        div()
                                                            .px(px(4.0))
                                                            .rounded(px(3.0))
                                                            .bg(palette.select_soft.gpui())
                                                            .text_size(px(10.0))
                                                            .text_color(palette.primary.gpui())
                                                            .child(if is_tr {
                                                                "Ana"
                                                            } else {
                                                                "Main"
                                                            }),
                                                    )
                                                })
                                                .when(wt.is_locked, |el| {
                                                    el.child(
                                                        div()
                                                            .px(px(4.0))
                                                            .rounded(px(3.0))
                                                            .bg(palette.chrome.gpui())
                                                            .text_size(px(10.0))
                                                            .text_color(palette.warning.gpui())
                                                            .child("Lock"),
                                                    )
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(4.0))
                                        .text_size(px(10.5))
                                        .font_family(crate::theme::active_code_font())
                                        .child(
                                            div()
                                                .text_color(palette.subtle.gpui())
                                                .truncate()
                                                .child(wt.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .flex_shrink_0()
                                                .when(
                                                    !wt.is_main
                                                        && (wt.behind_main > 0
                                                            || wt.ahead_of_main > 0),
                                                    |el| {
                                                        el.child(
                                                            div()
                                                                .text_color(palette.muted.gpui())
                                                                .child(format!(
                                                                    "↓{} ↑{}",
                                                                    wt.behind_main,
                                                                    wt.ahead_of_main
                                                                )),
                                                        )
                                                    },
                                                )
                                                .when(wt.dirty_count > 0, |el| {
                                                    el.child(
                                                        div()
                                                            .text_color(palette.warning.gpui())
                                                            .child(format!("●{}", wt.dirty_count)),
                                                    )
                                                })
                                                .when(wt.conflict_count > 0, |el| {
                                                    el.child(
                                                        div()
                                                            .text_color(palette.danger.gpui())
                                                            .child(format!(
                                                                "!{}",
                                                                wt.conflict_count
                                                            )),
                                                    )
                                                }),
                                        ),
                                )
                                .when(!wt.is_main, |el| {
                                    el.child(
                                        div()
                                            .pt(px(2.0))
                                            .flex()
                                            .flex_wrap()
                                            .gap(px(3.0))
                                            .child(Self::action_chip(
                                                ("wt-sync", i),
                                                if is_tr {
                                                    "Ana ile Eşitle"
                                                } else {
                                                    "Sync Main"
                                                },
                                                false,
                                                false,
                                                cx.listener(move |this, _, window, cx| {
                                                    this.execute_command(
                                                        CommandId::OpenWorktreeSyncDialog(
                                                            sync_path.clone(),
                                                        ),
                                                        window,
                                                        cx,
                                                    );
                                                    cx.stop_propagation();
                                                }),
                                            ))
                                            .child(Self::action_chip(
                                                ("wt-lock", i),
                                                if is_locked { "Unlock" } else { "Lock" },
                                                false,
                                                false,
                                                cx.listener(move |this, _, window, cx| {
                                                    this.execute_command(
                                                        CommandId::ToggleLockWorktree {
                                                            path: lock_path.clone(),
                                                            currently_locked: is_locked,
                                                        },
                                                        window,
                                                        cx,
                                                    );
                                                    cx.stop_propagation();
                                                }),
                                            ))
                                            .child(Self::action_chip(
                                                ("wt-rem", i),
                                                if is_tr { "Kaldır" } else { "Remove" },
                                                false,
                                                true,
                                                cx.listener(move |this, _, window, cx| {
                                                    this.execute_command(
                                                        CommandId::RemoveWorktreeConfirm {
                                                            path: rem_path.clone(),
                                                            branch: rem_branch.clone(),
                                                        },
                                                        window,
                                                        cx,
                                                    );
                                                    cx.stop_propagation();
                                                }),
                                            )),
                                    )
                                }),
                        );
                    }
                }
            }
            SidebarTab::Stashes => {
                let locale = active_locale();
                let is_tr = locale == Locale::Tr;
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .pb(px(4.0))
                        .border_b_1()
                        .border_color(palette.border.gpui())
                        .child(Self::action_chip(
                            "st-save-btn",
                            "+ Stash",
                            true,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::OpenSaveStashDialog, window, cx);
                            }),
                        ))
                        .child(Self::action_chip(
                            "st-shelve-btn",
                            if is_tr { "+ Raf (Shelf)" } else { "+ Shelve" },
                            false,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::OpenShelveFilesDialog, window, cx);
                            }),
                        )),
                );

                list = list.child(
                    div()
                        .pt(px(2.0))
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.subtle.gpui())
                        .child(format!("Git Stashes ({})", self.detailed_stashes.len())),
                );

                if self.detailed_stashes.is_empty() {
                    list = list.child(
                        div()
                            .p(px(7.0))
                            .rounded(px(5.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(if is_tr {
                                "Kayıtlı Git stash yok."
                            } else {
                                "No Git stashes saved."
                            }),
                    );
                } else {
                    for (i, st) in self.detailed_stashes.iter().enumerate() {
                        let sref = st.reference.clone();
                        let is_sel = self
                            .selected_stash_preview
                            .as_ref()
                            .is_some_and(|p| p.reference == st.reference);
                        list = list.child(
                            div()
                                .id(("sidebar-stash-item", i))
                                .px(px(6.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .bg(if is_sel {
                                    palette.select_soft.gpui()
                                } else {
                                    palette.card.gpui()
                                })
                                .border_1()
                                .border_color(if is_sel {
                                    palette.active_border.gpui()
                                } else {
                                    palette.border.gpui()
                                })
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::SelectStashRef(sref.clone()),
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.primary.gpui())
                                        .child(format!("{} · {}", st.reference, st.short_oid)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .truncate()
                                        .child(st.message.clone()),
                                ),
                        );
                    }
                }

                // Independent Patch Shelf section (`<git-common-dir>/gitrust-shelf/`)
                list = list.child(
                    div()
                        .pt(px(6.0))
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.subtle.gpui())
                        .child(format!("Patch Shelf ({})", self.shelves.len())),
                );

                if self.shelves.is_empty() {
                    list = list.child(
                        div()
                            .p(px(7.0))
                            .rounded(px(5.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(if is_tr {
                                "refs/stash'e dokunmadan dosya yamaları saklayın."
                            } else {
                                "Shelve selected files without touching refs/stash."
                            }),
                    );
                } else {
                    for (i, shelf) in self.shelves.iter().enumerate() {
                        let sid = shelf.id.clone();
                        let is_sel = self.selected_shelf_id.as_deref() == Some(shelf.id.as_str());
                        list = list.child(
                            div()
                                .id(("sidebar-shelf-item", i))
                                .px(px(6.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .bg(if is_sel {
                                    palette.select_soft.gpui()
                                } else {
                                    palette.card.gpui()
                                })
                                .border_1()
                                .border_color(if is_sel {
                                    palette.active_border.gpui()
                                } else {
                                    palette.border.gpui()
                                })
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::SelectShelfId(sid.clone()),
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.text.gpui())
                                        .truncate()
                                        .child(shelf.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.subtle.gpui())
                                        .child(format!(
                                            "{} · {} file(s)",
                                            shelf.branch,
                                            shelf.files.len()
                                        )),
                                ),
                        );
                    }
                }
            }
            SidebarTab::Prs => {
                list = list.child(self.render_prs_sidebar_panel(cx));
            }
        }

        list
    }

    /// Renders the **Branches & Tags** drawer either inside the Left Sidebar bottom (resizable +
    /// collapsible) or detached into a dedicated Log side column (`Ctrl+B`).
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_branches_drawer(
        &mut self,
        detached: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());
        let query = self.branch_filter_input.read(cx).text().to_string();

        let filtered: Vec<&BranchEntry> = self
            .branches
            .iter()
            .filter(|b| {
                if self.branches_favorites_only && !b.favorite {
                    return false;
                }
                if !self.branches_show_tags && b.kind == RefKind::Tag {
                    return false;
                }
                fuzzy_match(&query, &b.name).is_some()
            })
            .collect();

        let favorites: Vec<&BranchEntry> =
            filtered.iter().copied().filter(|b| b.favorite).collect();
        let heads: Vec<&BranchEntry> = filtered
            .iter()
            .copied()
            .filter(|b| b.kind == RefKind::Head)
            .collect();
        let locals: Vec<&BranchEntry> = filtered
            .iter()
            .copied()
            .filter(|b| b.kind == RefKind::Local)
            .collect();
        let remotes: Vec<&BranchEntry> = filtered
            .iter()
            .copied()
            .filter(|b| b.kind == RefKind::Remote)
            .collect();
        let tags: Vec<&BranchEntry> = filtered
            .iter()
            .copied()
            .filter(|b| b.kind == RefKind::Tag)
            .collect();

        let header = div()
            .w_full()
            .h(px(25.0))
            .px(px(7.0))
            .bg(palette.chrome.gpui())
            .border_t_1()
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id(if detached {
                        "branches-drawer-hdr-detached"
                    } else {
                        "branches-drawer-hdr"
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.text.gpui())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if !detached {
                                this.layout.branches_drawer_open =
                                    !this.layout.branches_drawer_open;
                                this.persist_layout_preferences();
                                cx.notify();
                            }
                        }),
                    )
                    .child(render_ui_icon(
                        if detached || self.layout.branches_drawer_open {
                            UiIcon::ChevronDown
                        } else {
                            UiIcon::ChevronRight
                        },
                        11.0,
                        palette.muted.gpui(),
                    ))
                    .child(strings.branches_drawer_title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        div()
                            .id(if detached {
                                "branches-new-btn-det"
                            } else {
                                "branches-new-btn"
                            })
                            .px(px(5.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_size(px(10.5))
                            .text_color(palette.primary.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::OpenCreateBranchDialog,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child(if active_locale() == Locale::Tr {
                                "+ Dal"
                            } else {
                                "+ Branch"
                            }),
                    )
                    .child(
                        div()
                            .id(if detached {
                                "tags-new-btn-det"
                            } else {
                                "tags-new-btn"
                            })
                            .px(px(5.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_size(px(10.5))
                            .text_color(palette.warning.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::OpenCreateTagDialog,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child(if active_locale() == Locale::Tr {
                                "+ Etiket"
                            } else {
                                "+ Tag"
                            }),
                    )
                    .child(
                        div()
                            .id(if detached {
                                "branches-reattach-btn"
                            } else {
                                "branches-detach-btn"
                            })
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.layout.branches_detached_in_log =
                                        !this.layout.branches_detached_in_log;
                                    this.persist_layout_preferences();
                                    cx.notify();
                                }),
                            )
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(render_ui_icon(
                                if detached {
                                    UiIcon::AttachLeft
                                } else {
                                    UiIcon::DetachRight
                                },
                                12.0,
                                palette.muted.gpui(),
                            )),
                    ),
            );

        let mut drawer = div().flex().flex_col().bg(palette.sidebar_bg.gpui());
        if detached {
            drawer = drawer
                .w(px(210.0))
                .h_full()
                .border_r_1()
                .border_color(palette.border.gpui())
                .flex_shrink_0();
        } else {
            drawer = drawer.w_full();
            if self.layout.branches_drawer_open {
                // Top drag handle to resize the Branches drawer vertically
                drawer = drawer.child(
                    div()
                        .id("branches-drawer-resize-handle")
                        .w_full()
                        .h(px(3.0))
                        .bg(palette.sidebar_bg.gpui())
                        .border_t_1()
                        .border_color(palette.border.gpui())
                        .hover(|s| s.bg(palette.active_border.gpui()))
                        .cursor_row_resize()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                this.active_drag =
                                    Some((DragTarget::BranchesDrawerHeight, ev.position));
                                cx.notify();
                            }),
                        ),
                );
            }
        }

        drawer = drawer.child(header);

        if detached || self.layout.branches_drawer_open {
            let mut scroll_list = div()
                .id(if detached {
                    "branches-scroll-detached"
                } else {
                    "branches-scroll-docked"
                })
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .overflow_y_scroll();

            if filtered.is_empty() {
                let active_lang = active_locale();
                scroll_list = scroll_list.child(
                    div()
                        .px(px(6.0))
                        .py(px(8.0))
                        .text_xs()
                        .text_color(palette.subtle.gpui())
                        .child(if self.branches.is_empty() {
                            if active_lang == Locale::Tr {
                                "Henüz branch veya etiket yok (ilk commit bekleniyor)."
                            } else {
                                "No branches or tags yet (awaiting initial commit)."
                            }
                        } else {
                            strings.no_matches
                        }),
                );
            } else {
                if !favorites.is_empty() {
                    scroll_list = scroll_list.child(self.render_branch_section(
                        "fav",
                        strings.section_favorites,
                        &favorites,
                        cx,
                    ));
                }
                if !heads.is_empty() {
                    scroll_list = scroll_list.child(self.render_branch_section(
                        "head",
                        strings.section_head,
                        &heads,
                        cx,
                    ));
                }
                if !locals.is_empty() {
                    scroll_list = scroll_list.child(self.render_branch_section(
                        "local",
                        strings.section_local,
                        &locals,
                        cx,
                    ));
                }
                if !remotes.is_empty() {
                    scroll_list = scroll_list.child(self.render_branch_section(
                        "remote",
                        strings.section_remote,
                        &remotes,
                        cx,
                    ));
                }
                if !tags.is_empty() {
                    scroll_list = scroll_list.child(self.render_branch_section(
                        "tags",
                        strings.section_tags,
                        &tags,
                        cx,
                    ));
                }
            }

            let is_tr = active_locale() == Locale::Tr;
            let fav_only = self.branches_favorites_only;
            let show_tags = self.branches_show_tags;
            let group_slash = self.branches_group_by_slash;
            let click_filters = self.branches_click_filters_log;
            let filter_toggles = div()
                .flex()
                .items_center()
                .gap(px(3.0))
                .child(
                    div()
                        .id(if detached {
                            "br-tog-fav-det"
                        } else {
                            "br-tog-fav"
                        })
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(if fav_only {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if fav_only {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_size(px(10.0))
                        .text_color(if fav_only {
                            palette.warning.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.branches_favorites_only = !this.branches_favorites_only;
                                this.persist_branch_view_preferences();
                                cx.notify();
                            }),
                        )
                        .child("★"),
                )
                .child(
                    div()
                        .id(if detached {
                            "br-tog-tags-det"
                        } else {
                            "br-tog-tags"
                        })
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(if show_tags {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if show_tags {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_size(px(10.0))
                        .text_color(if show_tags {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.branches_show_tags = !this.branches_show_tags;
                                this.persist_branch_view_preferences();
                                cx.notify();
                            }),
                        )
                        .child(if is_tr { "Etiket" } else { "Tags" }),
                )
                .child(
                    div()
                        .id(if detached {
                            "br-tog-grp-det"
                        } else {
                            "br-tog-grp"
                        })
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(if group_slash {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if group_slash {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_size(px(10.0))
                        .font_family(crate::theme::active_code_font())
                        .text_color(if group_slash {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.branches_group_by_slash = !this.branches_group_by_slash;
                                this.persist_branch_view_preferences();
                                cx.notify();
                            }),
                        )
                        .child("/"),
                )
                .child(
                    div()
                        .id(if detached {
                            "br-tog-click-det"
                        } else {
                            "br-tog-click"
                        })
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(if click_filters {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if click_filters {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_size(px(10.0))
                        .text_color(if click_filters {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.branches_click_filters_log = !this.branches_click_filters_log;
                                this.persist_branch_view_preferences();
                                cx.notify();
                            }),
                        )
                        .child(if click_filters {
                            if is_tr { "Tık: Log" } else { "Click: Log" }
                        } else if is_tr {
                            "Tık: Geç"
                        } else {
                            "Click: Switch"
                        }),
                );

            let mut body = div()
                .w_full()
                .p(px(5.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .overflow_hidden()
                .child(self.branch_filter_input.clone())
                .child(filter_toggles)
                .child(scroll_list);

            if detached {
                body = body.flex_1().min_h_0();
            } else {
                body = body
                    .h(px(self.layout.branches_drawer_height))
                    .flex_shrink_0();
            }

            drawer = drawer.child(body);
        }

        drawer
    }

    #[allow(clippy::too_many_lines)]
    fn render_branch_section(
        &self,
        key_prefix: &'static str,
        title: &'static str,
        entries: &[&BranchEntry],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let groups = if self.branches_group_by_slash {
            group_branches_by_folder(entries)
        } else {
            vec![crate::workspace::model::BranchFolderGroup {
                folder: None,
                items: entries.to_vec(),
            }]
        };

        let mut section = div().flex().flex_col().gap(px(1.0)).child(
            div()
                .px(px(4.0))
                .text_size(px(10.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(palette.subtle.gpui())
                .child(format!("{title} ({})", entries.len())),
        );

        for (g_idx, group) in groups.into_iter().enumerate() {
            if let Some(folder) = &group.folder {
                let collapsed = self.collapsed_branch_folders.contains(folder);
                let folder_key = folder.clone();
                section = section.child(
                    div()
                        .id((key_prefix, g_idx * 1000))
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if !this.collapsed_branch_folders.remove(&folder_key) {
                                    this.collapsed_branch_folders.insert(folder_key.clone());
                                }
                                cx.notify();
                            }),
                        )
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(render_ui_icon(
                            if collapsed {
                                UiIcon::ChevronRight
                            } else {
                                UiIcon::ChevronDown
                            },
                            10.0,
                            palette.muted.gpui(),
                        ))
                        .child(format!("{folder}/ ({})", group.items.len())),
                );
                if collapsed {
                    continue;
                }
            }

            for (i_idx, branch) in group.items.into_iter().enumerate() {
                let branch_name = branch.name.clone();
                let branch_name_star = branch.name.clone();
                let (_, leaf) = branch.split_folder();
                let indent = if group.folder.is_some() { 12.0 } else { 5.0 };
                let is_head = branch.kind == RefKind::Head;
                let is_remote = branch.kind == RefKind::Remote;
                let is_tag = branch.kind == RefKind::Tag;
                let matching_local = if is_remote {
                    branch.name.split_once('/').and_then(|(_, suffix)| {
                        self.branches
                            .iter()
                            .find(|b| {
                                b.name == suffix && matches!(b.kind, RefKind::Head | RefKind::Local)
                            })
                            .map(|b| (b.name.clone(), b.kind == RefKind::Head))
                    })
                } else {
                    None
                };
                let hover_hint = {
                    let loc = active_locale();
                    match branch.kind {
                        RefKind::Head => {
                            if loc == Locale::Tr {
                                format!("Aktif yerel dal: {}", branch.name)
                            } else {
                                format!("Active local branch: {}", branch.name)
                            }
                        }
                        RefKind::Local => {
                            if loc == Locale::Tr {
                                format!("'{}' yerel dalına geçmek için tıklayın", branch.name)
                            } else {
                                format!("Click to switch to local branch '{}'", branch.name)
                            }
                        }
                        RefKind::Remote => match &matching_local {
                            Some((local, true)) => {
                                if loc == Locale::Tr {
                                    format!(
                                        "Uzak dal {} — zaten yerel '{}' dalındasınız",
                                        branch.name, local
                                    )
                                } else {
                                    format!(
                                        "Remote {} — already on local branch '{}'",
                                        branch.name, local
                                    )
                                }
                            }
                            Some((local, false)) => {
                                if loc == Locale::Tr {
                                    format!(
                                        "Uzak dal {} — yerel '{}' dalına geçmek için tıklayın",
                                        branch.name, local
                                    )
                                } else {
                                    format!(
                                        "Remote {} — click to switch to local '{}'",
                                        branch.name, local
                                    )
                                }
                            }
                            None => {
                                if loc == Locale::Tr {
                                    format!(
                                        "Uzak dal {} — yerel dal oluşturmak için sağ tıklayın",
                                        branch.name
                                    )
                                } else {
                                    format!(
                                        "Remote {} — right-click to create a local branch",
                                        branch.name
                                    )
                                }
                            }
                        },
                        RefKind::Tag => {
                            if loc == Locale::Tr {
                                format!("Etiket {} — commit'e gitmek için tıklayın", branch.name)
                            } else {
                                format!("Tag {} — click to jump to commit", branch.name)
                            }
                        }
                    }
                };
                let status_bar_hover = self.status_bar.clone();
                let sync_badge = if !is_remote && !is_tag {
                    let mut parts = Vec::new();
                    if branch.upstream_gone {
                        parts.push("[gone]".to_string());
                    }
                    if branch.ahead > 0 {
                        parts.push(format!("↑{}", branch.ahead));
                    }
                    if branch.behind > 0 {
                        parts.push(format!("↓{}", branch.behind));
                    }
                    if branch.worktree_path.is_some() && !is_head {
                        parts.push("WT".to_string());
                    }
                    (!parts.is_empty()).then(|| parts.join(" "))
                } else {
                    None
                };
                let matching_local_menu = matching_local.clone();
                let b_ahead = branch.ahead;
                let b_behind = branch.behind;
                let b_upstream = branch.upstream.clone();
                let b_gone = branch.upstream_gone;
                section = section.child(
                    div()
                        .id((key_prefix, g_idx * 1000 + i_idx + 1))
                        .pl(px(indent))
                        .pr(px(5.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(if is_head {
                            palette.select_soft.gpui()
                        } else {
                            gpui::rgba(0x0000_0000)
                        })
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(4.0))
                        .cursor_pointer()
                        .on_hover(move |hovered, _, cx| {
                            let hint = hovered.then(|| hover_hint.clone());
                            status_bar_hover.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                if this.branches_click_filters_log {
                                    this.center_tab = CenterTab::Log;
                                    this.execute_command(
                                        CommandId::SetHistoryScope(
                                            gitrust_core::HistoryScope::Ref(branch_name.clone()),
                                        ),
                                        window,
                                        cx,
                                    );
                                } else {
                                    this.checkout_branch(&branch_name, cx);
                                }
                            }),
                        )
                        .on_mouse_down(MouseButton::Right, {
                            let bname = branch.name.clone();
                            let bkind = branch.kind;
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                let x: f32 = ev.position.x.into();
                                let y: f32 = ev.position.y.into();
                                let loc = active_locale();
                                let mut items = Vec::new();
                                if bkind == RefKind::Tag {
                                    items.push(ContextMenuItem::Action {
                                        id: CommandId::PushTag(bname.clone()),
                                        label: if loc == Locale::Tr {
                                            "Etiketi Remote'a Push Et...".to_string()
                                        } else {
                                            "Push Tag to Remote...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false,
                                    });
                                    items.push(ContextMenuItem::Action {
                                        id: CommandId::DeleteTagConfirm(bname.clone()),
                                        label: if loc == Locale::Tr {
                                            "Etiketi Sil...".to_string()
                                        } else {
                                            "Delete Tag...".to_string()
                                        },
                                        shortcut: None,
                                        danger: true,
                                    });
                                } else {
                                    if bkind == RefKind::Local {
                                        items.push(ContextMenuItem::Action {
                                            id: CommandId::CheckoutBranch(bname.clone()),
                                            label: if loc == Locale::Tr {
                                                "Branch'e Geç (Checkout)".to_string()
                                            } else {
                                                "Checkout Branch".to_string()
                                            },
                                            shortcut: None,
                                            danger: false,
                                        });
                                        if b_behind > 0 && b_upstream.is_some() && !b_gone {
                                            items.push(ContextMenuItem::Action {
                                                id: CommandId::FastForwardBranchInPlace(
                                                    bname.clone(),
                                                ),
                                                label: if loc == Locale::Tr {
                                                    "Checkout Olmadan Fast-Forward Pull".to_string()
                                                } else {
                                                    "Fast-Forward Pull (No Checkout)".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                            });
                                        }
                                        if b_ahead > 0 || b_upstream.is_none() {
                                            items.push(ContextMenuItem::Action {
                                                id: CommandId::PushBranchInPlace(bname.clone()),
                                                label: if loc == Locale::Tr {
                                                    "Checkout Olmadan Push Et".to_string()
                                                } else {
                                                    "Push Branch (No Checkout)".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                            });
                                        }
                                    } else if bkind == RefKind::Remote {
                                        match &matching_local_menu {
                                            Some((local, false)) => {
                                                items.push(ContextMenuItem::Action {
                                                    id: CommandId::CheckoutBranch(local.clone()),
                                                    label: if loc == Locale::Tr {
                                                        format!("Yerel '{local}' Dalına Geç")
                                                    } else {
                                                        format!("Switch to Local '{local}'")
                                                    },
                                                    shortcut: None,
                                                    danger: false,
                                                });
                                            }
                                            Some((_, true)) => {}
                                            None => {
                                                items.push(ContextMenuItem::Action {
                                                    id: CommandId::OpenCreateBranchFromRemote(
                                                        bname.clone(),
                                                    ),
                                                    label: if loc == Locale::Tr {
                                                        "Bu Uzak Daldan Yerel Dal Oluştur..."
                                                            .to_string()
                                                    } else {
                                                        "Create Local Branch from Remote..."
                                                            .to_string()
                                                    },
                                                    shortcut: None,
                                                    danger: false,
                                                });
                                            }
                                        }
                                    }
                                    if bkind == RefKind::Local || bkind == RefKind::Head {
                                        if let Some(ref up) = b_upstream {
                                            items.push(ContextMenuItem::Action {
                                                id: CommandId::SetBranchUpstream {
                                                    branch: bname.clone(),
                                                    upstream: None,
                                                },
                                                label: if loc == Locale::Tr {
                                                    format!("Upstream Bağlantısını Kaldır ({up})")
                                                } else {
                                                    format!("Unset Upstream ({up})")
                                                },
                                                shortcut: None,
                                                danger: false,
                                            });
                                        }
                                        // Offer matching remote tracking branch as upstream target.
                                        let candidate_remote = this
                                            .branches
                                            .iter()
                                            .find(|r| {
                                                r.kind == RefKind::Remote
                                                    && r.name
                                                        .split_once('/')
                                                        .is_some_and(|(_, tail)| tail == bname)
                                            })
                                            .map(|r| r.name.clone());
                                        if let Some(cand) = candidate_remote
                                            && b_upstream.as_deref() != Some(cand.as_str())
                                        {
                                            items.push(ContextMenuItem::Action {
                                                id: CommandId::SetBranchUpstream {
                                                    branch: bname.clone(),
                                                    upstream: Some(cand.clone()),
                                                },
                                                label: if loc == Locale::Tr {
                                                    format!("Upstream Ayarla → {cand}")
                                                } else {
                                                    format!("Set Upstream → {cand}")
                                                },
                                                shortcut: None,
                                                danger: false,
                                            });
                                        }
                                    }
                                    if bkind != RefKind::Head {
                                        items.push(ContextMenuItem::Action {
                                            id: CommandId::OpenMergeDialog(Some(bname.clone())),
                                            label: if loc == Locale::Tr {
                                                "Aktif Branch'e Birleştir (Merge)...".to_string()
                                            } else {
                                                "Merge into Current Branch...".to_string()
                                            },
                                            shortcut: None,
                                            danger: false,
                                        });
                                        items.push(ContextMenuItem::Action {
                                            id: CommandId::OpenStandardRebaseDialog(bname.clone()),
                                            label: if loc == Locale::Tr {
                                                "Aktif Branch'i Bunun Üzerine Rebase Et..."
                                                    .to_string()
                                            } else {
                                                "Rebase Current Branch onto Here...".to_string()
                                            },
                                            shortcut: None,
                                            danger: false,
                                        });
                                        if bkind == RefKind::Local {
                                            items.push(ContextMenuItem::Action {
                                                id: CommandId::CheckoutAndRebaseOntoCurrent(
                                                    bname.clone(),
                                                ),
                                                label: if loc == Locale::Tr {
                                                    "Geç ve Aktif Branch Üzerine Rebase Et"
                                                        .to_string()
                                                } else {
                                                    "Checkout & Rebase onto Current".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                            });
                                        }
                                        items.push(ContextMenuItem::Action {
                                            id: CommandId::OpenInteractiveRebaseDialog(
                                                bname.clone(),
                                            ),
                                            label: if loc == Locale::Tr {
                                                "Üzerine İnteraktif Rebase...".to_string()
                                            } else {
                                                "Interactive Rebase onto Here...".to_string()
                                            },
                                            shortcut: None,
                                            danger: false,
                                        });
                                        items.push(ContextMenuItem::Action {
                                            id: CommandId::OpenCompareTab {
                                                left: bname.clone(),
                                                right: "HEAD".to_string(),
                                            },
                                            label: if loc == Locale::Tr {
                                                "HEAD ile Karşılaştır".to_string()
                                            } else {
                                                "Compare with HEAD".to_string()
                                            },
                                            shortcut: None,
                                            danger: false,
                                        });
                                    }
                                    if bkind == RefKind::Local || bkind == RefKind::Head {
                                        items.push(ContextMenuItem::Action {
                                            id: CommandId::RenameBranch(Some(bname.clone())),
                                            label: if loc == Locale::Tr {
                                                "Yeniden Adlandır".to_string()
                                            } else {
                                                "Rename Branch".to_string()
                                            },
                                            shortcut: Some("F2".to_string()),
                                            danger: false,
                                        });
                                    }
                                    if bkind == RefKind::Local {
                                        items.push(ContextMenuItem::Separator);
                                        items.push(ContextMenuItem::Action {
                                            id: CommandId::DeleteBranchConfirm(bname.clone()),
                                            label: if loc == Locale::Tr {
                                                "Branch'i Sil (-d)...".to_string()
                                            } else {
                                                "Delete Branch (-d)...".to_string()
                                            },
                                            shortcut: None,
                                            danger: true,
                                        });
                                        items.push(ContextMenuItem::Action {
                                            id: CommandId::DeleteBranchForceConfirm(bname.clone()),
                                            label: if loc == Locale::Tr {
                                                "Branch'i Zorla Sil (-D)...".to_string()
                                            } else {
                                                "Force Delete Branch (-D)...".to_string()
                                            },
                                            shortcut: None,
                                            danger: true,
                                        });
                                    } else if bkind == RefKind::Remote {
                                        items.push(ContextMenuItem::Separator);
                                        items.push(ContextMenuItem::Action {
                                            id: CommandId::DeleteRemoteBranchConfirm(bname.clone()),
                                            label: if loc == Locale::Tr {
                                                "Uzak Branch'i Sunucudan Sil...".to_string()
                                            } else {
                                                "Delete Remote Branch...".to_string()
                                            },
                                            shortcut: None,
                                            danger: true,
                                        });
                                    }
                                }
                                this.open_context_menu(x, y, items, cx);
                            })
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .font_family(crate::theme::active_code_font())
                                .text_color(if is_head {
                                    palette.primary.gpui()
                                } else if is_remote {
                                    palette.muted.gpui()
                                } else {
                                    palette.text.gpui()
                                })
                                .truncate()
                                .child(leaf.to_string()),
                        )
                        .when_some(sync_badge, |el, badge| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(10.0))
                                    .font_family(crate::theme::active_code_font())
                                    .text_color(palette.subtle.gpui())
                                    .child(badge),
                            )
                        })
                        .child(
                            div()
                                .id((key_prefix, g_idx * 1000 + i_idx + 500))
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(if branch.favorite {
                                    palette.warning.gpui()
                                } else {
                                    palette.subtle.gpui()
                                })
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.toggle_branch_favorite(&branch_name_star, cx);
                                        cx.stop_propagation();
                                    }),
                                )
                                .child(render_ui_icon(
                                    if branch.favorite {
                                        UiIcon::StarFilled
                                    } else {
                                        UiIcon::Star
                                    },
                                    11.0,
                                    if branch.favorite {
                                        palette.warning.gpui()
                                    } else {
                                        palette.subtle.gpui()
                                    },
                                )),
                        ),
                );
            }
        }

        section
    }

    #[allow(clippy::too_many_lines)]
    fn render_changes_panel(
        &mut self,
        is_dark: bool,
        strings: &UiStrings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let locale = active_locale();
        let staging_mode = self.staging_mode;
        let list_layout = self.changes_layout;

        let mode_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .pb(px(4.0))
            .border_b_1()
            .border_color(palette.border.gpui())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        div()
                            .id("changes-mode-unified")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(if staging_mode == StagingMode::Unified {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(if staging_mode == StagingMode::Unified {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.staging_mode = StagingMode::Unified;
                                    cx.notify();
                                }),
                            )
                            .child(if locale == Locale::Tr {
                                "Birleşik"
                            } else {
                                "Unified"
                            }),
                    )
                    .child(
                        div()
                            .id("changes-mode-classic")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(if staging_mode == StagingMode::Classic {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(if staging_mode == StagingMode::Classic {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.staging_mode = StagingMode::Classic;
                                    cx.notify();
                                }),
                            )
                            .child(if locale == Locale::Tr {
                                "Klasik"
                            } else {
                                "Classic"
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .when(list_layout == ChangesListLayout::Tree, |el| {
                        let any_collapsed = !self.collapsed_change_dirs.is_empty();
                        el.child(
                            div()
                                .id("changes-expand-collapse-all")
                                .px(px(5.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .text_size(px(10.0))
                                .text_color(palette.muted.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        if any_collapsed {
                                            this.collapsed_change_dirs.clear();
                                        } else {
                                            for entry in &this.status_entries {
                                                let mut acc = String::new();
                                                let parts: Vec<&str> =
                                                    entry.path.split('/').collect();
                                                for seg in
                                                    parts.iter().take(parts.len().saturating_sub(1))
                                                {
                                                    if !acc.is_empty() {
                                                        acc.push('/');
                                                    }
                                                    acc.push_str(seg);
                                                    this.collapsed_change_dirs.insert(acc.clone());
                                                }
                                            }
                                        }
                                        cx.notify();
                                    }),
                                )
                                .child(if any_collapsed {
                                    if locale == Locale::Tr {
                                        "Aç"
                                    } else {
                                        "Expand"
                                    }
                                } else if locale == Locale::Tr {
                                    "Daralt"
                                } else {
                                    "Collapse"
                                }),
                        )
                    })
                    .child(
                        div()
                            .id("changes-layout-toggle")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.changes_layout = match this.changes_layout {
                                        ChangesListLayout::Tree => ChangesListLayout::Flat,
                                        ChangesListLayout::Flat => ChangesListLayout::Tree,
                                    };
                                    cx.notify();
                                }),
                            )
                            .child(match list_layout {
                                ChangesListLayout::Tree => {
                                    if locale == Locale::Tr {
                                        "Ağaç"
                                    } else {
                                        "Tree"
                                    }
                                }
                                ChangesListLayout::Flat => {
                                    if locale == Locale::Tr {
                                        "Düz"
                                    } else {
                                        "Flat"
                                    }
                                }
                            }),
                    ),
            );

        let mut files_area = div()
            .id("changes-files-scroll")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .overflow_y_scroll();

        if self.working_files.is_empty() {
            files_area = files_area.child(
                div()
                    .p(px(10.0))
                    .text_xs()
                    .text_color(palette.subtle.gpui())
                    .child(if locale == Locale::Tr {
                        "Çalışma ağacı temiz — bekleyen değişiklik yok."
                    } else {
                        "Working tree clean — no local changes."
                    }),
            );
        } else if staging_mode == StagingMode::Classic {
            // Classic Mode: dedicated collapsible Staged Changes and Unstaged Changes sections
            let staged_indices: Vec<(usize, &gitrust_core::StatusEntry)> = self
                .status_entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.has_staged())
                .collect();
            let unstaged_indices: Vec<(usize, &gitrust_core::StatusEntry)> = self
                .status_entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.has_unstaged() || e.is_untracked)
                .collect();

            let mut row_counter = 0usize;
            // Section 1: Staged Changes
            let staged_hdr = div()
                .id("classic-staged-hdr")
                .px(px(5.0))
                .py(px(2.5))
                .rounded(px(4.0))
                .bg(palette.chrome.gpui())
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.classic_staged_open = !this.classic_staged_open;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.success.gpui())
                        .child(format!(
                            "{} {} ({})",
                            if self.classic_staged_open {
                                "▾"
                            } else {
                                "▸"
                            },
                            if locale == Locale::Tr {
                                "Hazırlananlar (Staged)"
                            } else {
                                "Staged Changes"
                            },
                            staged_indices.len()
                        )),
                )
                .when(!staged_indices.is_empty(), |el| {
                    el.child(
                        div()
                            .id("classic-unstage-all-btn")
                            .px(px(5.0))
                            .py(px(0.5))
                            .rounded(px(3.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_size(px(10.0))
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::UnstageAllStaged, window, cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .child(if locale == Locale::Tr {
                                "− Tümünü Kaldır"
                            } else {
                                "− Unstage All"
                            }),
                    )
                });
            files_area = files_area.child(staged_hdr);
            if self.classic_staged_open {
                if list_layout == ChangesListLayout::Tree && !staged_indices.is_empty() {
                    let tree = build_filtered_compacted_status_tree(&staged_indices, |_| {
                        TriCheckState::Checked
                    });
                    for node in &tree {
                        files_area = files_area.child(self.render_status_tree_node(
                            node,
                            0,
                            is_dark,
                            staging_mode,
                            Some(true),
                            &mut row_counter,
                            cx,
                        ));
                    }
                } else {
                    for (idx, _) in &staged_indices {
                        files_area = files_area.child(self.render_change_file_row_for_section(
                            *idx,
                            0,
                            is_dark,
                            staging_mode,
                            Some(true),
                            &mut row_counter,
                            cx,
                        ));
                    }
                }
            }

            // Section 2: Unstaged Changes
            let unstaged_hdr = div()
                .id("classic-unstaged-hdr")
                .mt(px(3.0))
                .px(px(5.0))
                .py(px(2.5))
                .rounded(px(4.0))
                .bg(palette.chrome.gpui())
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.classic_unstaged_open = !this.classic_unstaged_open;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.warning.gpui())
                        .child(format!(
                            "{} {} ({})",
                            if self.classic_unstaged_open {
                                "▾"
                            } else {
                                "▸"
                            },
                            if locale == Locale::Tr {
                                "Değiştirilenler (Unstaged)"
                            } else {
                                "Unstaged Changes"
                            },
                            unstaged_indices.len()
                        )),
                )
                .when(!unstaged_indices.is_empty(), |el| {
                    el.child(
                        div()
                            .id("classic-stage-all-btn")
                            .px(px(5.0))
                            .py(px(0.5))
                            .rounded(px(3.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_size(px(10.0))
                            .text_color(palette.primary.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::StageAllUnstaged, window, cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .child(if locale == Locale::Tr {
                                "+ Tümünü Stage Et"
                            } else {
                                "+ Stage All"
                            }),
                    )
                });
            files_area = files_area.child(unstaged_hdr);
            if self.classic_unstaged_open {
                if list_layout == ChangesListLayout::Tree && !unstaged_indices.is_empty() {
                    let tree = build_filtered_compacted_status_tree(&unstaged_indices, |_| {
                        TriCheckState::Unchecked
                    });
                    for node in &tree {
                        files_area = files_area.child(self.render_status_tree_node(
                            node,
                            0,
                            is_dark,
                            staging_mode,
                            Some(false),
                            &mut row_counter,
                            cx,
                        ));
                    }
                } else {
                    for (idx, _) in &unstaged_indices {
                        files_area = files_area.child(self.render_change_file_row_for_section(
                            *idx,
                            0,
                            is_dark,
                            staging_mode,
                            Some(false),
                            &mut row_counter,
                            cx,
                        ));
                    }
                }
            }
        } else if list_layout == ChangesListLayout::Tree && !self.status_entries.is_empty() {
            let unified_sel = &self.unified_selection;
            let tree = compact_status_tree(build_status_tree(&self.status_entries, |entry| {
                if unified_sel.is_selected(&entry.path) {
                    TriCheckState::Checked
                } else {
                    TriCheckState::Unchecked
                }
            }));
            let mut row_counter = 0usize;
            for node in &tree {
                files_area = files_area.child(self.render_status_tree_node(
                    node,
                    0,
                    is_dark,
                    staging_mode,
                    None,
                    &mut row_counter,
                    cx,
                ));
            }
        } else {
            let mut row_counter = 0usize;
            for idx in 0..self.working_files.len() {
                files_area = files_area.child(self.render_change_file_row_for_section(
                    idx,
                    0,
                    is_dark,
                    staging_mode,
                    None,
                    &mut row_counter,
                    cx,
                ));
            }
        }

        // Resizable Commit Composer (Conventional prefixes, 50/72 soft guide, recent recall,
        // Co-author, Amend, Sign-off, --no-verify, Commit, Commit & Push, 1-click Undo)
        let summary_text = self.commit_summary_input.read(cx).text().to_string();
        let guide = evaluate_summary_guide(&summary_text);
        let guide_color = match guide.status {
            SummaryLengthStatus::Ideal => palette.success.gpui(),
            SummaryLengthStatus::SoftWarning => palette.warning.gpui(),
            SummaryLengthStatus::TooLong => palette.danger.gpui(),
        };

        let mut prefix_row = div().flex().flex_wrap().gap(px(2.0));
        for (p_idx, &pfx) in CONVENTIONAL_PREFIXES.iter().enumerate() {
            prefix_row = prefix_row.child(
                div()
                    .id(("conv-pfx", p_idx))
                    .px(px(4.0))
                    .py(px(0.5))
                    .rounded(px(3.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .font_family(crate::theme::active_code_font())
                    .text_size(px(10.5))
                    .text_color(palette.muted.gpui())
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            let cur = this.commit_summary_input.read(cx).text().to_string();
                            let updated = apply_conventional_prefix(&cur, pfx);
                            this.commit_summary_input
                                .update(cx, |f, cx| f.set_text(updated, cx));
                            this.persist_active_commit_draft(cx);
                            cx.notify();
                        }),
                    )
                    .child(pfx),
            );
        }

        let body_box_h = (self.layout.commit_box_height - 116.0).clamp(44.0, 260.0);
        self.commit_body_input
            .update(cx, |f, cx| f.set_height(Some(px(body_box_h)), cx));

        let opt_pill =
            |id: &'static str, label: &'static str, active: bool, on_toggle: fn(&mut Self)| {
                div()
                    .id(id)
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(px(3.0))
                    .bg(if active {
                        palette.select_soft.gpui()
                    } else {
                        palette.card.gpui()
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
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            on_toggle(this);
                            this.persist_active_commit_draft(cx);
                            cx.notify();
                        }),
                    )
                    .child(format!("{} {label}", if active { "✓" } else { "○" }))
            };

        let recent_count = self.recent_commit_messages.len();
        let recent_recall_bar = (recent_count > 0).then(|| {
            let show_menu = self.show_recent_messages_menu;
            let mut dropdown = div().flex().flex_col().gap(px(2.0)).child(
                div()
                    .id("commit-recall-recent-toggle")
                    .px(px(5.0))
                    .py(px(1.5))
                    .rounded(px(4.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .text_size(px(10.5))
                    .text_color(palette.subtle.gpui())
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.show_recent_messages_menu = !this.show_recent_messages_menu;
                            cx.notify();
                        }),
                    )
                    .child(if locale == Locale::Tr {
                        format!("↺ Son Mesajlar ({recent_count})")
                    } else {
                        format!("↺ Recent Messages ({recent_count})")
                    })
                    .child(if show_menu { "▴" } else { "▾" }),
            );
            if show_menu {
                let mut list = div()
                    .id("recent-commit-msgs-list")
                    .max_h(px(120.0))
                    .overflow_y_scroll()
                    .p(px(2.0))
                    .rounded(px(4.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(1.0));
                for (r_idx, rec) in self.recent_commit_messages.iter().enumerate() {
                    let sum = rec.summary.clone();
                    let desc = rec.description.clone();
                    let short = rec.short_sha.clone();
                    list = list.child(
                        div()
                            .id(("recent-msg-item", r_idx))
                            .px(px(5.0))
                            .py(px(2.0))
                            .rounded(px(3.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_size(px(10.5))
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .truncate()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.commit_summary_input
                                        .update(cx, |f, cx| f.set_text(sum.clone(), cx));
                                    this.commit_body_input
                                        .update(cx, |f, cx| f.set_text(desc.clone(), cx));
                                    this.show_recent_messages_menu = false;
                                    this.persist_active_commit_draft(cx);
                                    cx.notify();
                                }),
                            )
                            .child(format!("{short}: {}", rec.summary)),
                    );
                }
                dropdown = dropdown.child(list);
            }
            dropdown
        });

        let head_short_sha = self
            .active_head_oid
            .as_deref()
            .map(|h| h.chars().take(7).collect::<String>());

        let composer_splitter = div()
            .id("commit-box-resize-handle")
            .w_full()
            .h(px(4.0))
            .mt(px(3.0))
            .bg(palette.sidebar_bg.gpui())
            .border_t_1()
            .border_color(palette.border.gpui())
            .hover(|s| s.bg(palette.active_border.gpui()))
            .cursor_row_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.active_drag = Some((DragTarget::CommitBoxHeight, ev.position));
                    cx.notify();
                }),
            );

        let status_bar_undo = self.status_bar.clone();
        let status_bar_commit_push = self.status_bar.clone();
        let amend_active = self.commit_amend;
        let review_active = self.confirm_before_commit;
        let composer = div()
            .pt(px(3.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .flex_shrink_0()
            .child(prefix_row)
            .when(amend_active, |el| {
                let badge = head_short_sha.as_deref().unwrap_or("HEAD");
                el.child(
                    div()
                        .px(px(5.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(palette.select_soft.gpui())
                        .border_1()
                        .border_color(palette.warning.gpui())
                        .font_family(crate::theme::active_code_font())
                        .text_size(px(10.0))
                        .text_color(palette.warning.gpui())
                        .child(if locale == Locale::Tr {
                            format!("✎ Amend hedefi: {badge}")
                        } else {
                            format!("✎ Amending HEAD {badge}")
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(3.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.commit_summary_input.clone()),
                    )
                    .child(
                        div()
                            .px(px(4.0))
                            .rounded(px(3.0))
                            .bg(palette.card.gpui())
                            .font_family(crate::theme::active_code_font())
                            .text_size(px(10.5))
                            .text_color(guide_color)
                            .flex_shrink_0()
                            .child(format!("{}/{}", guide.char_count, guide.soft_limit)),
                    ),
            )
            .child(self.commit_body_input.clone())
            .when(self.show_co_author_input, |el| {
                el.child(self.co_author_input.clone())
            })
            .when_some(recent_recall_bar, ParentElement::child)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(3.0))
                    .child(
                        div()
                            .id("opt-amend")
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .bg(if amend_active {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(if amend_active {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .text_size(px(10.5))
                            .text_color(if amend_active {
                                palette.warning.gpui()
                            } else {
                                palette.muted.gpui()
                            })
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.commit_amend = !this.commit_amend;
                                    if this.commit_amend
                                        && this
                                            .commit_summary_input
                                            .read(cx)
                                            .text()
                                            .trim()
                                            .is_empty()
                                        && let Some(head_msg) =
                                            this.recent_commit_messages.first().cloned()
                                    {
                                        this.commit_summary_input.update(cx, |f, cx| {
                                            f.set_text(head_msg.summary, cx);
                                        });
                                        if !head_msg.description.is_empty() {
                                            this.commit_body_input.update(cx, |f, cx| {
                                                f.set_text(head_msg.description, cx);
                                            });
                                        }
                                    }
                                    this.persist_active_commit_draft(cx);
                                    cx.notify();
                                }),
                            )
                            .child(format!("{} Amend", if amend_active { "✓" } else { "○" })),
                    )
                    .child(opt_pill("opt-signoff", "-s", self.commit_signoff, |s| {
                        s.commit_signoff = !s.commit_signoff;
                    }))
                    .child(opt_pill(
                        "opt-noverify",
                        "--no-verify",
                        self.commit_no_verify,
                        |s| {
                            s.commit_no_verify = !s.commit_no_verify;
                        },
                    ))
                    .child(opt_pill(
                        "opt-coauthor",
                        "Co-auth",
                        self.show_co_author_input,
                        |s| {
                            s.show_co_author_input = !s.show_co_author_input;
                        },
                    ))
                    .child(
                        div()
                            .id("opt-review")
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .bg(if review_active {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(if review_active {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .text_size(px(10.5))
                            .text_color(if review_active {
                                palette.primary.gpui()
                            } else {
                                palette.muted.gpui()
                            })
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.confirm_before_commit = !this.confirm_before_commit;
                                    let val = this.confirm_before_commit;
                                    let _ =
                                        this.prefs_store.update(|p| p.confirm_before_commit = val);
                                    cx.notify();
                                }),
                            )
                            .child(format!("{} Review", if review_active { "✓" } else { "○" })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        div()
                            .id("sidebar-commit-btn")
                            .flex_1()
                            .h(px(25.0))
                            .rounded(px(5.0))
                            .bg(palette.primary.gpui())
                            .text_color(palette.primary_text.gpui())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.trigger_commit_preview(false, cx);
                                }),
                            )
                            .child(format!("{} (Ctrl+↵)", strings.commit_button)),
                    )
                    .child(
                        div()
                            .id("sidebar-commit-push-btn")
                            .w(px(26.0))
                            .h(px(25.0))
                            .rounded(px(5.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if locale == Locale::Tr {
                                        "Commit ve Push (Ctrl+Shift+↵)".to_string()
                                    } else {
                                        "Commit & Push (Ctrl+Shift+↵)".to_string()
                                    }
                                });
                                status_bar_commit_push
                                    .update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.trigger_commit_preview(true, cx);
                                }),
                            )
                            .child(render_ui_icon(UiIcon::ArrowUp, 12.0, palette.text.gpui())),
                    )
                    // 1-click Undo Last Commit safety net (`git reset --soft HEAD^`) inline
                    .child(
                        div()
                            .id("sidebar-undo-commit-btn")
                            .w(px(26.0))
                            .h(px(25.0))
                            .rounded(px(5.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if locale == Locale::Tr {
                                        "Son Commit'i Geri Al (git reset --soft HEAD^)".to_string()
                                    } else {
                                        "Undo Last Commit (git reset --soft HEAD^)".to_string()
                                    }
                                });
                                status_bar_undo
                                    .update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::UndoLastCommit, window, cx);
                                }),
                            )
                            .child(render_ui_icon(UiIcon::Undo, 12.0, palette.muted.gpui())),
                    ),
            );

        div()
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(mode_bar)
            .child(files_area)
            .child(composer_splitter)
            .child(composer)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_status_tree_node(
        &self,
        node: &StatusTreeNode,
        depth: usize,
        is_dark: bool,
        staging_mode: StagingMode,
        classic_section_staged: Option<bool>,
        row_counter: &mut usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let palette = active_palette();
        match node {
            StatusTreeNode::Directory {
                name,
                full_path,
                check_state,
                children,
            } => {
                let id_num = *row_counter;
                *row_counter += 1;
                let dir_path = full_path.clone();
                let dir_collapse_key = full_path.clone();
                let collapsed = self.collapsed_change_dirs.contains(full_path);
                let mut col = div().flex().flex_col().gap(px(1.0)).child(
                    div()
                        .id(("status-dir-node", id_num))
                        .pl(px(4.0 + (depth as f32) * 10.0))
                        .pr(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if !this.collapsed_change_dirs.remove(&dir_collapse_key) {
                                    this.collapsed_change_dirs.insert(dir_collapse_key.clone());
                                }
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .id(("status-dir-chk", id_num))
                                .w(px(14.0))
                                .h(px(14.0))
                                .rounded(px(3.0))
                                .border_1()
                                .border_color(palette.border_strong.gpui())
                                .bg(if *check_state == TriCheckState::Unchecked {
                                    palette.panel.gpui()
                                } else {
                                    palette.select_soft.gpui()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(palette.primary.gpui())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.toggle_directory_check(&dir_path, cx);
                                        cx.stop_propagation();
                                    }),
                                )
                                .child(check_state.symbol()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.muted.gpui())
                                .truncate()
                                .child(format!("{} {name}/", if collapsed { "▸" } else { "▾" })),
                        ),
                );
                if !collapsed {
                    for child in children {
                        col = col.child(self.render_status_tree_node(
                            child,
                            depth + 1,
                            is_dark,
                            staging_mode,
                            classic_section_staged,
                            row_counter,
                            cx,
                        ));
                    }
                }
                col.into_any_element()
            }
            StatusTreeNode::File { entry_index, .. } => self
                .render_change_file_row_for_section(
                    *entry_index,
                    depth,
                    is_dark,
                    staging_mode,
                    classic_section_staged,
                    row_counter,
                    cx,
                )
                .into_any_element(),
        }
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn render_change_file_row_for_section(
        &self,
        idx: usize,
        depth: usize,
        is_dark: bool,
        staging_mode: StagingMode,
        classic_section_staged: Option<bool>,
        row_counter: &mut usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let row_uid = *row_counter;
        *row_counter += 1;
        let palette = active_palette();
        let Some(file) = self.working_files.get(idx) else {
            return div().id(("sidebar-change-empty", row_uid));
        };
        let icon = icon_for_path(&file.path);
        let icon_color = ColorToken::rgb(icon.hex_for_theme(is_dark)).gpui();
        let status_color = match file.status {
            FileChangeStatus::Added => palette.success.gpui(),
            FileChangeStatus::Deleted | FileChangeStatus::Conflicted => palette.danger.gpui(),
            FileChangeStatus::Untracked => palette.warning.gpui(),
            FileChangeStatus::Modified
            | FileChangeStatus::Renamed
            | FileChangeStatus::Copied
            | FileChangeStatus::TypeChanged => palette.remote.gpui(),
        };
        let check_state = match (staging_mode, classic_section_staged) {
            (StagingMode::Unified, _) => {
                if self.unified_selection.is_selected(&file.path) {
                    TriCheckState::Checked
                } else {
                    TriCheckState::Unchecked
                }
            }
            (StagingMode::Classic, Some(true)) => TriCheckState::Checked,
            (StagingMode::Classic, Some(false)) => TriCheckState::Unchecked,
            (StagingMode::Classic, None) => match (file.staged, file.unstaged) {
                (true, false) => TriCheckState::Checked,
                (true, true) => TriCheckState::Partial,
                (false, _) => TriCheckState::Unchecked,
            },
        };
        let selected = self.selected_change_idx == idx
            && classic_section_staged.is_none_or(|s| s == self.viewing_staged_diff);
        let path_for_toggle = file.path.clone();
        let path_for_menu = file.path.clone();
        let is_staged_now = classic_section_staged.unwrap_or(file.staged);
        let has_ext = std::path::Path::new(&file.path).extension().is_some();

        let label = if depth > 0 {
            file.path
                .rsplit('/')
                .next()
                .unwrap_or(&file.path)
                .to_string()
        } else {
            file.path.clone()
        };

        div()
            .id(("sidebar-change-item", row_uid))
            .pl(px(5.0 + (depth as f32) * 10.0))
            .pr(px(5.0))
            .py(px(2.0))
            .rounded(px(4.0))
            .bg(if selected {
                palette.select_soft.gpui()
            } else {
                gpui::rgba(0x0000_0000)
            })
            .hover(|s| s.bg(palette.hover.gpui()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(5.0))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.select_working_change_side(idx, classic_section_staged, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    let x: f32 = ev.position.x.into();
                    let y: f32 = ev.position.y.into();
                    let loc = active_locale();
                    let mut items = vec![
                        ContextMenuItem::Action {
                            id: if is_staged_now {
                                CommandId::UnstageFile(path_for_menu.clone())
                            } else {
                                CommandId::StageFile(path_for_menu.clone())
                            },
                            label: if is_staged_now {
                                if loc == Locale::Tr {
                                    "Unstage Et".to_string()
                                } else {
                                    "Unstage File".to_string()
                                }
                            } else if loc == Locale::Tr {
                                "Stage Et".to_string()
                            } else {
                                "Stage File".to_string()
                            },
                            shortcut: None,
                            danger: false,
                        },
                        ContextMenuItem::Action {
                            id: CommandId::CommitOnlyFile(path_for_menu.clone()),
                            label: if loc == Locale::Tr {
                                "Sadece Bu Dosyayı Commit Et".to_string()
                            } else {
                                "Commit Only This File".to_string()
                            },
                            shortcut: None,
                            danger: false,
                        },
                        ContextMenuItem::Action {
                            id: CommandId::DiscardFileConfirm(path_for_menu.clone()),
                            label: if loc == Locale::Tr {
                                "Değişiklikleri Geri Al (Discard)...".to_string()
                            } else {
                                "Discard Changes...".to_string()
                            },
                            shortcut: None,
                            danger: true,
                        },
                        ContextMenuItem::Separator,
                        ContextMenuItem::Action {
                            id: CommandId::AddFileToGitignore {
                                path: path_for_menu.clone(),
                                by_extension: false,
                            },
                            label: if loc == Locale::Tr {
                                ".gitignore'a Ekle (Dosya)".to_string()
                            } else {
                                "Add File to .gitignore".to_string()
                            },
                            shortcut: None,
                            danger: false,
                        },
                    ];
                    if has_ext {
                        items.push(ContextMenuItem::Action {
                            id: CommandId::AddFileToGitignore {
                                path: path_for_menu.clone(),
                                by_extension: true,
                            },
                            label: if loc == Locale::Tr {
                                ".gitignore'a Ekle (Uzantı *.ext)".to_string()
                            } else {
                                "Add Extension (*.ext) to .gitignore".to_string()
                            },
                            shortcut: None,
                            danger: false,
                        });
                    }
                    items.extend([
                        ContextMenuItem::Separator,
                        ContextMenuItem::Action {
                            id: CommandId::ViewFileHistory(path_for_menu.clone()),
                            label: if loc == Locale::Tr {
                                "Dosya Geçmişini Gör".to_string()
                            } else {
                                "View File History".to_string()
                            },
                            shortcut: None,
                            danger: false,
                        },
                        ContextMenuItem::Action {
                            id: CommandId::ViewFileBlame(path_for_menu.clone()),
                            label: "Git Blame".to_string(),
                            shortcut: None,
                            danger: false,
                        },
                        ContextMenuItem::Action {
                            id: CommandId::OpenFileInEditor(path_for_menu.clone()),
                            label: if loc == Locale::Tr {
                                "Dosyayı Editörde Aç".to_string()
                            } else {
                                "Open in External Editor".to_string()
                            },
                            shortcut: None,
                            danger: false,
                        },
                        ContextMenuItem::Action {
                            id: CommandId::RevealFileInExplorer(path_for_menu.clone()),
                            label: if loc == Locale::Tr {
                                "Klasörde Göster".to_string()
                            } else {
                                "Reveal in File Manager".to_string()
                            },
                            shortcut: None,
                            danger: false,
                        },
                        ContextMenuItem::Action {
                            id: CommandId::CopyFilePath(path_for_menu.clone()),
                            label: if loc == Locale::Tr {
                                "Dosya Yolunu Kopyala".to_string()
                            } else {
                                "Copy File Path".to_string()
                            },
                            shortcut: None,
                            danger: false,
                        },
                    ]);
                    this.open_context_menu(x, y, items, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .id(("change-chk", row_uid))
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(palette.border_strong.gpui())
                            .bg(if check_state == TriCheckState::Unchecked {
                                palette.panel.gpui()
                            } else {
                                palette.select_soft.gpui()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(palette.primary.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    match classic_section_staged {
                                        Some(true) => this.execute_command(
                                            CommandId::UnstageFile(path_for_toggle.clone()),
                                            window,
                                            cx,
                                        ),
                                        Some(false) => this.execute_command(
                                            CommandId::StageFile(path_for_toggle.clone()),
                                            window,
                                            cx,
                                        ),
                                        None => this.toggle_file_check(&path_for_toggle, cx),
                                    }
                                    cx.stop_propagation();
                                }),
                            )
                            .child(check_state.symbol()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(crate::theme::active_code_font())
                            .text_color(icon_color)
                            .child(icon.badge),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .truncate()
                            .child(label),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .font_family(crate::theme::active_code_font())
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(status_color)
                    .child(file.status.badge()),
            )
    }
}
