//! Center Tabbed Workspace:
//! - Tab strip: `Log · <branch>`, `Changes`, `Commit Diff`, `File Viewer`, `Stash Diff`, `PR Diff`
//! - Virtualized `uniform_list` commit history with 8-color branch lane dots, author avatars, and
//!   ref pills
//! - Live Settings panel (Theme `System`/`Dark`/`Light`, Language `Auto`/`TR`/`EN`, UI Scale
//!   `90%–130%`, Monospace Typography controls connected to `PreferencesStore`).

#[cfg(feature = "gui")]
use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    ScrollEvent, StatefulInteractiveElement, Styled, Window, div, point, prelude::FluentBuilder,
    px,
};

#[cfg(feature = "gui")]
use gitrust_core::{Locale, active_locale};

#[cfg(feature = "gui")]
use crate::a11y::FocusZone;
#[cfg(feature = "gui")]
use crate::components::overlays::{CommandId, ContextMenuItem};
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_app_logo, render_ui_icon};
#[cfg(feature = "gui")]
use crate::strings::UiStrings;
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::{ActivityRailTab, CenterTab, EffectiveLayout, InspectorDock};

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    pub(super) fn render_center_workspace(
        &mut self,
        effective: EffectiveLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();

        if self.rail_tab == ActivityRailTab::Settings {
            self.ensure_external_tools_scanned(cx);
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(palette.panel.gpui())
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(self.settings_view.clone());
        }

        if self.repos.is_empty() && self.center_tab != CenterTab::PrDiff {
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(palette.panel.gpui())
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(Self::render_empty_workspace_welcome(cx));
        }

        let tab_bar = self.render_center_tab_strip(cx);
        let detached_branches =
            if effective.show_detached_branches && self.center_tab == CenterTab::Log {
                Some(self.render_branches_drawer(true, window, cx))
            } else {
                None
            };

        let main_pane = match self.center_tab {
            CenterTab::Log => self.render_history_log_view(window, cx).into_any_element(),
            CenterTab::Changes => self.render_diff_workspace(false, cx).into_any_element(),
            CenterTab::CommitDiff => self.render_diff_workspace(true, cx).into_any_element(),
            CenterTab::FileViewer => self.render_project_files_editor_view(cx).into_any_element(),
            CenterTab::StashDiff => self
                .render_stash_and_shelf_center_view(cx)
                .into_any_element(),
            CenterTab::PrDiff => self.render_pr_center_workspace(cx).into_any_element(),
            CenterTab::Conflicts => self.render_conflict_resolver_view(cx).into_any_element(),
            CenterTab::FileHistory => self
                .render_file_history_and_blame_view(cx)
                .into_any_element(),
            CenterTab::Compare => self.render_compare_revisions_view(cx).into_any_element(),
            CenterTab::RepoManage => self.render_repo_manage_view(cx).into_any_element(),
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(palette.panel.gpui())
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(tab_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .when_some(detached_branches, ParentElement::child)
                    .child(main_pane),
            )
    }

    /// Returns the ordered list of center tabs currently visible in the inline center tab strip.
    /// Shared by [`render_center_tab_strip`] and [`select_center_tab`] so `scroll_to_item` indices
    /// never exceed the rendered tab count.
    pub(crate) fn visible_center_tabs(&self) -> Vec<CenterTab> {
        let conflict_badge = self
            .in_progress_op
            .as_ref()
            .map_or(0, |op| op.conflicted_files.len());
        let has_stashes = !self.real_stashes.is_empty() || !self.shelves.is_empty();
        [
            CenterTab::Log,
            CenterTab::Changes,
            CenterTab::CommitDiff,
            CenterTab::FileViewer,
            CenterTab::StashDiff,
            CenterTab::PrDiff,
            CenterTab::Conflicts,
            CenterTab::FileHistory,
            CenterTab::Compare,
            CenterTab::RepoManage,
        ]
        .into_iter()
        .filter(|tab| {
            self.center_tab == *tab
                || matches!(
                    tab,
                    CenterTab::Log
                        | CenterTab::Changes
                        | CenterTab::CommitDiff
                        | CenterTab::FileViewer
                        | CenterTab::PrDiff
                )
                || (*tab == CenterTab::StashDiff && has_stashes)
                || (*tab == CenterTab::Conflicts && conflict_badge > 0)
        })
        .collect()
    }

    #[allow(clippy::too_many_lines)]
    fn render_center_tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());
        let branch = self
            .active_repo()
            .map_or("All", |r| r.active_branch.as_str());

        let is_tr = active_locale() == Locale::Tr;
        let conflict_badge = self
            .in_progress_op
            .as_ref()
            .map_or(0, |op| op.conflicted_files.len());
        let conflicts_label = if conflict_badge > 0 {
            format!(
                "{} ({conflict_badge})",
                if is_tr { "Çakışmalar" } else { "Conflicts" }
            )
        } else {
            (if is_tr { "Çakışmalar" } else { "Conflicts" }).to_string()
        };

        let all_tabs = vec![
            (
                CenterTab::Log,
                format!("{} · {branch}", strings.center_tab_log),
            ),
            (CenterTab::Changes, strings.center_tab_changes.to_string()),
            (
                CenterTab::CommitDiff,
                strings.center_tab_commit_diff.to_string(),
            ),
            (
                CenterTab::FileViewer,
                (if is_tr { "Dosyalar" } else { "Files" }).to_string(),
            ),
            (
                CenterTab::StashDiff,
                strings.center_tab_stash_diff.to_string(),
            ),
            (CenterTab::PrDiff, "PR / GitHub".to_string()),
            (CenterTab::Conflicts, conflicts_label),
            (
                CenterTab::FileHistory,
                (if is_tr {
                    "Dosya / Blame"
                } else {
                    "File / Blame"
                })
                .to_string(),
            ),
            (
                CenterTab::Compare,
                (if is_tr { "Karşılaştır" } else { "Compare" }).to_string(),
            ),
            (
                CenterTab::RepoManage,
                (if is_tr { "Depo / LFS" } else { "Repo / LFS" }).to_string(),
            ),
        ];

        // Keep the inline tab strip clean and unclipped: always show the core workflow tabs,
        // plus contextual tabs whenever they are active or have active items (conflicts/stashes).
        // Every tab remains 1-click reachable in the `Diğer ▾` / `More ▾` dropdown menu.
        let visible_set = self.visible_center_tabs();
        let visible_tabs: Vec<(CenterTab, String)> = all_tabs
            .iter()
            .filter(|(tab, _)| visible_set.contains(tab))
            .cloned()
            .collect();

        let mut bar = div()
            .w_full()
            .h(px(28.0))
            .px(px(6.0))
            .bg(palette.sidebar_bg.gpui())
            .border_b_1()
            .border_color(
                if self.focus_order.is_ring_active(FocusZone::CenterTabStrip) {
                    palette.focus_ring.gpui()
                } else {
                    palette.border.gpui()
                },
            )
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .overflow_hidden();

        let tab_scroll = self.center_tab_scroll.clone();
        let mut tab_group = div()
            .id("center-tab-scroll")
            .track_scroll(&self.center_tab_scroll)
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(2.0))
            .overflow_x_scroll()
            .on_scroll(cx.listener(move |_this, ev: &ScrollEvent, _window, cx| {
                let delta = ev.delta.pixel_delta(px(28.0));
                let dx: f32 = delta.x.into();
                let dy: f32 = delta.y.into();
                let step = if dx.abs() > 0.1 { dx } else { dy };
                if step.abs() > 0.1 {
                    let cur = tab_scroll.offset();
                    let max_x: f32 = tab_scroll.max_offset().x.into();
                    let cur_x: f32 = cur.x.into();
                    let next_x = (cur_x + step).clamp(-max_x.max(0.0), 0.0);
                    tab_scroll.set_offset(point(px(next_x), cur.y));
                    cx.notify();
                }
            }));
        let menu_tabs = all_tabs;
        for (idx, (tab, label)) in visible_tabs.into_iter().enumerate() {
            let active = self.center_tab == tab;
            tab_group = tab_group.child(
                div()
                    .id(("center-tab", idx))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .px(px(8.0))
                    .h(px(22.0))
                    .rounded(px(4.0))
                    .bg(if active {
                        palette.panel.gpui()
                    } else {
                        gpui::rgba(0x0000_0000)
                    })
                    .border_1()
                    .border_color(if active {
                        palette.border_strong.gpui()
                    } else {
                        gpui::rgba(0x0000_0000)
                    })
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .text_xs()
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .text_color(if active {
                        palette.text.gpui()
                    } else {
                        palette.muted.gpui()
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_center_tab(tab, cx);
                        }),
                    )
                    .child(label),
            );
        }

        let status_bar_tabs = self.status_bar.clone();
        let status_bar_sidebar = self.status_bar.clone();
        let status_bar_detach = self.status_bar.clone();
        let locale = active_locale();
        let active_center_tab = self.center_tab;
        let controls = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0()
            .pl(px(6.0))
            .border_l_1()
            .border_color(palette.border.gpui())
            .child(
                div()
                    .id("center-tabs-overflow-menu")
                    .px(px(7.0))
                    .h(px(22.0))
                    .rounded(px(4.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(11.0))
                    .text_color(palette.muted.gpui())
                    .cursor_pointer()
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| {
                            if locale == Locale::Tr {
                                "Tüm sekmeler (Stash, Çakışmalar, Dosya/Blame, Karşılaştır, Depo/LFS)"
                                    .to_string()
                            } else {
                                "All workspace tabs (Stash, Conflicts, File/Blame, Compare, Repo/LFS)"
                                    .to_string()
                            }
                        });
                        status_bar_tabs.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                            let x: f32 = ev.position.x.into();
                            let y: f32 = ev.position.y.into();
                            let mut items = vec![ContextMenuItem::Header(if locale == Locale::Tr {
                                "TÜM SEKMELER".to_string()
                            } else {
                                "ALL TABS".to_string()
                            })];
                            items.extend(menu_tabs.iter().map(|(tab, label)| {
                                ContextMenuItem::checked_action(
                                    CommandId::SelectCenterTab(*tab),
                                    label.clone(),
                                    *tab == active_center_tab,
                                )
                            }));
                            this.open_context_menu((x - 180.0).max(12.0), y + 12.0, items, cx);
                        }),
                    )
                    .child(if locale == Locale::Tr {
                        "Diğer"
                    } else {
                        "More"
                    })
                    .child(render_ui_icon(
                        UiIcon::ChevronDown,
                        11.0,
                        palette.muted.gpui(),
                    )),
            )
            .child(
                div()
                    .id("center-toggle-sidebar")
                    .w(px(22.0))
                    .h(px(22.0))
                    .rounded(px(4.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_hover(move |hovered, _, cx| {
                        let sc = crate::keymap::format_keystroke_for_platform("secondary-\\");
                        let hint = hovered
                            .then(|| format!("{} ({sc})", strings.toggle_sidebar_hint));
                        status_bar_sidebar.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                            this.layout.sidebar_visible = !this.layout.sidebar_visible;
                            this.persist_layout_preferences();
                            cx.notify();
                        }),
                    )
                    .child(render_ui_icon(
                        UiIcon::SidebarToggle,
                        13.0,
                        palette.muted.gpui(),
                    )),
            )
            .child(
                div()
                    .id("center-toggle-detached-branches")
                    .w(px(22.0))
                    .h(px(22.0))
                    .rounded(px(4.0))
                    .bg(if self.layout.branches_detached_in_log {
                        palette.select_soft.gpui()
                    } else {
                        palette.card.gpui()
                    })
                    .border_1()
                    .border_color(if self.layout.branches_detached_in_log {
                        palette.active_border.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_hover(move |hovered, _, cx| {
                        let sc = crate::keymap::format_keystroke_for_platform("secondary-b");
                        let hint = hovered
                            .then(|| format!("{} ({sc})", strings.detach_branches_hint));
                        status_bar_detach.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                            this.layout.branches_detached_in_log =
                                !this.layout.branches_detached_in_log;
                            this.persist_layout_preferences();
                            cx.notify();
                        }),
                    )
                    .child(render_ui_icon(
                        UiIcon::GitBranch,
                        13.0,
                        if self.layout.branches_detached_in_log {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        },
                    )),
            )
            .when(
                self.layout.inspector_dock == InspectorDock::Hidden
                    && matches!(
                        self.center_tab,
                        CenterTab::Log | CenterTab::CommitDiff | CenterTab::FileHistory
                    ),
                |el| {
                    el.child(
                        div()
                            .id("center-show-inspector")
                            .px(px(6.0))
                            .h(px(22.0))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                    this.layout.inspector_dock = InspectorDock::Right;
                                    this.persist_layout_preferences();
                                    cx.notify();
                                }),
                            )
                            .child(strings.inspector_title),
                    )
                },
            );

        bar = bar.child(tab_group).child(controls);
        bar
    }

    #[allow(clippy::too_many_lines)]
    fn render_empty_workspace_welcome(cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = active_palette();
        let locale = active_locale();
        let action_btn = |id: &'static str, label: &'static str, cmd: CommandId, primary: bool| {
            div()
                .id(id)
                .px(px(10.0))
                .h(px(28.0))
                .rounded(px(5.0))
                .bg(if primary {
                    palette.primary.gpui()
                } else {
                    palette.card.gpui()
                })
                .border_1()
                .border_color(if primary {
                    palette.primary.gpui()
                } else {
                    palette.border.gpui()
                })
                .hover(|s| {
                    if primary {
                        s.opacity(0.92)
                    } else {
                        s.bg(palette.hover.gpui())
                    }
                })
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(if primary {
                    palette.primary_text.gpui()
                } else {
                    palette.text.gpui()
                })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                        this.execute_command(cmd.clone(), window, cx);
                    }),
                )
                .child(label)
        };

        div()
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.0))
            .child(
                div()
                    .w(px(400.0))
                    .p(px(16.0))
                    .rounded(px(8.0))
                    .bg(palette.sidebar_bg.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(render_app_logo(32.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(palette.text.gpui())
                                            .child("GitRust"),
                                    )
                                    .child(div().text_xs().text_color(palette.muted.gpui()).child(
                                        if locale == Locale::Tr {
                                            "Başlamak için bir Git deposu ekleyin veya klonlayın."
                                        } else {
                                            "Add or clone a Git repository to get started."
                                        },
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(action_btn(
                                "welcome-add-repo",
                                if locale == Locale::Tr {
                                    "+ Yerel Depo Ekle"
                                } else {
                                    "+ Add Local Repo"
                                },
                                CommandId::OpenAddRepoDialog,
                                true,
                            ))
                            .child(action_btn(
                                "welcome-clone-github",
                                if locale == Locale::Tr {
                                    "GitHub'dan Klonla"
                                } else {
                                    "Clone from GitHub"
                                },
                                CommandId::OpenCloneFromGitHubDialog,
                                false,
                            ))
                            .child(action_btn(
                                "welcome-clone-url",
                                if locale == Locale::Tr {
                                    "URL ile Klonla"
                                } else {
                                    "Clone URL"
                                },
                                CommandId::OpenCloneRepoDialog,
                                false,
                            ))
                            .child(action_btn(
                                "welcome-init-repo",
                                if locale == Locale::Tr {
                                    "Yeni Depo Başlat"
                                } else {
                                    "Init New Repo"
                                },
                                CommandId::OpenInitRepoDialog,
                                false,
                            )),
                    ),
            )
    }
}
