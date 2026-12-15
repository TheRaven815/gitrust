//! Far-Left Activity Rail + Resizable Left Sidebar:
//! - Activity Rail: Git Workspace, Project Files, GitHub/PRs, Settings
//! - Top segmented tabs with adaptive counter pills (`Repos`, `Changes`, `Worktree`, `Stash`, `PRs`)
//! - Resizable & collapsible bottom **Branches & Tags** drawer (`HEAD`, `Favorites`, `Local`,
//!   `Remote`, `Tags`, `/` folder grouping, instant filter `TextField`)
//! - Fixed bottom strip: active `Upstream` (1-click connect when unbound) + last `Fetched` time.

#[cfg(feature = "gui")]
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "gui")]
use std::sync::Arc;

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
use crate::components::virtual_list::build_virtual_list;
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
    RefKind, SidebarTab,
};
#[cfg(feature = "gui")]
use crate::workspace::{CockpitWorkspace, DragTarget};

#[cfg(feature = "gui")]
enum BranchDrawerRow {
    SectionHeader {
        title: &'static str,
        count: usize,
    },
    FolderHeader {
        folder: String,
        count: usize,
        collapsed: bool,
    },
    Branch {
        branch_idx: usize,
        indented: bool,
    },
}

#[cfg(feature = "gui")]
enum ChangesRow {
    ClassicHeader {
        staged: bool,
        count: usize,
        open: bool,
    },
    Directory {
        name: String,
        full_path: String,
        depth: usize,
        check_state: TriCheckState,
        collapsed: bool,
    },
    File {
        entry_idx: usize,
        depth: usize,
        classic_section_staged: Option<bool>,
    },
}

