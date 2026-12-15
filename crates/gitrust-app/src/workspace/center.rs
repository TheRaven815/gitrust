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
use gitrust_core::{
    AutoFetchInterval, AutoFetchScope, Locale, LocalePreference, TerminalKind, ThemeMode,
    active_locale, detect_installed_editors, detect_installed_terminals,
};

#[cfg(feature = "gui")]
use crate::a11y::FocusZone;
#[cfg(feature = "gui")]
use crate::components::overlays::{CommandId, ContextMenuItem};
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_app_logo, render_ui_icon};
#[cfg(feature = "gui")]
use crate::strings::UiStrings;
#[cfg(feature = "gui")]
use crate::theme::{active_palette, theme_mode};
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
                .child(self.render_settings_panel(window, cx));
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
        let has_stashes = !self.real_stashes.is_empty() || !self.shelves.is_empty();
        let visible_tabs: Vec<(CenterTab, String)> = all_tabs
            .iter()
            .filter(|(tab, _)| {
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
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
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
                                ContextMenuItem::Action {
                                    id: CommandId::SelectCenterTab(*tab),
                                    label: label.clone(),
                                    shortcut: None,
                                    danger: false,
                                    enabled: true,
                                    subtitle: None,
                                    checked: Some(*tab == active_center_tab),
                                }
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
                        let hint = hovered.then(|| strings.toggle_sidebar_hint.to_string());
                        status_bar_sidebar.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.layout.sidebar_visible = !this.layout.sidebar_visible;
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
                        let hint = hovered.then(|| strings.detach_branches_hint.to_string());
                        status_bar_detach.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.layout.branches_detached_in_log =
                                !this.layout.branches_detached_in_log;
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.layout.inspector_dock = InspectorDock::Right;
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
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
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

    #[allow(clippy::too_many_lines)]
    fn render_settings_panel(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let locale = active_locale();
        let strings = UiStrings::for_locale(locale);
        let prefs = self.prefs_store.snapshot();
        let current_mode = theme_mode();

        let mode_btn = |id: &'static str, label: &'static str, target: ThemeMode, active: bool| {
            div()
                .id(id)
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(5.0))
                .bg(if active {
                    palette.active.gpui()
                } else {
                    palette.panel.gpui()
                })
                .border_1()
                .border_color(if active {
                    palette.active_border.gpui()
                } else {
                    palette.border.gpui()
                })
                .text_xs()
                .text_color(palette.text.gpui())
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| this.set_theme_pref(target, cx)),
                )
                .child(label)
        };

        let locale_btn =
            |id: &'static str, label: &'static str, target: LocalePreference, active: bool| {
                div()
                    .id(id)
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .bg(if active {
                        palette.active.gpui()
                    } else {
                        palette.panel.gpui()
                    })
                    .border_1()
                    .border_color(if active {
                        palette.active_border.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .text_xs()
                    .text_color(palette.text.gpui())
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.set_locale_pref(target, window, cx);
                        }),
                    )
                    .child(label)
            };

        div()
            .id("settings-scroll-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .pb(px(32.0))
            .child(
                div()
                    .w_full()
                    .max_w(px(680.0))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(palette.text.gpui())
                                    .child(if locale == Locale::Tr {
                                        "Ayarlar"
                                    } else {
                                        "Settings"
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.subtle.gpui())
                                    .child(strings.settings_title),
                            ),
                    )
                    // Grouped Appearance, Locale & Typography card (label-left / controls-right)
                    .child(
                        div()
                            .flex_shrink_0()
                            .w_full()
                            .rounded(px(8.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .flex_col()
                            // Theme row
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.muted.gpui())
                                            .child(strings.settings_theme),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap(px(4.0))
                                            .child(mode_btn(
                                                "set-theme-sys",
                                                if locale == Locale::Tr {
                                                    "Sistem"
                                                } else {
                                                    "System"
                                                },
                                                ThemeMode::System,
                                                current_mode == ThemeMode::System,
                                            ))
                                            .child(mode_btn(
                                                "set-theme-dark",
                                                if locale == Locale::Tr { "Koyu" } else { "Dark" },
                                                ThemeMode::Dark,
                                                current_mode == ThemeMode::Dark,
                                            ))
                                            .child(mode_btn(
                                                "set-theme-light",
                                                if locale == Locale::Tr {
                                                    "Açık"
                                                } else {
                                                    "Light"
                                                },
                                                ThemeMode::Light,
                                                current_mode == ThemeMode::Light,
                                            )),
                                    ),
                            )
                            // High-Contrast Accessibility row
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .border_t_1()
                                    .border_color(palette.border.gpui())
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.muted.gpui())
                                            .child(if locale == Locale::Tr {
                                                "Yüksek Kontrast & Odak Halkaları (WCAG AAA)"
                                            } else {
                                                "High Contrast & Focus Rings (WCAG AAA)"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("set-high-contrast-toggle")
                                            .px(px(9.0))
                                            .py(px(3.0))
                                            .rounded(px(5.0))
                                            .bg(if prefs.high_contrast {
                                                palette.active.gpui()
                                            } else {
                                                palette.panel.gpui()
                                            })
                                            .border_1()
                                            .border_color(if prefs.high_contrast {
                                                palette.focus_ring.gpui()
                                            } else {
                                                palette.border.gpui()
                                            })
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.text.gpui())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.set_high_contrast_pref(
                                                        !prefs.high_contrast,
                                                        cx,
                                                    );
                                                }),
                                            )
                                            .child(if prefs.high_contrast {
                                                if locale == Locale::Tr {
                                                    "Açık · Alt+Shift+H"
                                                } else {
                                                    "Enabled · Alt+Shift+H"
                                                }
                                            } else if locale == Locale::Tr {
                                                "Kapalı · Alt+Shift+H"
                                            } else {
                                                "Off · Alt+Shift+H"
                                            }),
                                    ),
                            )
                            // Language row
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .border_t_1()
                                    .border_color(palette.border.gpui())
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.muted.gpui())
                                            .child(strings.settings_language),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap(px(4.0))
                                            .child(locale_btn(
                                                "set-lang-auto",
                                                if locale == Locale::Tr {
                                                    "Otomatik (OS)"
                                                } else {
                                                    "Auto (OS)"
                                                },
                                                LocalePreference::Auto,
                                                prefs.locale == LocalePreference::Auto,
                                            ))
                                            .child(locale_btn(
                                                "set-lang-tr",
                                                "Türkçe",
                                                LocalePreference::Tr,
                                                prefs.locale == LocalePreference::Tr,
                                            ))
                                            .child(locale_btn(
                                                "set-lang-en",
                                                "English",
                                                LocalePreference::En,
                                                prefs.locale == LocalePreference::En,
                                            )),
                                    ),
                            )
                            // UI Scale & Typography row
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .border_t_1()
                                    .border_color(palette.border.gpui())
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.muted.gpui())
                                            .child(format!(
                                                "{} ({}%) · {:.0}px · tab={}",
                                                strings.settings_ui_scale,
                                                self.typography.zoom_percent(),
                                                prefs.font_size,
                                                prefs.tab_width
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .id("set-zoom-out")
                                                    .px(px(8.0))
                                                    .py(px(3.0))
                                                    .rounded(px(5.0))
                                                    .bg(palette.panel.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, window, cx| {
                                                            this.adjust_zoom(
                                                                Some(-0.05),
                                                                window,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                    .child("-5%"),
                                            )
                                            .child(
                                                div()
                                                    .id("set-zoom-reset")
                                                    .px(px(8.0))
                                                    .py(px(3.0))
                                                    .rounded(px(5.0))
                                                    .bg(palette.panel.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, window, cx| {
                                                            this.adjust_zoom(None, window, cx);
                                                        }),
                                                    )
                                                    .child("100%"),
                                            )
                                            .child(
                                                div()
                                                    .id("set-zoom-in")
                                                    .px(px(8.0))
                                                    .py(px(3.0))
                                                    .rounded(px(5.0))
                                                    .bg(palette.panel.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, window, cx| {
                                                            this.adjust_zoom(
                                                                Some(0.05),
                                                                window,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                    .child("+5%"),
                                            ),
                                    ),
                            ),
                    )
                    // Editor & Code Typography (P3.2)
                    .child({
                        type EditorToggleCb =
                            Box<dyn Fn(&mut CockpitWorkspace, &mut Context<CockpitWorkspace>)>;
                        let is_tr = locale == Locale::Tr;
                        let density =
                            gitrust_core::LineHeightDensity::from_line_height(prefs.line_height);
                        let mono_choices: Vec<String> = if self.available_mono_fonts.is_empty() {
                            vec![self.typography.code_font_family.clone()]
                        } else {
                            self.available_mono_fonts.iter().take(12).cloned().collect()
                        };
                        let current_font = self.typography.code_font_family.clone();
                        let style_rev = self.editor.last_style_rev;

                        let toggle_pill = |id: &'static str,
                                           label: &'static str,
                                           active: bool,
                                           on_click: EditorToggleCb| {
                            div()
                                .id(id)
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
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
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .text_xs()
                                .text_color(palette.text.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| on_click(this, cx)),
                                )
                                .child(format!("{} {label}", if active { "✓" } else { "○" }))
                        };

                        div()
                            .flex_shrink_0()
                            .w_full()
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded(px(8.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .flex_col()
                            .gap(px(9.0))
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
                                            .child(if is_tr {
                                                "Editör & Kod Tipografisi"
                                            } else {
                                                "Editor & Code Typography"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .font_family(crate::theme::active_code_font())
                                            .text_size(px(10.0))
                                            .text_color(palette.subtle.gpui())
                                            .child(format!(
                                                "{current_font} · {:.0}px · {:.2}× · rev#{style_rev}",
                                                prefs.font_size, prefs.line_height
                                            )),
                                    ),
                            )
                            // Monospace Font Family Picker
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(palette.muted.gpui())
                                            .child(if is_tr {
                                                "Kod Yazı Tipi (Sistem Monospace)"
                                            } else {
                                                "Code Font Family (System Monospace)"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap(px(4.0))
                                            .children(mono_choices.into_iter().enumerate().map(
                                                |(idx, family)| {
                                                    let active = family
                                                        .eq_ignore_ascii_case(&current_font);
                                                    let family_click = family.clone();
                                                    div()
                                                        .id(("set-code-font", idx))
                                                        .px(px(7.5))
                                                        .py(px(2.5))
                                                        .rounded(px(5.0))
                                                        .bg(if active {
                                                            palette.active.gpui()
                                                        } else {
                                                            palette.panel.gpui()
                                                        })
                                                        .border_1()
                                                        .border_color(if active {
                                                            palette.active_border.gpui()
                                                        } else {
                                                            palette.border.gpui()
                                                        })
                                                        .hover(|s| s.bg(palette.hover.gpui()))
                                                        .text_xs()
                                                        .text_color(palette.text.gpui())
                                                        .cursor_pointer()
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(move |this, _, _, cx| {
                                                                let fam = family_click.clone();
                                                                this.update_code_typography(
                                                                    true,
                                                                    move |p| p.font_family = fam,
                                                                    cx,
                                                                );
                                                            }),
                                                        )
                                                        .child(family)
                                                },
                                            )),
                                    ),
                            )
                            // Font Size + Line Height Density + Tab Width row
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    // Font Size
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(palette.muted.gpui())
                                                    .child(if is_tr { "Boyut:" } else { "Size:" }),
                                            )
                                            .child(
                                                div()
                                                    .id("set-font-dec")
                                                    .px(px(7.0))
                                                    .py(px(2.0))
                                                    .rounded(px(4.0))
                                                    .bg(palette.panel.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.update_code_typography(
                                                                true,
                                                                |p| {
                                                                    p.font_size =
                                                                        (p.font_size - 1.0)
                                                                            .clamp(10.0, 24.0);
                                                                },
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                    .child("−"),
                                            )
                                            .child(
                                                div()
                                                    .px(px(6.0))
                                                    .font_family(crate::theme::active_code_font())
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .child(format!("{:.0}px", prefs.font_size)),
                                            )
                                            .child(
                                                div()
                                                    .id("set-font-inc")
                                                    .px(px(7.0))
                                                    .py(px(2.0))
                                                    .rounded(px(4.0))
                                                    .bg(palette.panel.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.update_code_typography(
                                                                true,
                                                                |p| {
                                                                    p.font_size =
                                                                        (p.font_size + 1.0)
                                                                            .clamp(10.0, 24.0);
                                                                },
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                    .child("+"),
                                            ),
                                    )
                                    // Line Height Density
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(palette.muted.gpui())
                                                    .child(if is_tr {
                                                        "Yoğunluk:"
                                                    } else {
                                                        "Density:"
                                                    }),
                                            )
                                            .children(
                                                [
                                                    (
                                                        gitrust_core::LineHeightDensity::Compact,
                                                        if is_tr { "Sıkı" } else { "Compact" },
                                                    ),
                                                    (
                                                        gitrust_core::LineHeightDensity::Default,
                                                        if is_tr {
                                                            "Varsayılan"
                                                        } else {
                                                            "Default"
                                                        },
                                                    ),
                                                    (
                                                        gitrust_core::LineHeightDensity::Relaxed,
                                                        if is_tr { "Rahat" } else { "Relaxed" },
                                                    ),
                                                ]
                                                .into_iter()
                                                .enumerate()
                                                .map(|(idx, (tier, lbl))| {
                                                    let active = density == tier;
                                                    div()
                                                        .id(("set-lh-density", idx))
                                                        .px(px(7.0))
                                                        .py(px(2.0))
                                                        .rounded(px(4.0))
                                                        .bg(if active {
                                                            palette.active.gpui()
                                                        } else {
                                                            palette.panel.gpui()
                                                        })
                                                        .border_1()
                                                        .border_color(if active {
                                                            palette.active_border.gpui()
                                                        } else {
                                                            palette.border.gpui()
                                                        })
                                                        .text_xs()
                                                        .text_color(palette.text.gpui())
                                                        .cursor_pointer()
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(move |this, _, _, cx| {
                                                                this.update_code_typography(
                                                                    true,
                                                                    move |p| {
                                                                        p.line_height =
                                                                            tier.as_multiplier();
                                                                    },
                                                                    cx,
                                                                );
                                                            }),
                                                        )
                                                        .child(lbl)
                                                }),
                                            ),
                                    )
                                    // Tab Width
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(palette.muted.gpui())
                                                    .child("Tab:"),
                                            )
                                            .children([2_u8, 4, 8].into_iter().map(|tw| {
                                                let active = prefs.tab_width == tw;
                                                div()
                                                    .id(("set-tab-w", usize::from(tw)))
                                                    .px(px(7.0))
                                                    .py(px(2.0))
                                                    .rounded(px(4.0))
                                                    .bg(if active {
                                                        palette.active.gpui()
                                                    } else {
                                                        palette.panel.gpui()
                                                    })
                                                    .border_1()
                                                    .border_color(if active {
                                                        palette.active_border.gpui()
                                                    } else {
                                                        palette.border.gpui()
                                                    })
                                                    .font_family(crate::theme::active_code_font())
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.update_code_typography(
                                                                true,
                                                                move |p| p.tab_width = tw,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                    .child(format!("{tw}"))
                                            })),
                                    ),
                            )
                            // Editor Defaults & Whitespace toggles
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(5.0))
                                    .child(toggle_pill(
                                        "set-ed-ws",
                                        if is_tr {
                                            "Boşlukları Göster"
                                        } else {
                                            "Show Whitespace"
                                        },
                                        prefs.show_whitespace,
                                        Box::new(|this, cx| {
                                            this.update_code_typography(
                                                false,
                                                |p| p.show_whitespace = !p.show_whitespace,
                                                cx,
                                            );
                                        }),
                                    ))
                                    .child(toggle_pill(
                                        "set-ed-wrap",
                                        if is_tr {
                                            "Satır Kaydırma (Wrap)"
                                        } else {
                                            "Soft Wrap"
                                        },
                                        self.editor.soft_wrap,
                                        Box::new(|this, cx| {
                                            this.update_code_typography(
                                                true,
                                                |p| p.editor_soft_wrap = !p.editor_soft_wrap,
                                                cx,
                                            );
                                        }),
                                    ))
                                    .child(toggle_pill(
                                        "set-ed-lnum",
                                        if is_tr {
                                            "Satır Numaraları"
                                        } else {
                                            "Line Numbers"
                                        },
                                        self.editor.show_line_numbers,
                                        Box::new(|this, cx| {
                                            this.update_code_typography(
                                                false,
                                                |p| {
                                                    p.editor_line_numbers = !p.editor_line_numbers;
                                                },
                                                cx,
                                            );
                                        }),
                                    ))
                                    .child(toggle_pill(
                                        "set-ed-gitm",
                                        if is_tr {
                                            "Git Gutter İşaretleri"
                                        } else {
                                            "Git Markers"
                                        },
                                        self.editor.show_git_markers,
                                        Box::new(|this, cx| {
                                            this.update_code_typography(
                                                false,
                                                |p| p.editor_git_markers = !p.editor_git_markers,
                                                cx,
                                            );
                                        }),
                                    ))
                                    .child(toggle_pill(
                                        "set-ed-blame",
                                        if is_tr {
                                            "Satır İçi Blame"
                                        } else {
                                            "Inline Blame"
                                        },
                                        self.editor.inline_blame,
                                        Box::new(|this, cx| {
                                            this.update_code_typography(
                                                false,
                                                |p| p.editor_inline_blame = !p.editor_inline_blame,
                                                cx,
                                            );
                                        }),
                                    )),
                            )
                    })
                    // Background Auto-Fetch Cadence & Scope
                    .child(
                        div()
                            .flex_shrink_0()
                            .w_full()
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded(px(8.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.muted.gpui())
                                            .child(if locale == Locale::Tr {
                                                "Otomatik Fetch"
                                            } else {
                                                "Auto-Fetch"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap(px(4.0))
                                            .children(
                                                [
                                                    (
                                                        AutoFetchInterval::Off,
                                                        if locale == Locale::Tr {
                                                            "Kapalı"
                                                        } else {
                                                            "Off"
                                                        },
                                                    ),
                                                    (AutoFetchInterval::Every5Min, "5m"),
                                                    (AutoFetchInterval::Every15Min, "15m"),
                                                    (AutoFetchInterval::Every30Min, "30m"),
                                                ]
                                                .into_iter()
                                                .enumerate()
                                                .map(|(idx, (interval, label))| {
                                                    let active = prefs.auto_fetch == interval;
                                                    div()
                                                        .id(("set-autofetch-int", idx))
                                                        .px(px(7.0))
                                                        .py(px(2.5))
                                                        .rounded(px(5.0))
                                                        .bg(if active {
                                                            palette.active.gpui()
                                                        } else {
                                                            palette.panel.gpui()
                                                        })
                                                        .border_1()
                                                        .border_color(if active {
                                                            palette.active_border.gpui()
                                                        } else {
                                                            palette.border.gpui()
                                                        })
                                                        .text_xs()
                                                        .text_color(palette.text.gpui())
                                                        .cursor_pointer()
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(move |this, _, _, cx| {
                                                                this.set_auto_fetch_pref(
                                                                    interval,
                                                                    prefs.auto_fetch_scope,
                                                                    cx,
                                                                );
                                                            }),
                                                        )
                                                        .child(label)
                                                }),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(palette.subtle.gpui())
                                            .child(if locale == Locale::Tr {
                                                "Kapsam"
                                            } else {
                                                "Scope"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap(px(4.0))
                                            .children(
                                                [
                                                    (
                                                        AutoFetchScope::ActiveRepoOnly,
                                                        if locale == Locale::Tr {
                                                            "Yalnızca Aktif Depo"
                                                        } else {
                                                            "Active Repo Only"
                                                        },
                                                    ),
                                                    (
                                                        AutoFetchScope::AllInGroup,
                                                        if locale == Locale::Tr {
                                                            "Tüm Grup Repoları"
                                                        } else {
                                                            "All Repos in Group"
                                                        },
                                                    ),
                                                ]
                                                .into_iter()
                                                .enumerate()
                                                .map(|(idx, (scope, label))| {
                                                    let active = prefs.auto_fetch_scope == scope;
                                                    div()
                                                        .id(("set-autofetch-scope", idx))
                                                        .px(px(7.0))
                                                        .py(px(2.5))
                                                        .rounded(px(5.0))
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
                                                        .text_xs()
                                                        .text_color(palette.text.gpui())
                                                        .cursor_pointer()
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(move |this, _, _, cx| {
                                                                this.set_auto_fetch_pref(
                                                                    prefs.auto_fetch,
                                                                    scope,
                                                                    cx,
                                                                );
                                                            }),
                                                        )
                                                        .child(label)
                                                }),
                                            ),
                                    ),
                            ),
                    )
                    // External Editor & Terminal Integration + GitHub Accounts
                    .child(self.render_external_tools_settings_section(locale, &prefs, cx))
                    // SHA-256 Verified In-App Update Checker
                    .child(
                        div()
                            .flex_shrink_0()
                            .w_full()
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded(px(8.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.text.gpui())
                                            .child(format!(
                                                "{} · v{}",
                                                if locale == Locale::Tr {
                                                    "Güncellemeler (SHA-256 Doğrulamalı)"
                                                } else {
                                                    "Updates (SHA-256 Verified)"
                                                },
                                                gitrust_core::CURRENT_APP_VERSION
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .id("set-auto-updates-toggle")
                                                    .px(px(8.0))
                                                    .py(px(3.0))
                                                    .rounded(px(5.0))
                                                    .bg(if prefs.auto_check_updates {
                                                        palette.select_soft.gpui()
                                                    } else {
                                                        palette.panel.gpui()
                                                    })
                                                    .border_1()
                                                    .border_color(if prefs.auto_check_updates {
                                                        palette.active_border.gpui()
                                                    } else {
                                                        palette.border.gpui()
                                                    })
                                                    .hover(|s| s.bg(palette.hover.gpui()))
                                                    .text_xs()
                                                    .text_color(if prefs.auto_check_updates {
                                                        palette.primary.gpui()
                                                    } else {
                                                        palette.muted.gpui()
                                                    })
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.toggle_auto_check_updates(cx);
                                                        }),
                                                    )
                                                    .child(if locale == Locale::Tr {
                                                        if prefs.auto_check_updates {
                                                            "Otomatik Kontrol: Açık"
                                                        } else {
                                                            "Otomatik Kontrol: Kapalı"
                                                        }
                                                    } else if prefs.auto_check_updates {
                                                        "Auto-Check: On"
                                                    } else {
                                                        "Auto-Check: Off"
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .id("set-check-updates-btn")
                                                    .px(px(9.0))
                                                    .py(px(3.0))
                                                    .rounded(px(5.0))
                                                    .bg(palette.select_soft.gpui())
                                                    .border_1()
                                                    .border_color(palette.active_border.gpui())
                                                    .hover(|s| s.bg(palette.hover.gpui()))
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(palette.primary.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.open_update_dialog(cx);
                                                        }),
                                                    )
                                                    .child(
                                                        crate::workspace::updater_ui::update_menu_label(
                                                            &self.updater.state,
                                                            locale,
                                                        ),
                                                    ),
                                            ),
                                    ),
                            )
                            .when_some(
                                crate::workspace::updater_ui::update_status_summary(
                                    &self.updater.state,
                                    locale,
                                ),
                                |el, status| {
                                    el.child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.muted.gpui())
                                            .child(status),
                                    )
                                },
                            )
                            .when_some(
                                prefs.skipped_update_version.clone(),
                                |el, skipped_ver| {
                                    el.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(palette.subtle.gpui())
                                                    .child(if locale == Locale::Tr {
                                                        format!("Atlanan sürüm: v{skipped_ver}")
                                                    } else {
                                                        format!("Skipped version: v{skipped_ver}")
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .id("set-reset-skipped-update")
                                                    .px(px(7.0))
                                                    .py(px(2.0))
                                                    .rounded(px(4.0))
                                                    .bg(palette.panel.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .hover(|s| s.bg(palette.hover.gpui()))
                                                    .text_size(px(11.0))
                                                    .text_color(palette.text.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            let _ = this.prefs_store.update(|p| {
                                                                p.skipped_update_version = None;
                                                            });
                                                            this.open_update_dialog(cx);
                                                        }),
                                                    )
                                                    .child(if locale == Locale::Tr {
                                                        "Sıfırla ve Denetle"
                                                    } else {
                                                        "Reset & Check"
                                                    }),
                                            ),
                                    )
                                },
                            ),
                    ),
            )
    }

    pub(crate) fn ensure_external_tools_scanned(&mut self, cx: &mut Context<Self>) {
        if self.cached_detected_editors.is_none() && !self.external_tools_scan_in_flight {
            self.scan_external_tools(false, cx);
        }
    }

    pub(crate) fn scan_external_tools(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.external_tools_scan_in_flight {
            return;
        }
        if !force
            && self.cached_detected_editors.is_some()
            && self.cached_detected_terminals.is_some()
        {
            return;
        }
        self.external_tools_scan_in_flight = true;
        if force {
            cx.notify();
        }
        let scan_task = cx
            .background_executor()
            .spawn(async move { (detect_installed_editors(), detect_installed_terminals()) });
        cx.spawn(async move |this, cx| {
            let (editors, terminals) = scan_task.await;
            let _ = this.update(cx, |ws, cx| {
                ws.cached_detected_editors = Some(editors);
                ws.cached_detected_terminals = Some(terminals);
                ws.external_tools_scan_in_flight = false;
                cx.notify();
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_lines)]
    fn render_external_tools_settings_section(
        &self,
        locale: Locale,
        prefs: &gitrust_core::AppPreferences,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let scan_in_flight = self.external_tools_scan_in_flight;
        let editors_loaded = self.cached_detected_editors.is_some();
        let all_editors = self.cached_detected_editors.as_deref().unwrap_or(&[]);
        let mut editors: Vec<_> = all_editors
            .iter()
            .filter(|ed| {
                ed.installed || prefs.external_editor.as_deref() == Some(ed.command.as_str())
            })
            .cloned()
            .collect();
        if editors.is_empty() && editors_loaded {
            editors = all_editors.iter().take(4).cloned().collect();
        }
        let terminals_loaded = self.cached_detected_terminals.is_some();
        let terminals: Vec<_> = self
            .cached_detected_terminals
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|t| t.installed || prefs.external_terminal == t.kind)
            .cloned()
            .collect();

        div()
            .flex_shrink_0()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            // External Editor selector
            .child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(7.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.text.gpui())
                                    .child(if locale == Locale::Tr {
                                        "Harici Editör"
                                    } else {
                                        "External Editor"
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(palette.subtle.gpui())
                                            .child(if !editors_loaded || scan_in_flight {
                                                if locale == Locale::Tr {
                                                    "Kurulu araçlar taranıyor…"
                                                } else {
                                                    "Scanning installed tools…"
                                                }
                                            } else if locale == Locale::Tr {
                                                "Yalnızca sistemde kurulu olanlar listelenir"
                                            } else {
                                                "Showing editors detected on this PC"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("set-rescan-external-tools")
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .bg(palette.panel.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .hover(|s| s.bg(palette.hover.gpui()))
                                            .text_size(px(11.0))
                                            .text_color(palette.text.gpui())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.scan_external_tools(true, cx);
                                                }),
                                            )
                                            .child(if scan_in_flight {
                                                if locale == Locale::Tr {
                                                    "Taranıyor…"
                                                } else {
                                                    "Scanning…"
                                                }
                                            } else if locale == Locale::Tr {
                                                "Yeniden Tara"
                                            } else {
                                                "Rescan"
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(5.0))
                            .children(editors.into_iter().enumerate().map(|(idx, ed)| {
                                let active = prefs.external_editor.as_deref()
                                    == Some(ed.command.as_str());
                                let cmd_str = ed.command.clone();
                                div()
                                    .id(("set-editor-preset", idx))
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(if active {
                                        palette.active.gpui()
                                    } else {
                                        palette.panel.gpui()
                                    })
                                    .border_1()
                                    .border_color(if active {
                                        palette.active_border.gpui()
                                    } else {
                                        palette.border.gpui()
                                    })
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            let c = cmd_str.clone();
                                            let _ = this
                                                .prefs_store
                                                .update(|p| p.external_editor = Some(c.clone()));
                                            this.settings_editor_input
                                                .update(cx, |f, cx| f.set_text(c, cx));
                                            cx.notify();
                                        }),
                                    )
                                    .child(ed.display_name)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_1().min_w_0().child(self.settings_editor_input.clone()))
                            .child(
                                div()
                                    .id("set-editor-save-custom")
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .h(px(24.0))
                                    .rounded(px(5.0))
                                    .bg(palette.primary.gpui())
                                    .flex()
                                    .items_center()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.primary_text.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            let raw = this
                                                .settings_editor_input
                                                .read(cx)
                                                .text()
                                                .trim()
                                                .to_string();
                                            let _ = this.prefs_store.update(|p| {
                                                p.external_editor =
                                                    (!raw.is_empty()).then_some(raw);
                                            });
                                            cx.notify();
                                        }),
                                    )
                                    .child(if locale == Locale::Tr {
                                        "Kaydet"
                                    } else {
                                        "Save"
                                    }),
                            ),
                    ),
            )
            // External Terminal selector
            .child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(7.0))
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
                                    .child(if locale == Locale::Tr {
                                        "Harici Terminal"
                                    } else {
                                        "External Terminal"
                                    }),
                            )
                            .when(!terminals_loaded, |row| {
                                row.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(palette.subtle.gpui())
                                        .child(if locale == Locale::Tr {
                                            "Taranıyor…"
                                        } else {
                                            "Scanning…"
                                        }),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(5.0))
                            .children(terminals.into_iter().enumerate().map(|(idx, term)| {
                                let active = prefs.external_terminal == term.kind;
                                let kind = term.kind.clone();
                                div()
                                    .id(("set-term-preset", idx))
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(if active {
                                        palette.active.gpui()
                                    } else {
                                        palette.panel.gpui()
                                    })
                                    .border_1()
                                    .border_color(if active {
                                        palette.active_border.gpui()
                                    } else {
                                        palette.border.gpui()
                                    })
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            let k = kind.clone();
                                            let _ = this
                                                .prefs_store
                                                .update(|p| p.external_terminal = k);
                                            cx.notify();
                                        }),
                                    )
                                    .child(term.display_name)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_1().min_w_0().child(self.settings_terminal_input.clone()))
                            .child(
                                div()
                                    .id("set-term-save-custom")
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .h(px(24.0))
                                    .rounded(px(5.0))
                                    .bg(palette.primary.gpui())
                                    .flex()
                                    .items_center()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.primary_text.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            let raw = this
                                                .settings_terminal_input
                                                .read(cx)
                                                .text()
                                                .trim()
                                                .to_string();
                                            let _ = this.prefs_store.update(|p| {
                                                p.external_terminal = if raw.is_empty() {
                                                    TerminalKind::Auto
                                                } else {
                                                    TerminalKind::Custom(raw)
                                                };
                                            });
                                            cx.notify();
                                        }),
                                    )
                                    .child(if locale == Locale::Tr {
                                        "Kaydet"
                                    } else {
                                        "Save"
                                    }),
                            ),
                    ),
            )
            // GitHub Accounts card
            .child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(7.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.text.gpui())
                                    .child(format!(
                                        "{} ({})",
                                        if locale == Locale::Tr {
                                            "GitHub Hesapları (OS Kasa)"
                                        } else {
                                            "GitHub Accounts (OS Vault)"
                                        },
                                        prefs.github_accounts.len()
                                    )),
                            )
                            .child(
                                div()
                                    .id("set-github-manage-btn")
                                    .flex_shrink_0()
                                    .px(px(9.0))
                                    .py(px(3.5))
                                    .rounded(px(5.0))
                                    .bg(palette.select_soft.gpui())
                                    .border_1()
                                    .border_color(palette.active_border.gpui())
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.primary.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.execute_command(
                                                crate::components::overlays::CommandId::OpenGitHubAuthDialog,
                                                window,
                                                cx,
                                            );
                                        }),
                                    )
                                    .child(if prefs.github_accounts.is_empty() {
                                        if locale == Locale::Tr {
                                            "+ GitHub Giriş"
                                        } else {
                                            "+ Sign In to GitHub"
                                        }
                                    } else if locale == Locale::Tr {
                                        "Hesapları Yönet"
                                    } else {
                                        "Manage Accounts"
                                    }),
                            ),
                    )
                    .when(!prefs.github_accounts.is_empty(), |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.0))
                                .children(prefs.github_accounts.iter().map(|acc| {
                                    div()
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(palette.panel.gpui())
                                        .border_1()
                                        .border_color(if acc.is_default {
                                            palette.active_border.gpui()
                                        } else {
                                            palette.border.gpui()
                                        })
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .child(format!(
                                            "{} @{} · {}",
                                            if acc.is_default { "★" } else { "○" },
                                            acc.login,
                                            acc.host
                                        ))
                                })),
                        )
                    }),
            )
    }
}
