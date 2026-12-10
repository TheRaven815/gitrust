//! Top Chrome Bar for `GitRust`:
//! - Left: Active Repo Picker, linked Worktree pill (`WT · <name>` + 1-click exit), Branch Picker
//! - Right: Live-badged `Fetch`, `Pull [↓N]`, `Push [↑N]` buttons (with live progress %), and `···`
//!   Command/Action menu.

#[cfg(feature = "gui")]
use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    StatefulInteractiveElement, Styled, Window, WindowControlArea, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::active_locale;

#[cfg(feature = "gui")]
use crate::a11y::FocusZone;
#[cfg(feature = "gui")]
use crate::components::overlays::{CommandId, ContextMenuItem, QuickPickerKind};
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_app_logo, render_ui_icon};
#[cfg(feature = "gui")]
use crate::strings::UiStrings;
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::SyncActivity;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_top_chrome_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let locale = active_locale();
        let strings = UiStrings::for_locale(locale);
        let repo = self.active_repo().cloned();

        let repo_name = repo.as_ref().map_or_else(
            || {
                if locale == gitrust_core::Locale::Tr {
                    "Depo Seç...".to_string()
                } else {
                    "Select Repo...".to_string()
                }
            },
            |r| r.name.clone(),
        );
        let branch_name = repo
            .as_ref()
            .map_or_else(|| "—".to_string(), |r| r.active_branch.clone());
        let linked_wt = self
            .worktrees
            .active_override
            .as_ref()
            .map(|(name, _)| name.clone())
            .or_else(|| repo.as_ref().and_then(|r| r.linked_worktree.clone()));
        let ahead = repo.as_ref().map_or(0, |r| r.ahead);
        let behind = repo.as_ref().map_or(0, |r| r.behind);

        let fetch_label = match &self.sync_activity {
            SyncActivity::Fetching { percent, .. } => format!("{} {percent}%", strings.fetch_label),
            _ => strings.fetch_label.to_string(),
        };
        let pull_label = match &self.sync_activity {
            SyncActivity::Pulling { percent, .. } => format!("{} {percent}%", strings.pull_label),
            _ => strings.pull_label.to_string(),
        };
        let push_label = match &self.sync_activity {
            SyncActivity::Pushing { percent, .. } => format!("{} {percent}%", strings.push_label),
            _ => strings.push_label.to_string(),
        };
        let is_sync_busy = self.sync_activity.is_busy();

        let status_bar_repo = self.status_bar.clone();
        let status_bar_wt = self.status_bar.clone();
        let status_bar_branch = self.status_bar.clone();
        let status_bar_fetch = self.status_bar.clone();
        let status_bar_pull = self.status_bar.clone();
        let status_bar_push = self.status_bar.clone();
        let status_bar_more = self.status_bar.clone();

        let mut left_group = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .min_w_0()
            .h_full()
            .overflow_hidden()
            // Brand app logo (also acts as a native titlebar drag handle)
            .child(
                div()
                    .id("top-brand-drag")
                    .h_full()
                    .pr(px(2.0))
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(render_app_logo(22.0)),
            )
            // Repo Picker button
            .child(
                div()
                    .id("top-repo-picker")
                    .px(px(7.0))
                    .h(px(24.0))
                    .rounded(px(5.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(
                        if self.focus_order.is_ring_active(FocusZone::TopBarRepoPicker) {
                            palette.focus_ring.gpui()
                        } else {
                            palette.border.gpui()
                        },
                    )
                    .hover(|s| s.bg(palette.hover.gpui()).border_color(palette.border_strong.gpui()))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| strings.repo_picker_hint.to_string());
                        status_bar_repo.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.open_quick_picker(QuickPickerKind::RepoPicker, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .max_w(px(150.0))
                            .truncate()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.text.gpui())
                            .child(repo_name),
                    )
                    .child(render_ui_icon(
                        UiIcon::ChevronDown,
                        10.0,
                        palette.subtle.gpui(),
                    )),
            );

        // Linked Worktree identity pill (`WT · <name>` + 1-click exit)
        if let Some(wt_name) = linked_wt {
            left_group = left_group.child(
                div()
                    .id("top-worktree-pill")
                    .px(px(7.0))
                    .h(px(22.0))
                    .rounded(px(999.0))
                    .bg(palette.select_soft.gpui())
                    .border_1()
                    .border_color(palette.active_border.gpui())
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .id("top-worktree-open")
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.rail_tab = crate::workspace::model::ActivityRailTab::Git;
                                this.sidebar.tab = crate::workspace::model::SidebarTab::Worktrees;
                                this.layout.sidebar_visible = true;
                                cx.notify();
                            }))
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.primary.gpui())
                            .child(format!("WT · {wt_name}")),
                    )
                    .child(
                        div()
                            .id("top-worktree-exit")
                            .cursor_pointer()
                            .px(px(2.0))
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| strings.worktree_exit_hint.to_string());
                                status_bar_wt.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.exit_linked_worktree(cx)))
                            .child(render_ui_icon(UiIcon::Close, 9.0, palette.muted.gpui())),
                    ),
            );
        }

        // Active Branch Picker button + async CI status pill
        let branch_ci_pill = self.render_ci_badge_pill(("top-branch-ci", 0), &branch_name, cx);
        left_group = left_group
            .child(
                div()
                    .id("top-branch-picker")
                    .px(px(7.0))
                    .h(px(24.0))
                    .rounded(px(5.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(
                        if self
                            .focus_order
                            .is_ring_active(FocusZone::TopBarBranchPicker)
                        {
                            palette.focus_ring.gpui()
                        } else {
                            palette.border.gpui()
                        },
                    )
                    .hover(|s| {
                        s.bg(palette.hover.gpui())
                            .border_color(palette.border_strong.gpui())
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| strings.branch_picker_hint.to_string());
                        status_bar_branch.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.open_quick_picker(QuickPickerKind::BranchPicker, window, cx);
                        }),
                    )
                    .child(render_ui_icon(
                        UiIcon::GitBranch,
                        11.0,
                        palette.primary.gpui(),
                    ))
                    .child(
                        div()
                            .max_w(px(140.0))
                            .truncate()
                            .text_xs()
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.text.gpui())
                            .child(branch_name),
                    )
                    .child(render_ui_icon(
                        UiIcon::ChevronDown,
                        10.0,
                        palette.subtle.gpui(),
                    )),
            )
            .when_some(branch_ci_pill, ParentElement::child);

        let right_group = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0()
            .rounded(px(5.0))
            .when(
                self.focus_order.is_ring_active(FocusZone::TopBarSyncControls),
                |el| el.border_1().border_color(palette.focus_ring.gpui()).px(px(2.0)),
            )
            // Fetch button
            .child(
                div()
                    .id("top-btn-fetch")
                    .px(px(8.0))
                    .h(px(24.0))
                    .rounded(px(5.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .hover(|s| {
                        s.bg(palette.hover.gpui())
                            .border_color(palette.border_strong.gpui())
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(palette.text.gpui())
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| format!("git fetch --prune ({})", strings.fetch_label));
                        status_bar_fetch.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.execute_command(CommandId::FetchActive, window, cx);
                        }),
                    )
                    .child(render_ui_icon(
                        UiIcon::Refresh,
                        12.0,
                        palette.muted.gpui(),
                    ))
                    .child(fetch_label),
            )
            // Pull [↓N] button
            .child(
                div()
                    .id("top-btn-pull")
                    .px(px(8.0))
                    .h(px(24.0))
                    .rounded(px(5.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(if behind > 0 {
                        palette.remote.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .hover(|s| {
                        s.bg(palette.hover.gpui())
                            .border_color(palette.border_strong.gpui())
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(palette.text.gpui())
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| format!("git pull --ff-only (↓{behind})"));
                        status_bar_pull.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.execute_command(CommandId::OpenPullStrategyDialog, window, cx);
                        }),
                    )
                    .child(render_ui_icon(
                        UiIcon::ArrowDown,
                        12.0,
                        if behind > 0 {
                            palette.remote.gpui()
                        } else {
                            palette.muted.gpui()
                        },
                    ))
                    .child(pull_label)
                    .when(behind > 0, |el| {
                        el.child(
                            div()
                                .px(px(4.0))
                                .rounded(px(3.0))
                                .bg(palette.remote.gpui())
                                .text_size(px(10.5))
                                .text_color(palette.primary_text.gpui())
                                .font_family(crate::theme::active_code_font())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(format!("{behind}")),
                        )
                    }),
            )
            // Push [↑N] button
            .child(
                div()
                    .id("top-btn-push")
                    .px(px(8.0))
                    .h(px(24.0))
                    .rounded(px(5.0))
                    .bg(if ahead > 0 {
                        palette.select_soft.gpui()
                    } else {
                        palette.card.gpui()
                    })
                    .border_1()
                    .border_color(if ahead > 0 {
                        palette.active_border.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .hover(|s| {
                        s.bg(palette.hover.gpui())
                            .border_color(palette.border_strong.gpui())
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(palette.text.gpui())
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| format!("{} (Ctrl+Shift+K, ↑{ahead})", strings.push_label));
                        status_bar_push.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.execute_command(CommandId::OpenSmartPushDialog(None), window, cx);
                        }),
                    )
                    .child(render_ui_icon(
                        UiIcon::ArrowUp,
                        12.0,
                        if ahead > 0 {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        },
                    ))
                    .child(push_label)
                    .when(ahead > 0, |el| {
                        el.child(
                            div()
                                .px(px(4.0))
                                .rounded(px(3.0))
                                .bg(palette.primary.gpui())
                                .text_size(px(10.5))
                                .text_color(palette.primary_text.gpui())
                                .font_family(crate::theme::active_code_font())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(format!("{ahead}")),
                        )
                    }),
            )
            // Cancel active long-running sync button (`git clone` / `fetch` / `pull` / `push`)
            .when(is_sync_busy, |el| {
                el.child(
                    div()
                        .id("top-btn-cancel-sync")
                        .px(px(7.0))
                        .h(px(24.0))
                        .rounded(px(5.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.danger.gpui())
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .cursor_pointer()
                        .text_xs()
                        .text_color(palette.danger.gpui())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::CancelActiveSync, window, cx);
                            }),
                        )
                        .child(render_ui_icon(UiIcon::Close, 10.0, palette.danger.gpui()))
                        .child(if locale == gitrust_core::Locale::Tr {
                            "İptal"
                        } else {
                            "Cancel"
                        }),
                )
            })
            // In-app GitHub Releases update notification / progress pill (shown only when active)
            .when_some(self.render_top_bar_update_pill(cx), ParentElement::child)
            // Overflow `···` menu button
            .child(
                div()
                    .id("top-btn-more")
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(5.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(palette.muted.gpui())
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| strings.more_actions_hint.to_string());
                        status_bar_more.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                            let x: f32 = ev.position.x.into();
                            let is_tr = locale == gitrust_core::Locale::Tr;
                            this.open_context_menu(
                                (x - 270.0).max(12.0),
                                36.0,
                                vec![
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenCommandPalette,
                                        label: strings.command_palette_title.to_string(),
                                        shortcut: Some("Ctrl+Shift+P".to_string()),
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Header(if is_tr {
                                        "GİT İŞLEMLERİ".to_string()
                                    } else {
                                        "GIT ACTIONS".to_string()
                                    }),
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenMergeDialog(None),
                                        label: if is_tr {
                                            "Branch Birleştir (Merge)...".to_string()
                                        } else {
                                            "Merge Branch...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenCompareTab {
                                            left: "HEAD~1".to_string(),
                                            right: "HEAD".to_string(),
                                        },
                                        label: if is_tr {
                                            "Revizyon Karşılaştır (Compare)".to_string()
                                        } else {
                                            "Compare Revisions".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenSaveStashDialog,
                                        label: if is_tr {
                                            "Stash Kaydet...".to_string()
                                        } else {
                                            "Save Stash...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenShelveFilesDialog,
                                        label: if is_tr {
                                            "Patch Shelf'e Rafa Kaldır...".to_string()
                                        } else {
                                            "Shelve Selected Files...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenRepoManageTab,
                                        label: if is_tr {
                                            "Uzak Sunucular, LFS ve Submodule".to_string()
                                        } else {
                                            "Remotes, Git LFS & Submodules".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Header(if is_tr {
                                        "GÖRÜNÜM".to_string()
                                    } else {
                                        "VIEW".to_string()
                                    }),
                                    ContextMenuItem::Action {
                                        id: CommandId::ToggleSidebar,
                                        label: if is_tr {
                                            "Sol Kenar Çubuğunu Aç/Kapat".to_string()
                                        } else {
                                            "Toggle Left Sidebar".to_string()
                                        },
                                        shortcut: Some("Ctrl+\\".to_string()),
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::ToggleDetachedBranches,
                                        label: if is_tr {
                                            "Ayrı Branch Sütunu Aç/Kapat".to_string()
                                        } else {
                                            "Toggle Detached Branches Column".to_string()
                                        },
                                        shortcut: Some("Ctrl+B".to_string()),
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::CycleTheme,
                                        label: if is_tr {
                                            "Tema Değiştir".to_string()
                                        } else {
                                            "Cycle Theme".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::ToggleLocale,
                                        label: if is_tr {
                                            "Dil Değiştir (TR / EN)".to_string()
                                        } else {
                                            "Switch Language (EN / TR)".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Header(if is_tr {
                                        "DEPO".to_string()
                                    } else {
                                        "REPOSITORY".to_string()
                                    }),
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenAddRepoDialog,
                                        label: if is_tr {
                                            "Yerel Depo Ekle...".to_string()
                                        } else {
                                            "Add Local Repository...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenCloneRepoDialog,
                                        label: if is_tr {
                                            "URL'den Klonla...".to_string()
                                        } else {
                                            "Clone from URL...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenInitRepoDialog,
                                        label: if is_tr {
                                            "Yeni Depo Başlat (git init)...".to_string()
                                        } else {
                                            "Initialize New Repo (git init)...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::RevealRepoInExplorer,
                                        label: if is_tr {
                                            "Dosya Gezgininde Göster".to_string()
                                        } else {
                                            "Reveal in File Manager".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenRepoInTerminal,
                                        label: if is_tr {
                                            "Terminalde Aç".to_string()
                                        } else {
                                            "Open in Terminal".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenRepoInEditor,
                                        label: if is_tr {
                                            "Harici Editörde Aç".to_string()
                                        } else {
                                            "Open in External Editor".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::CopyRepoPath,
                                        label: if is_tr {
                                            "Depo Yolunu Kopyala".to_string()
                                        } else {
                                            "Copy Repository Path".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Header("GITHUB".to_string()),
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenGitHubAuthDialog,
                                        label: if is_tr {
                                            "GitHub Giriş / Hesaplar...".to_string()
                                        } else {
                                            "GitHub Sign In / Accounts...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenCloneFromGitHubDialog,
                                        label: if is_tr {
                                            "GitHub'dan Klonla...".to_string()
                                        } else {
                                            "Clone from GitHub...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenPublishGitHubDialog,
                                        label: if is_tr {
                                            "GitHub'a Yayınla...".to_string()
                                        } else {
                                            "Publish to GitHub...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenCreatePrDialog,
                                        label: if is_tr {
                                            "Pull Request Oluştur...".to_string()
                                        } else {
                                            "Create Pull Request...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Action {
                                        id: CommandId::ViewRepoOnGitHub,
                                        label: if is_tr {
                                            "GitHub'da Görüntüle ↗".to_string()
                                        } else {
                                            "View on GitHub ↗".to_string()
                                        },
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Action {
                                        id: CommandId::CheckForUpdates,
                                        label: crate::workspace::updater_ui::update_menu_label(
                                            &this.updater.state,
                                            locale,
                                        ),
                                        shortcut: None,
                                        danger: false, enabled: true, subtitle: None, checked: None, },
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Action {
                                        id: CommandId::DiscardChangesConfirm,
                                        label: if is_tr {
                                            "Değişiklikleri Geri Al...".to_string()
                                        } else {
                                            "Discard Local Changes...".to_string()
                                        },
                                        shortcut: None,
                                        danger: true, enabled: true, subtitle: None, checked: None, },
                                ],
                                cx,
                            );
                        }),
                    )
                    .child(render_ui_icon(
                        UiIcon::MoreDots,
                        14.0,
                        palette.muted.gpui(),
                    )),
            );

        let is_maximized = window.is_maximized();
        let drag_spacer = div()
            .id("top-bar-drag-region")
            .flex_1()
            .min_w(px(20.0))
            .when(is_maximized, Styled::h_full)
            .when(!is_maximized, |el| el.mt(px(4.0)).h(px(30.0)))
            .window_control_area(WindowControlArea::Drag);

        #[cfg(not(target_os = "macos"))]
        let window_controls = div()
            .h_full()
            .flex()
            .items_center()
            .flex_shrink_0()
            .child(
                div()
                    .id("top-bar-divider-drag")
                    .h_full()
                    .px(px(4.0))
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(div().w(px(1.0)).h(px(14.0)).bg(palette.border.gpui())),
            )
            .child(
                div()
                    .id("win-ctrl-min")
                    .w(px(40.0))
                    .h_full()
                    .window_control_area(WindowControlArea::Min)
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(render_ui_icon(
                        UiIcon::WindowMinimize,
                        12.0,
                        palette.muted.gpui(),
                    )),
            )
            .child(
                div()
                    .id("win-ctrl-max")
                    .w(px(40.0))
                    .h_full()
                    .window_control_area(WindowControlArea::Max)
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(render_ui_icon(
                        if is_maximized {
                            UiIcon::WindowRestore
                        } else {
                            UiIcon::WindowMaximize
                        },
                        12.0,
                        palette.muted.gpui(),
                    )),
            )
            .child(
                div()
                    .id("win-ctrl-close")
                    .group("win-close")
                    .w(px(40.0))
                    .h_full()
                    .window_control_area(WindowControlArea::Close)
                    .hover(|s| s.bg(gpui::rgb(0xC4_2B_1C)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        gpui::svg()
                            .path(UiIcon::WindowClose.asset_path())
                            .size(px(12.0))
                            .flex_shrink_0()
                            .text_color(palette.muted.gpui())
                            .group_hover("win-close", |s| s.text_color(gpui::rgb(0xFF_FF_FF))),
                    ),
            );

        let bar = div()
            .w_full()
            .h(px(34.0))
            .pl(if cfg!(target_os = "macos") {
                px(80.0)
            } else {
                px(8.0)
            })
            .pr(if cfg!(target_os = "macos") {
                px(8.0)
            } else {
                px(0.0)
            })
            .bg(palette.chrome.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .child(left_group)
            .child(drag_spacer)
            .child(right_group);

        #[cfg(not(target_os = "macos"))]
        let bar = bar.child(window_controls);

        bar
    }
}