#[cfg(feature = "gui")]
fn flatten_status_tree_nodes(
    nodes: &[StatusTreeNode],
    depth: usize,
    collapsed_dirs: &BTreeSet<String>,
    classic_section_staged: Option<bool>,
    out: &mut Vec<ChangesRow>,
) {
    for node in nodes {
        match node {
            StatusTreeNode::Directory {
                name,
                full_path,
                check_state,
                children,
            } => {
                let collapsed = collapsed_dirs.contains(full_path);
                out.push(ChangesRow::Directory {
                    name: name.clone(),
                    full_path: full_path.clone(),
                    depth,
                    check_state: *check_state,
                    collapsed,
                });
                if !collapsed {
                    flatten_status_tree_nodes(
                        children,
                        depth + 1,
                        collapsed_dirs,
                        classic_section_staged,
                        out,
                    );
                }
            }
            StatusTreeNode::File { entry_index, .. } => {
                out.push(ChangesRow::File {
                    entry_idx: *entry_index,
                    depth,
                    classic_section_staged,
                });
            }
        }
    }
}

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
                                    this.sidebar.tab = SidebarTab::Prs;
                                    this.center_tab = CenterTab::PrDiff;
                                    if this.pull_requests.is_empty() && !this.is_github_loading() {
                                        this.refresh_github_context(cx);
                                    }
                                }
                                ActivityRailTab::Git => {
                                    if this.sidebar.tab == SidebarTab::Prs {
                                        this.sidebar.tab = if this.changes.working_files.is_empty()
                                        {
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
        let dirty_count = self.changes.working_files.len();
        let wt_count = self
            .worktrees
            .detailed
            .len()
            .max(self.worktrees.items.len());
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

        let active_tab_title = match self.sidebar.tab {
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
            let active = self.sidebar.tab == tab;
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
                                    if this.sidebar.tab == SidebarTab::Prs {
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
            .when(
                !matches!(self.sidebar.tab, SidebarTab::Repos | SidebarTab::Worktrees),
                StatefulInteractiveElement::overflow_y_scroll,
            );

        match self.sidebar.tab {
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

                list = list.child(self.render_repository_board(cx));
            }
            SidebarTab::Changes => {
                list = list.child(self.render_changes_panel(is_dark, &strings, cx));
            }
            SidebarTab::Worktrees => {
                list = list.child(self.render_worktree_board(cx));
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
        let query = self.sidebar.branch_filter_input.read(cx).text().to_string();

        let filtered: Vec<(usize, &BranchEntry)> = self
            .branches
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                if self.sidebar.branches_favorites_only && !b.favorite {
                    return false;
                }
                if !self.sidebar.branches_show_tags && b.kind == RefKind::Tag {
                    return false;
                }
                fuzzy_match(&query, &b.name).is_some()
            })
            .collect();

        let favorites: Vec<(usize, &BranchEntry)> = filtered
            .iter()
            .copied()
            .filter(|(_, b)| b.favorite)
            .collect();
        let heads: Vec<(usize, &BranchEntry)> = filtered
            .iter()
            .copied()
            .filter(|(_, b)| b.kind == RefKind::Head)
            .collect();
        let locals: Vec<(usize, &BranchEntry)> = filtered
            .iter()
            .copied()
            .filter(|(_, b)| b.kind == RefKind::Local)
            .collect();
        let remotes: Vec<(usize, &BranchEntry)> = filtered
            .iter()
            .copied()
            .filter(|(_, b)| b.kind == RefKind::Remote)
            .collect();
        let tags: Vec<(usize, &BranchEntry)> = filtered
            .iter()
            .copied()
            .filter(|(_, b)| b.kind == RefKind::Tag)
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
            let scroll_list = if filtered.is_empty() {
                let active_lang = active_locale();
                div()
                    .id(if detached {
                        "branches-scroll-detached"
                    } else {
                        "branches-scroll-docked"
                    })
                    .flex_1()
                    .min_h_0()
                    .w_full()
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
                    })
                    .into_any_element()
            } else {
                let mut rows = Vec::with_capacity(filtered.len() + 16);
                self.push_branch_section_rows(strings.section_favorites, &favorites, &mut rows);
                self.push_branch_section_rows(strings.section_head, &heads, &mut rows);
                self.push_branch_section_rows(strings.section_local, &locals, &mut rows);
                self.push_branch_section_rows(strings.section_remote, &remotes, &mut rows);
                self.push_branch_section_rows(strings.section_tags, &tags, &mut rows);
                let row_count = rows.len();
                let rows_arc = Arc::new(rows);
                let list_state = if detached {
                    &self.sidebar.branches_detached_list_state
                } else {
                    &self.sidebar.branches_docked_list_state
                };
                div()
                    .id(if detached {
                        "branches-scroll-detached"
                    } else {
                        "branches-scroll-docked"
                    })
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(build_virtual_list(
                        if detached {
                            "branches-vlist-detached"
                        } else {
                            "branches-vlist-docked"
                        },
                        row_count,
                        list_state,
                        cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                            let mut items = Vec::with_capacity(range.len());
                            for row_idx in range {
                                let Some(row) = rows_arc.get(row_idx) else {
                                    continue;
                                };
                                items.push(
                                    this.render_branch_drawer_row(row_idx, row, detached, cx),
                                );
                            }
                            items
                        }),
                    ))
                    .into_any_element()
            };

            let is_tr = active_locale() == Locale::Tr;
            let fav_only = self.sidebar.branches_favorites_only;
            let show_tags = self.sidebar.branches_show_tags;
            let group_slash = self.sidebar.branches_group_by_slash;
            let click_filters = self.sidebar.branches_click_filters_log;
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
                                this.sidebar.branches_favorites_only =
                                    !this.sidebar.branches_favorites_only;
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
                                this.sidebar.branches_show_tags = !this.sidebar.branches_show_tags;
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
                                this.sidebar.branches_group_by_slash =
                                    !this.sidebar.branches_group_by_slash;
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
                                this.sidebar.branches_click_filters_log =
                                    !this.sidebar.branches_click_filters_log;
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
                .child(self.sidebar.branch_filter_input.clone())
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

    fn push_branch_section_rows(
        &self,
        title: &'static str,
        entries: &[(usize, &BranchEntry)],
        out: &mut Vec<BranchDrawerRow>,
    ) {
        if entries.is_empty() {
            return;
        }
        out.push(BranchDrawerRow::SectionHeader {
            title,
            count: entries.len(),
        });
        if !self.sidebar.branches_group_by_slash {
            for &(branch_idx, _) in entries {
                out.push(BranchDrawerRow::Branch {
                    branch_idx,
                    indented: false,
                });
            }
            return;
        }

        let mut root_items: Vec<usize> = Vec::new();
        let mut folders: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for &(branch_idx, entry) in entries {
            match entry.split_folder() {
                (Some(folder), _) => folders
                    .entry(folder.to_string())
                    .or_default()
                    .push(branch_idx),
                (None, _) => root_items.push(branch_idx),
            }
        }
        for branch_idx in root_items {
            out.push(BranchDrawerRow::Branch {
                branch_idx,
                indented: false,
            });
        }
        for (folder, items) in folders {
            let collapsed = self.sidebar.collapsed_branch_folders.contains(&folder);
            out.push(BranchDrawerRow::FolderHeader {
                folder,
                count: items.len(),
                collapsed,
            });
            if !collapsed {
                for branch_idx in items {
                    out.push(BranchDrawerRow::Branch {
                        branch_idx,
                        indented: true,
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn render_branch_drawer_row(
        &self,
        row_idx: usize,
        row: &BranchDrawerRow,
        detached: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let palette = active_palette();
        let id_prefix: &'static str = if detached { "br-det" } else { "br-doc" };
        match row {
            BranchDrawerRow::SectionHeader { title, count } => div()
                .w_full()
                .h(px(22.0))
                .px(px(4.0))
                .flex()
                .items_end()
                .pb(px(2.0))
                .text_size(px(10.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(palette.subtle.gpui())
                .child(format!("{title} ({count})"))
                .into_any_element(),
            BranchDrawerRow::FolderHeader {
                folder,
                count,
                collapsed,
            } => {
                let folder_key = folder.clone();
                let is_collapsed = *collapsed;
                div()
                    .w_full()
                    .h(px(22.0))
                    .pb(px(1.0))
                    .child(
                        div()
                            .id((id_prefix, row_idx * 2))
                            .w_full()
                            .h_full()
                            .px(px(6.0))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if !this.sidebar.collapsed_branch_folders.remove(&folder_key) {
                                        this.sidebar
                                            .collapsed_branch_folders
                                            .insert(folder_key.clone());
                                    }
                                    cx.notify();
                                }),
                            )
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(render_ui_icon(
                                if is_collapsed {
                                    UiIcon::ChevronRight
                                } else {
                                    UiIcon::ChevronDown
                                },
                                10.0,
                                palette.muted.gpui(),
                            ))
                            .child(format!("{folder}/ ({count})")),
                    )
                    .into_any_element()
            }
            BranchDrawerRow::Branch {
                branch_idx,
                indented,
            } => {
                let Some(branch) = self.branches.get(*branch_idx) else {
                    return div().w_full().h(px(22.0)).into_any_element();
                };
                let branch_name = branch.name.clone();
                let branch_name_star = branch.name.clone();
                let (_, leaf) = branch.split_folder();
                let indent = if *indented { 12.0 } else { 5.0 };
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
                div()
                    .w_full()
                    .h(px(22.0))
                    .pb(px(1.0))
                    .child(
                        div()
                            .id((id_prefix, row_idx * 2))
                            .w_full()
                            .h_full()
                            .pl(px(indent))
                            .pr(px(5.0))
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
                                    if this.sidebar.branches_click_filters_log {
                                        this.center_tab = CenterTab::Log;
                                        this.execute_command(
                                            CommandId::SetHistoryScope(
                                                gitrust_core::HistoryScope::Ref(
                                                    branch_name.clone(),
                                                ),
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
                                            enabled: true,
                                            subtitle: None,
                                            checked: None,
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
                                            enabled: true,
                                            subtitle: None,
                                            checked: None,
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
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
                                            });
                                            if b_behind > 0 && b_upstream.is_some() && !b_gone {
                                                items.push(ContextMenuItem::Action {
                                                    id: CommandId::FastForwardBranchInPlace(
                                                        bname.clone(),
                                                    ),
                                                    label: if loc == Locale::Tr {
                                                        "Checkout Olmadan Fast-Forward Pull"
                                                            .to_string()
                                                    } else {
                                                        "Fast-Forward Pull (No Checkout)"
                                                            .to_string()
                                                    },
                                                    shortcut: None,
                                                    danger: false,
                                                    enabled: true,
                                                    subtitle: None,
                                                    checked: None,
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
                                                    enabled: true,
                                                    subtitle: None,
                                                    checked: None,
                                                });
                                            }
                                        } else if bkind == RefKind::Remote {
                                            match &matching_local_menu {
                                                Some((local, false)) => {
                                                    items.push(ContextMenuItem::Action {
                                                        id: CommandId::CheckoutBranch(
                                                            local.clone(),
                                                        ),
                                                        label: if loc == Locale::Tr {
                                                            format!("Yerel '{local}' Dalına Geç")
                                                        } else {
                                                            format!("Switch to Local '{local}'")
                                                        },
                                                        shortcut: None,
                                                        danger: false,
                                                        enabled: true,
                                                        subtitle: None,
                                                        checked: None,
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
                                                        enabled: true,
                                                        subtitle: None,
                                                        checked: None,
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
                                                        format!(
                                                            "Upstream Bağlantısını Kaldır ({up})"
                                                        )
                                                    } else {
                                                        format!("Unset Upstream ({up})")
                                                    },
                                                    shortcut: None,
                                                    danger: false,
                                                    enabled: true,
                                                    subtitle: None,
                                                    checked: None,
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
                                                    enabled: true,
                                                    subtitle: None,
                                                    checked: None,
                                                });
                                            }
                                        }
                                        if bkind != RefKind::Head {
                                            items.push(ContextMenuItem::Action {
                                                id: CommandId::OpenMergeDialog(Some(bname.clone())),
                                                label: if loc == Locale::Tr {
                                                    "Aktif Branch'e Birleştir (Merge)..."
                                                        .to_string()
                                                } else {
                                                    "Merge into Current Branch...".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
                                            });
                                            items.push(ContextMenuItem::Action {
                                                id: CommandId::OpenStandardRebaseDialog(
                                                    bname.clone(),
                                                ),
                                                label: if loc == Locale::Tr {
                                                    "Aktif Branch'i Bunun Üzerine Rebase Et..."
                                                        .to_string()
                                                } else {
                                                    "Rebase Current Branch onto Here...".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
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
                                                    enabled: true,
                                                    subtitle: None,
                                                    checked: None,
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
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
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
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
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
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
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
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
                                            });
                                            items.push(ContextMenuItem::Action {
                                                id: CommandId::DeleteBranchForceConfirm(
                                                    bname.clone(),
                                                ),
                                                label: if loc == Locale::Tr {
                                                    "Branch'i Zorla Sil (-D)...".to_string()
                                                } else {
                                                    "Force Delete Branch (-D)...".to_string()
                                                },
                                                shortcut: None,
                                                danger: true,
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
                                            });
                                        } else if bkind == RefKind::Remote {
                                            items.push(ContextMenuItem::Separator);
                                            items.push(ContextMenuItem::Action {
                                                id: CommandId::DeleteRemoteBranchConfirm(
                                                    bname.clone(),
                                                ),
                                                label: if loc == Locale::Tr {
                                                    "Uzak Branch'i Sunucudan Sil...".to_string()
                                                } else {
                                                    "Delete Remote Branch...".to_string()
                                                },
                                                shortcut: None,
                                                danger: true,
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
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
                                    .id((id_prefix, row_idx * 2 + 1))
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
                    )
                    .into_any_element()
            }
        }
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
        let staging_mode = self.changes.staging_mode;
        let list_layout = self.changes.changes_layout;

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
                                    this.changes.staging_mode = StagingMode::Unified;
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
                                    this.changes.staging_mode = StagingMode::Classic;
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
                        let any_collapsed = !self.changes.collapsed_change_dirs.is_empty();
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
                                            this.changes.collapsed_change_dirs.clear();
                                        } else {
                                            for entry in &this.changes.status_entries {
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
                                                    this.changes
                                                        .collapsed_change_dirs
                                                        .insert(acc.clone());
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
                                    this.changes.changes_layout = match this.changes.changes_layout
                                    {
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

        let files_area = if self.changes.working_files.is_empty() {
            div()
                .id("changes-files-scroll")
                .flex_1()
                .min_h_0()
                .p(px(10.0))
                .text_xs()
                .text_color(palette.subtle.gpui())
                .child(if locale == Locale::Tr {
                    "Çalışma ağacı temiz — bekleyen değişiklik yok."
                } else {
                    "Working tree clean — no local changes."
                })
        } else {
            let mut rows = Vec::with_capacity(self.changes.working_files.len() + 8);
            if staging_mode == StagingMode::Classic {
                let staged_indices: Vec<(usize, &gitrust_core::StatusEntry)> = self
                    .changes
                    .status_entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.has_staged())
                    .collect();
                let unstaged_indices: Vec<(usize, &gitrust_core::StatusEntry)> = self
                    .changes
                    .status_entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.has_unstaged() || e.is_untracked)
                    .collect();

                rows.push(ChangesRow::ClassicHeader {
                    staged: true,
                    count: staged_indices.len(),
                    open: self.changes.classic_staged_open,
                });
                if self.changes.classic_staged_open {
                    if list_layout == ChangesListLayout::Tree && !staged_indices.is_empty() {
                        let tree = build_filtered_compacted_status_tree(&staged_indices, |_| {
                            TriCheckState::Checked
                        });
                        flatten_status_tree_nodes(
                            &tree,
                            0,
                            &self.changes.collapsed_change_dirs,
                            Some(true),
                            &mut rows,
                        );
                    } else {
                        for (idx, _) in &staged_indices {
                            rows.push(ChangesRow::File {
                                entry_idx: *idx,
                                depth: 0,
                                classic_section_staged: Some(true),
                            });
                        }
                    }
                }

                rows.push(ChangesRow::ClassicHeader {
                    staged: false,
                    count: unstaged_indices.len(),
                    open: self.changes.classic_unstaged_open,
                });
                if self.changes.classic_unstaged_open {
                    if list_layout == ChangesListLayout::Tree && !unstaged_indices.is_empty() {
                        let tree = build_filtered_compacted_status_tree(&unstaged_indices, |_| {
                            TriCheckState::Unchecked
                        });
                        flatten_status_tree_nodes(
                            &tree,
                            0,
                            &self.changes.collapsed_change_dirs,
                            Some(false),
                            &mut rows,
                        );
                    } else {
                        for (idx, _) in &unstaged_indices {
                            rows.push(ChangesRow::File {
                                entry_idx: *idx,
                                depth: 0,
                                classic_section_staged: Some(false),
                            });
                        }
                    }
                }
            } else if list_layout == ChangesListLayout::Tree
                && !self.changes.status_entries.is_empty()
            {
                let unified_sel = &self.changes.unified_selection;
                let tree =
                    compact_status_tree(build_status_tree(&self.changes.status_entries, |entry| {
                        if unified_sel.is_selected(&entry.path) {
                            TriCheckState::Checked
                        } else {
                            TriCheckState::Unchecked
                        }
                    }));
                flatten_status_tree_nodes(
                    &tree,
                    0,
                    &self.changes.collapsed_change_dirs,
                    None,
                    &mut rows,
                );
            } else {
                for idx in 0..self.changes.working_files.len() {
                    rows.push(ChangesRow::File {
                        entry_idx: idx,
                        depth: 0,
                        classic_section_staged: None,
                    });
                }
            }

            let row_count = rows.len();
            let rows_arc = Arc::new(rows);
            div()
                .id("changes-files-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(build_virtual_list(
                    "changes-files-vlist",
                    row_count,
                    &self.changes.files_list_state,
                    cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                        let mut items = Vec::with_capacity(range.len());
                        for row_idx in range {
                            let Some(row) = rows_arc.get(row_idx) else {
                                continue;
                            };
                            items.push(this.render_changes_row(
                                row_idx,
                                row,
                                is_dark,
                                staging_mode,
                                locale,
                                cx,
                            ));
                        }
                        items
                    }),
                ))
        };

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
            let show_menu = self.changes.show_recent_messages_menu;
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
                            this.changes.show_recent_messages_menu =
                                !this.changes.show_recent_messages_menu;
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
                                    this.changes.show_recent_messages_menu = false;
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
        let amend_active = self.changes.commit_amend;
        let review_active = self.changes.confirm_before_commit;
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
            .when(self.changes.show_co_author_input, |el| {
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
                                    this.changes.commit_amend = !this.changes.commit_amend;
                                    if this.changes.commit_amend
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
                    .child(opt_pill(
                        "opt-signoff",
                        "-s",
                        self.changes.commit_signoff,
                        |s| {
                            s.changes.commit_signoff = !s.changes.commit_signoff;
                        },
                    ))
                    .child(opt_pill(
                        "opt-noverify",
                        "--no-verify",
                        self.changes.commit_no_verify,
                        |s| {
                            s.changes.commit_no_verify = !s.changes.commit_no_verify;
                        },
                    ))
                    .child(opt_pill(
                        "opt-coauthor",
                        "Co-auth",
                        self.changes.show_co_author_input,
                        |s| {
                            s.changes.show_co_author_input = !s.changes.show_co_author_input;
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
                                    this.changes.confirm_before_commit =
                                        !this.changes.confirm_before_commit;
                                    let val = this.changes.confirm_before_commit;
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

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn render_changes_row(
        &self,
        row_uid: usize,
        row: &ChangesRow,
        is_dark: bool,
        staging_mode: StagingMode,
        locale: Locale,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let palette = active_palette();
        match row {
            ChangesRow::ClassicHeader {
                staged,
                count,
                open,
            } => {
                let is_staged = *staged;
                let is_open = *open;
                let item_count = *count;
                div()
                    .w_full()
                    .h(px(24.0))
                    .pb(px(2.0))
                    .child(
                        div()
                            .id(if is_staged {
                                "classic-staged-hdr"
                            } else {
                                "classic-unstaged-hdr"
                            })
                            .w_full()
                            .h_full()
                            .px(px(5.0))
                            .rounded(px(4.0))
                            .bg(palette.chrome.gpui())
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if is_staged {
                                        this.changes.classic_staged_open =
                                            !this.changes.classic_staged_open;
                                    } else {
                                        this.changes.classic_unstaged_open =
                                            !this.changes.classic_unstaged_open;
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if is_staged {
                                        palette.success.gpui()
                                    } else {
                                        palette.warning.gpui()
                                    })
                                    .child(format!(
                                        "{} {} ({})",
                                        if is_open { "▾" } else { "▸" },
                                        if is_staged {
                                            if locale == Locale::Tr {
                                                "Hazırlananlar (Staged)"
                                            } else {
                                                "Staged Changes"
                                            }
                                        } else if locale == Locale::Tr {
                                            "Değiştirilenler (Unstaged)"
                                        } else {
                                            "Unstaged Changes"
                                        },
                                        item_count
                                    )),
                            )
                            .when(item_count > 0, |el| {
                                el.child(
                                    div()
                                        .id(if is_staged {
                                            "classic-unstage-all-btn"
                                        } else {
                                            "classic-stage-all-btn"
                                        })
                                        .px(px(5.0))
                                        .py(px(0.5))
                                        .rounded(px(3.0))
                                        .bg(palette.card.gpui())
                                        .border_1()
                                        .border_color(palette.border.gpui())
                                        .text_size(px(10.0))
                                        .text_color(if is_staged {
                                            palette.muted.gpui()
                                        } else {
                                            palette.primary.gpui()
                                        })
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                let cmd = if is_staged {
                                                    CommandId::UnstageAllStaged
                                                } else {
                                                    CommandId::StageAllUnstaged
                                                };
                                                this.execute_command(cmd, window, cx);
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child(if is_staged {
                                            if locale == Locale::Tr {
                                                "− Tümünü Kaldır"
                                            } else {
                                                "− Unstage All"
                                            }
                                        } else if locale == Locale::Tr {
                                            "+ Tümünü Stage Et"
                                        } else {
                                            "+ Stage All"
                                        }),
                                )
                            }),
                    )
                    .into_any_element()
            }
            ChangesRow::Directory {
                name,
                full_path,
                depth,
                check_state,
                collapsed,
            } => {
                let dir_path = full_path.clone();
                let dir_collapse_key = full_path.clone();
                let is_collapsed = *collapsed;
                div()
                    .w_full()
                    .h(px(24.0))
                    .pb(px(2.0))
                    .child(
                        div()
                            .id(("status-dir-node", row_uid))
                            .w_full()
                            .h_full()
                            .pl(px(4.0 + (*depth as f32) * 10.0))
                            .pr(px(6.0))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if !this.changes.collapsed_change_dirs.remove(&dir_collapse_key)
                                    {
                                        this.changes
                                            .collapsed_change_dirs
                                            .insert(dir_collapse_key.clone());
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .id(("status-dir-chk", row_uid))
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
                                    .child(format!(
                                        "{} {name}/",
                                        if is_collapsed { "▸" } else { "▾" }
                                    )),
                            ),
                    )
                    .into_any_element()
            }
            ChangesRow::File {
                entry_idx,
                depth,
                classic_section_staged,
            } => div()
                .w_full()
                .h(px(24.0))
                .pb(px(2.0))
                .child(self.render_change_file_row_for_section(
                    *entry_idx,
                    *depth,
                    is_dark,
                    staging_mode,
                    *classic_section_staged,
                    row_uid,
                    cx,
                ))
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
        row_uid: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let Some(file) = self.changes.working_files.get(idx) else {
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
                if self.changes.unified_selection.is_selected(&file.path) {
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
        let selected = self.changes.selected_change_idx == idx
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
            .w_full()
            .h_full()
            .pl(px(5.0 + (depth as f32) * 10.0))
            .pr(px(5.0))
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
                            enabled: true,
                            subtitle: None,
                            checked: None,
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
                            enabled: true,
                            subtitle: None,
                            checked: None,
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
                            enabled: true,
                            subtitle: None,
                            checked: None,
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
                            enabled: true,
                            subtitle: None,
                            checked: None,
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
                            enabled: true,
                            subtitle: None,
                            checked: None,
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
                            enabled: true,
                            subtitle: None,
                            checked: None,
                        },
                        ContextMenuItem::Action {
                            id: CommandId::ViewFileBlame(path_for_menu.clone()),
                            label: "Git Blame".to_string(),
                            shortcut: None,
                            danger: false,
                            enabled: true,
                            subtitle: None,
                            checked: None,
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
                            enabled: true,
                            subtitle: None,
                            checked: None,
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
                            enabled: true,
                            subtitle: None,
                            checked: None,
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
                            enabled: true,
                            subtitle: None,
                            checked: None,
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
