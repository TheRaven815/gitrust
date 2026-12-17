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
        let has_repo = !self.repos.is_empty();
        let sc_repo = crate::keymap::format_keystroke_for_platform("secondary-o");
        let sc_branch = crate::keymap::format_keystroke_for_platform("secondary-t");
        let sc_push = crate::keymap::format_keystroke_for_platform("secondary-shift-k");
        let sc_palette = crate::keymap::format_keystroke_for_platform("secondary-shift-p");
        let sc_sidebar = crate::keymap::format_keystroke_for_platform("secondary-\\");
        let sc_branches_col = crate::keymap::format_keystroke_for_platform("secondary-b");
        let no_repo_hint = if locale == gitrust_core::Locale::Tr {
            "Önce bir depo ekleyin veya açın"
        } else {
            "Add or open a repository first"
        };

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
                        let hint = hovered
                            .then(|| format!("{} ({sc_repo})", strings.repo_picker_hint));
                        status_bar_repo.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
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
                    .max_w(px(170.0))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .id("top-worktree-open")
                            .max_w(px(130.0))
                            .truncate()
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
                            .flex_shrink_0()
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
                        let hint = hovered
                            .then(|| format!("{} ({sc_branch})", strings.branch_picker_hint));
                        status_bar_branch.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_quick_picker(QuickPickerKind::BranchPicker, window, cx);
                    }))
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
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_xs()
                    .text_color(palette.text.gpui())
                    .when(!has_repo, |el| el.opacity(0.45))
                    .when(has_repo, |el| {
                        el.cursor_pointer()
                            .hover(|s| {
                                s.bg(palette.hover.gpui())
                                    .border_color(palette.border_strong.gpui())
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::FetchActive, window, cx);
                                }),
                            )
                    })
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| {
                            if has_repo {
                                format!("git fetch --prune ({})", strings.fetch_label)
                            } else {
                                no_repo_hint.to_string()
                            }
                        });
                        status_bar_fetch.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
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
                    .border_color(if has_repo && behind > 0 {
                        palette.remote.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_xs()
                    .text_color(palette.text.gpui())
                    .when(!has_repo, |el| el.opacity(0.45))
                    .when(has_repo, |el| {
                        el.cursor_pointer()
                            .hover(|s| {
                                s.bg(palette.hover.gpui())
                                    .border_color(palette.border_strong.gpui())
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::PullActive, window, cx);
                                }),
                            )
                    })
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| {
                            if has_repo {
                                format!("git pull --ff-only (↓{behind})")
                            } else {
                                no_repo_hint.to_string()
                            }
                        });
                        status_bar_pull.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .child(render_ui_icon(
                        UiIcon::ArrowDown,
                        12.0,
                        if has_repo && behind > 0 {
                            palette.remote.gpui()
                        } else {
                            palette.muted.gpui()
                        },
                    ))
                    .child(pull_label)
                    .when(has_repo && behind > 0, |el| {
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
                    .bg(if has_repo && ahead > 0 {
                        palette.select_soft.gpui()
                    } else {
                        palette.card.gpui()
                    })
                    .border_1()
                    .border_color(if has_repo && ahead > 0 {
                        palette.active_border.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_xs()
                    .text_color(palette.text.gpui())
                    .when(!has_repo, |el| el.opacity(0.45))
                    .when(has_repo, |el| {
                        el.cursor_pointer()
                            .hover(|s| {
                                s.bg(palette.hover.gpui())
                                    .border_color(palette.border_strong.gpui())
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::OpenSmartPushDialog(None),
                                        window,
                                        cx,
                                    );
                                }),
                            )
                    })
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| {
                            if has_repo {
                                format!("{} ({sc_push}, ↑{ahead})", strings.push_label)
                            } else {
                                no_repo_hint.to_string()
                            }
                        });
                        status_bar_push.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .child(render_ui_icon(
                        UiIcon::ArrowUp,
                        12.0,
                        if has_repo && ahead > 0 {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        },
                    ))
                    .child(push_label)
                    .when(has_repo && ahead > 0, |el| {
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
                        .on_click(cx.listener(|this, _, window, cx| {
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
                    .on_hover({
                        let sc_palette_hover = sc_palette.clone();
                        move |hovered, _, cx| {
                            let hint = hovered
                                .then(|| format!("{} ({sc_palette_hover})", strings.more_actions_hint));
                            status_bar_more.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                        }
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
                                    ContextMenuItem::action(
                                        CommandId::OpenCommandPalette,
                                        strings.command_palette_title,
                                        Some(sc_palette.clone()),
                                        false,
                                    ),
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Header(if is_tr {
                                        "GİT İŞLEMLERİ".to_string()
                                    } else {
                                        "GIT ACTIONS".to_string()
                                    }),
                                    ContextMenuItem::action(
                                        CommandId::OpenMergeDialog(None),
                                        if is_tr {
                                            "Branch Birleştir (Merge)..."
                                        } else {
                                            "Merge Branch..."
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::OpenCompareTab {
                                            left: "HEAD~1".to_string(),
                                            right: "HEAD".to_string(),
                                        },
                                        if is_tr {
                                            "Revizyon Karşılaştır (Compare)"
                                        } else {
                                            "Compare Revisions"
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::OpenSaveStashDialog,
                                        if is_tr {
                                            "Stash Kaydet..."
                                        } else {
                                            "Save Stash..."
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::OpenShelveFilesDialog,
                                        if is_tr {
                                            "Patch Shelf'e Rafa Kaldır..."
                                        } else {
                                            "Shelve Selected Files..."
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::OpenRepoManageTab,
                                        if is_tr {
                                            "Uzak Sunucular, LFS ve Submodule"
                                        } else {
                                            "Remotes, Git LFS & Submodules"
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Header(if is_tr {
                                        "GÖRÜNÜM".to_string()
                                    } else {
                                        "VIEW".to_string()
                                    }),
                                    ContextMenuItem::action(
                                        CommandId::ToggleSidebar,
                                        if is_tr {
                                            "Sol Kenar Çubuğunu Aç/Kapat"
                                        } else {
                                            "Toggle Left Sidebar"
                                        },
                                        Some(sc_sidebar.clone()),
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::ToggleDetachedBranches,
                                        if is_tr {
                                            "Ayrı Branch Sütunu Aç/Kapat"
                                        } else {
                                            "Toggle Detached Branches Column"
                                        },
                                        Some(sc_branches_col.clone()),
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::CycleTheme,
                                        if is_tr {
                                            "Tema Değiştir"
                                        } else {
                                            "Cycle Theme"
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::ToggleLocale,
                                        if is_tr {
                                            "Dil Değiştir (TR / EN)"
                                        } else {
                                            "Switch Language (EN / TR)"
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Header(if is_tr {
                                        "DEPO".to_string()
                                    } else {
                                        "REPOSITORY".to_string()
                                    }),
                                    ContextMenuItem::action(
                                        CommandId::OpenAddRepoDialog,
                                        if is_tr {
                                            "Yerel Depo Ekle..."
                                        } else {
                                            "Add Local Repository..."
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::OpenCloneRepoDialog,
                                        if is_tr {
                                            "URL'den Klonla..."
                                        } else {
                                            "Clone from URL..."
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::OpenInitRepoDialog,
                                        if is_tr {
                                            "Yeni Depo Başlat (git init)..."
                                        } else {
                                            "Initialize New Repo (git init)..."
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::RevealRepoInExplorer,
                                        if is_tr {
                                            "Dosya Gezgininde Göster"
                                        } else {
                                            "Reveal in File Manager"
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::OpenRepoInTerminal,
                                        if is_tr {
                                            "Terminalde Aç"
                                        } else {
                                            "Open in Terminal"
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::OpenRepoInEditor,
                                        if is_tr {
                                            "Harici Editörde Aç"
                                        } else {
                                            "Open in External Editor"
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::CopyRepoPath,
                                        if is_tr {
                                            "Depo Yolunu Kopyala"
                                        } else {
                                            "Copy Repository Path"
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Header("GITHUB".to_string()),
                                    ContextMenuItem::action(
                                        CommandId::OpenGitHubAuthDialog,
                                        if is_tr {
                                            "GitHub Giriş / Hesaplar..."
                                        } else {
                                            "GitHub Sign In / Accounts..."
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::OpenCloneFromGitHubDialog,
                                        if is_tr {
                                            "GitHub'dan Klonla..."
                                        } else {
                                            "Clone from GitHub..."
                                        },
                                        None,
                                        false,
                                    ),
                                ]
                                .into_iter()
                                .chain(this.can_publish_to_github().then(|| {
                                    ContextMenuItem::action(
                                        CommandId::OpenPublishGitHubDialog,
                                        if is_tr {
                                            "GitHub'a Yayınla..."
                                        } else {
                                            "Publish to GitHub..."
                                        },
                                        None,
                                        false,
                                    )
                                }))
                                .chain([
                                    ContextMenuItem::action(
                                        CommandId::OpenCreatePrDialog,
                                        if is_tr {
                                            "Pull Request Oluştur..."
                                        } else {
                                            "Create Pull Request..."
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::action(
                                        CommandId::ViewRepoOnGitHub,
                                        if is_tr {
                                            "GitHub'da Görüntüle ↗"
                                        } else {
                                            "View on GitHub ↗"
                                        },
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::action(
                                        CommandId::CheckForUpdates,
                                        crate::workspace::updater_ui::update_menu_label(
                                            &this.updater.state,
                                            locale,
                                        ),
                                        None,
                                        false,
                                    ),
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::action(
                                        CommandId::DiscardChangesConfirm,
                                        if is_tr {
                                            "Değişiklikleri Geri Al..."
                                        } else {
                                            "Discard Local Changes..."
                                        },
                                        None,
                                        true,
                                    ),
                                ])
                                .collect(),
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
