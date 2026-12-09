//! Dockable Commit Inspector Panel (Right or Bottom):
//! Displays selected commit subject, author avatar, relative timestamp, copyable SHA, parents,
//! branch/tag badges, quick action buttons, and changed-file list with color-coded vector icons.

#[cfg(feature = "gui")]
use gpui::{
    ClipboardItem, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::active_locale;

#[cfg(feature = "gui")]
use crate::components::status_bar::NoticeLevel;
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::icons::icon_for_path;
#[cfg(feature = "gui")]
use crate::strings::UiStrings;
#[cfg(feature = "gui")]
use crate::theme::{ColorToken, active_palette, author_avatar_color, author_initials};
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::{CenterTab, FileChangeStatus, InspectorDock, RefKind};

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_inspector_panel(
        &mut self,
        dock: InspectorDock,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());
        let selected_commit = self.selected_commit().cloned();
        let is_dark = palette.resolved.is_dark();

        let dock_toggle_label = match dock {
            InspectorDock::Right => strings.inspector_dock_bottom,
            InspectorDock::Bottom | InspectorDock::Hidden => strings.inspector_dock_right,
        };

        let header = div()
            .w_full()
            .h(px(28.0))
            .px(px(8.0))
            .bg(palette.sidebar_bg.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.text.gpui())
                    .child(strings.inspector_title),
            )
            .child(
                div()
                    .id("inspector-dock-toggle")
                    .px(px(5.0))
                    .py(px(1.5))
                    .rounded(px(4.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .text_size(px(11.0))
                    .text_color(palette.muted.gpui())
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.toggle_inspector_dock(cx)),
                    )
                    .child(dock_toggle_label),
            );

        let body = if self.selected_commit_indices.len() >= 2 {
            let sel_shas: Vec<String> = self
                .selected_commit_indices
                .iter()
                .filter_map(|&i| self.commits.get(i).map(|c| c.sha.clone()))
                .collect();
            let count = sel_shas.len();
            let is_tr = active_locale() == gitrust_core::Locale::Tr;
            let mut m_files = div().flex().flex_col().gap(px(2.0)).w_full();
            let (adds, dels, file_cnt) = if let Some(ref summary) = self.multi_commit_summary {
                for (i, f) in summary.files.iter().enumerate() {
                    let fp = f.path.clone();
                    m_files = m_files.child(
                        div()
                            .id(("multi-insp-file", i))
                            .px(px(5.0))
                            .py(px(2.5))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.open_multi_commit_file_diff(&fp, cx);
                                }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_family("JetBrains Mono")
                                    .text_color(palette.text.gpui())
                                    .truncate()
                                    .child(f.path.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(10.5))
                                    .font_family("JetBrains Mono")
                                    .text_color(palette.subtle.gpui())
                                    .child(format!("+{} -{}", f.additions, f.deletions)),
                            ),
                    );
                }
                (
                    summary.total_additions,
                    summary.total_deletions,
                    summary.files.len(),
                )
            } else {
                (0, 0, 0)
            };

            let cp_shas = sel_shas.clone();
            let rv_shas = sel_shas;

            div()
                .id("inspector-multi-scroll")
                .flex_1()
                .min_h_0()
                .p(px(8.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .overflow_y_scroll()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(palette.primary.gpui())
                        .child(if is_tr {
                            format!("{count} Commit Seçili (Birleşik Net Diff)")
                        } else {
                            format!("{count} Commits Selected (Combined Net Diff)")
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .font_family("JetBrains Mono")
                        .text_color(palette.muted.gpui())
                        .child(format!("{file_cnt} files · +{adds} -{dels}")),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.0))
                        .child(Self::action_chip(
                            "multi-act-cp",
                            if is_tr {
                                "Toplu Cherry-Pick"
                            } else {
                                "Batch Cherry-Pick"
                            },
                            true,
                            false,
                            cx.listener(move |this, _, window, cx| {
                                this.execute_command(
                                    crate::components::overlays::CommandId::OpenCherryPickDialog(
                                        cp_shas.clone(),
                                    ),
                                    window,
                                    cx,
                                );
                            }),
                        ))
                        .child(Self::action_chip(
                            "multi-act-rev",
                            if is_tr {
                                "Toplu Revert"
                            } else {
                                "Batch Revert"
                            },
                            false,
                            true,
                            cx.listener(move |this, _, window, cx| {
                                this.execute_command(
                                    crate::components::overlays::CommandId::OpenRevertDialog(
                                        rv_shas.clone(),
                                    ),
                                    window,
                                    cx,
                                );
                            }),
                        )),
                )
                .child(m_files)
        } else if let Some(commit) = selected_commit {
            let avatar_bg = author_avatar_color(palette, &commit.author);
            let initials = author_initials(&commit.author);
            let sha_full = commit.sha.clone();
            let short_sha = commit.short_sha.clone();

            let mut refs_row = div().flex().flex_wrap().gap(px(3.0));
            for (kind, ref_name) in &commit.refs {
                let (bg, fg) = match kind {
                    RefKind::Head => (palette.select_soft.gpui(), palette.primary.gpui()),
                    RefKind::Local => (palette.card.gpui(), palette.text.gpui()),
                    RefKind::Remote => (palette.diff.mod_line_bg.gpui(), palette.remote.gpui()),
                    RefKind::Tag => (palette.card.gpui(), palette.warning.gpui()),
                };
                refs_row = refs_row.child(
                    div()
                        .px(px(5.0))
                        .py(px(0.5))
                        .rounded(px(3.0))
                        .bg(bg)
                        .border_1()
                        .border_color(palette.border.gpui())
                        .text_size(px(10.5))
                        .font_family("JetBrains Mono")
                        .text_color(fg)
                        .child(ref_name.clone()),
                );
            }

            let mut files_col = div().flex().flex_col().gap(px(1.5)).w_full();
            for (idx, file) in commit.changed_files.iter().enumerate() {
                let icon = icon_for_path(&file.path);
                let icon_color = ColorToken::rgb(icon.hex_for_theme(is_dark)).gpui();
                let status_color = match file.status {
                    FileChangeStatus::Added => palette.success.gpui(),
                    FileChangeStatus::Deleted | FileChangeStatus::Conflicted => {
                        palette.danger.gpui()
                    }
                    FileChangeStatus::Untracked => palette.warning.gpui(),
                    FileChangeStatus::Modified | FileChangeStatus::Renamed => palette.remote.gpui(),
                };
                let file_path = file.path.clone();
                let (parent_dir, file_name) = match file.path.rsplit_once('/') {
                    Some((dir, name)) => (Some(dir.to_string()), name.to_string()),
                    None => (None, file.path.clone()),
                };
                let status_bar_hover = self.status_bar.clone();
                files_col = files_col.child(
                    div()
                        .id(("inspector-file", idx))
                        .w_full()
                        .min_w_0()
                        .px(px(5.0))
                        .py(px(2.5))
                        .rounded(px(4.0))
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(5.0))
                        .overflow_hidden()
                        .cursor_pointer()
                        .on_hover(move |hovered, _, cx| {
                            let hint =
                                hovered.then(|| format!("{} ({})", file_path, icon.language));
                            status_bar_hover.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                this.open_commit_file_diff(idx, ev.click_count >= 2, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .min_w_0()
                                .flex_1()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w(px(20.0))
                                        .h(px(15.0))
                                        .flex_shrink_0()
                                        .rounded(px(3.0))
                                        .bg(palette.card.gpui())
                                        .border_1()
                                        .border_color(palette.border.gpui())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.0))
                                        .font_family("JetBrains Mono")
                                        .text_color(icon_color)
                                        .child(icon.badge),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .min_w_0()
                                        .flex_1()
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .flex_shrink_0()
                                                .child(file_name),
                                        )
                                        .when_some(parent_dir, |el, dir| {
                                            el.child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .overflow_hidden()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(palette.subtle.gpui())
                                                    .child(dir),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .flex_shrink_0()
                                .text_xs()
                                .font_family("JetBrains Mono")
                                .child(
                                    div()
                                        .text_color(palette.success.gpui())
                                        .child(format!("+{}", file.additions)),
                                )
                                .child(
                                    div()
                                        .text_color(palette.danger.gpui())
                                        .child(format!("-{}", file.deletions)),
                                )
                                .child(
                                    div()
                                        .w(px(14.0))
                                        .flex()
                                        .justify_center()
                                        .text_color(status_color)
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .child(file.status.badge()),
                                ),
                        ),
                );
            }

            let parents_text = if commit.parents.is_empty() {
                "root".to_string()
            } else {
                commit.parents.join("  ")
            };

            div()
                .id("inspector-scroll-body")
                .flex_1()
                .min_h_0()
                .p(px(8.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .overflow_y_scroll()
                // Commit subject
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.text.gpui())
                        .child(commit.summary.clone()),
                )
                // Author · relative time + copyable SHA on one compact row
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .w(px(18.0))
                                        .h(px(18.0))
                                        .flex_shrink_0()
                                        .rounded(px(999.0))
                                        .bg(avatar_bg.gpui())
                                        .text_color(gpui::rgb(0xFF_FF_FF))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(9.5))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .child(initials),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .min_w_0()
                                        .flex_1()
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .truncate()
                                                .child(commit.author.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(palette.subtle.gpui())
                                                .flex_shrink_0()
                                                .child(format!("· {}", commit.relative_time)),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("inspector-copy-sha")
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .font_family("JetBrains Mono")
                                .text_size(px(11.0))
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            sha_full.clone(),
                                        ));
                                        let msg = format!("{}: {}", strings.inspector_copy_sha, short_sha);
                                        this.status_bar.update(cx, |bar, cx| {
                                            bar.push_notice(NoticeLevel::Success, msg, cx);
                                        });
                                    }),
                                )
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .flex_shrink_0()
                                .child(commit.short_sha.clone())
                                .child(render_ui_icon(UiIcon::Copy, 11.0, palette.primary.gpui())),
                        ),
                )
                // Parents & Refs
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.5))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(px(11.0))
                                .child(
                                    div()
                                        .text_color(palette.subtle.gpui())
                                        .child(format!("{}:", strings.inspector_parents)),
                                )
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_color(palette.muted.gpui())
                                        .child(parents_text),
                                ),
                        )
                        .when(!commit.refs.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(palette.subtle.gpui())
                                            .child(format!("{}:", strings.inspector_refs)),
                                    )
                                    .child(refs_row),
                            )
                        }),
                )
                // Quick action buttons
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.0))
                        .child(Self::inspector_action_btn("insp-act-diff", strings.action_open_diff, CenterTab::CommitDiff, cx))
                        .child(
                            div()
                                .id("insp-act-push-upto")
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .text_size(px(11.0))
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    {
                                        let sha_push = commit.sha.clone();
                                        cx.listener(move |this, _, window, cx| {
                                            this.execute_command(
                                                crate::components::overlays::CommandId::OpenSmartPushDialog(Some(sha_push.clone())),
                                                window,
                                                cx,
                                            );
                                        })
                                    },
                                )
                                .child(if active_locale() == gitrust_core::Locale::Tr {
                                    "Buraya Push"
                                } else {
                                    "Push up to here"
                                }),
                        )
                        .child(Self::action_chip(
                            "insp-act-cp",
                            strings.action_cherry_pick,
                            false,
                            false,
                            {
                                let sha_cp = commit.sha.clone();
                                cx.listener(move |this, _, window, cx| {
                                    this.execute_command(
                                        crate::components::overlays::CommandId::OpenCherryPickDialog(
                                            vec![sha_cp.clone()],
                                        ),
                                        window,
                                        cx,
                                    );
                                })
                            },
                        ))
                        .child(Self::action_chip(
                            "insp-act-rev",
                            strings.action_revert,
                            false,
                            false,
                            {
                                let sha_rev = commit.sha.clone();
                                cx.listener(move |this, _, window, cx| {
                                    this.execute_command(
                                        crate::components::overlays::CommandId::OpenRevertDialog(
                                            vec![sha_rev.clone()],
                                        ),
                                        window,
                                        cx,
                                    );
                                })
                            },
                        ))
                        .child(Self::action_chip(
                            "insp-act-rebase",
                            "Rebase -i",
                            false,
                            false,
                            {
                                let sha_rb = commit.sha.clone();
                                cx.listener(move |this, _, window, cx| {
                                    this.execute_command(
                                        crate::components::overlays::CommandId::OpenInteractiveRebaseDialog(
                                            sha_rb.clone(),
                                        ),
                                        window,
                                        cx,
                                    );
                                })
                            },
                        ))
                        .child(Self::action_chip(
                            "insp-act-reset",
                            "Reset...",
                            false,
                            true,
                            {
                                let sha_rs = commit.sha.clone();
                                cx.listener(move |this, _, window, cx| {
                                    this.execute_command(
                                        crate::components::overlays::CommandId::OpenResetDialog(
                                            sha_rs.clone(),
                                        ),
                                        window,
                                        cx,
                                    );
                                })
                            },
                        ))
                        .when(self.active_github_remote.is_some(), |el| {
                            el.child(
                                div()
                                    .id("insp-act-github")
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .bg(palette.card.gpui())
                                    .border_1()
                                    .border_color(palette.border.gpui())
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .text_size(px(11.0))
                                    .text_color(palette.primary.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.execute_command(
                                                crate::components::overlays::CommandId::ViewCommitOnGitHub,
                                                window,
                                                cx,
                                            );
                                        }),
                                    )
                                    .flex()
                                    .items_center()
                                    .gap(px(3.0))
                                    .child("GitHub")
                                    .child(render_ui_icon(
                                        UiIcon::ExternalLink,
                                        10.0,
                                        palette.primary.gpui(),
                                    )),
                            )
                        }),
                )
                // Changed files header + list
                .child(
                    div()
                        .pt(px(5.0))
                        .border_t_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(px(11.0))
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.muted.gpui())
                                        .child(strings.inspector_changed_files),
                                )
                                .child(
                                    div()
                                        .px(px(5.0))
                                        .py(px(0.5))
                                        .rounded(px(999.0))
                                        .bg(palette.card.gpui())
                                        .text_color(palette.muted.gpui())
                                        .child(format!("{}", commit.changed_files.len())),
                                ),
                        )
                        .child(files_col),
                )
        } else {
            let empty_msg = if active_locale() == gitrust_core::Locale::Tr {
                "İncelemek için geçmişten bir commit seçin."
            } else {
                "Select a commit from history to inspect its details."
            };
            div()
                .id("inspector-empty-body")
                .flex_1()
                .p(px(14.0))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(palette.subtle.gpui())
                .child(empty_msg)
        };

        let mut panel = div()
            .bg(palette.panel.gpui())
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(body);

        match dock {
            InspectorDock::Right => {
                panel = panel
                    .w(px(self.layout.inspector_width))
                    .h_full()
                    .border_l_1()
                    .border_color(palette.border.gpui());
            }
            InspectorDock::Bottom => {
                panel = panel
                    .w_full()
                    .h(px(self.layout.inspector_height))
                    .border_t_1()
                    .border_color(palette.border.gpui());
            }
            InspectorDock::Hidden => {}
        }

        panel
    }

    fn inspector_action_btn(
        id: &'static str,
        label: &'static str,
        target_tab: CenterTab,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        div()
            .id(id)
            .px(px(6.0))
            .py(px(2.0))
            .rounded(px(4.0))
            .bg(palette.card.gpui())
            .border_1()
            .border_color(palette.border.gpui())
            .hover(|s| s.bg(palette.hover.gpui()))
            .text_size(px(11.0))
            .text_color(palette.text.gpui())
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.center_tab = target_tab;
                    this.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Info, label, cx);
                    });
                    cx.notify();
                }),
            )
            .child(label)
    }
}
