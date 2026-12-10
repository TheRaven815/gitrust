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
use crate::components::overlays::{CommandId, ContextMenuItem};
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
                    .flex()
                    .items_center()
                    .gap(px(4.0))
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
                    )
                    .child(
                        div()
                            .id("inspector-hide-btn")
                            .w(px(20.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.layout.inspector_dock = InspectorDock::Hidden;
                                    cx.notify();
                                }),
                            )
                            .child(render_ui_icon(UiIcon::Close, 10.0, palette.muted.gpui())),
                    ),
            );

        let body = if self.history.selected_commit_indices.len() >= 2 {
            let sel_shas: Vec<String> = self
                .history
                .selected_commit_indices
                .iter()
                .filter_map(|&i| self.history.commits.get(i).map(|c| c.sha.clone()))
                .collect();
            let count = sel_shas.len();
            let is_tr = active_locale() == gitrust_core::Locale::Tr;
            let mut m_files = div().flex().flex_col().gap(px(2.0)).w_full();
            let (adds, dels, file_cnt) =
                if let Some(ref summary) = self.history.multi_commit_summary {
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
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.text.gpui())
                                        .truncate()
                                        .child(f.path.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(10.5))
                                        .font_family(crate::theme::active_code_font())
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

            // Batch cherry-pick replays oldest -> newest; batch revert stays newest -> oldest.
            let sel_shas_for_cmp = sel_shas.clone();
            let mut cp_shas = sel_shas.clone();
            cp_shas.reverse();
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
                        .font_family(crate::theme::active_code_font())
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
                        ))
                        .when(count == 2, |el| {
                            let left = sel_shas_for_cmp[1].clone();
                            let right = sel_shas_for_cmp[0].clone();
                            el.child(Self::action_chip(
                                "multi-act-cmp2",
                                if is_tr {
                                    "2 Commit'i Karşılaştır"
                                } else {
                                    "Compare 2 Commits"
                                },
                                false,
                                false,
                                cx.listener(move |this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::OpenCompareTab {
                                            left: left.clone(),
                                            right: right.clone(),
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                        }),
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
                        .font_family(crate::theme::active_code_font())
                        .text_color(fg)
                        .child(ref_name.clone()),
                );
            }

            let active_parent_idx = self
                .history
                .selected_commit_parent_idx
                .filter(|&i| i < commit.parent_diffs.len());
            let active_parent_sha =
                active_parent_idx.and_then(|i| commit.parent_diffs.get(i).map(|(p, _)| p.clone()));
            let displayed_files = active_parent_idx
                .and_then(|i| {
                    commit
                        .parent_diffs
                        .get(i)
                        .map(|(_, files)| files.as_slice())
                })
                .unwrap_or(&commit.changed_files);
            let displayed_files_count = displayed_files.len();
            let is_tr = active_locale() == gitrust_core::Locale::Tr;

            let mut files_col = div().flex().flex_col().gap(px(2.0)).w_full();
            for (idx, file) in displayed_files.iter().enumerate() {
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
                let is_active_file = self.center_tab == CenterTab::CommitDiff
                    && idx == self.history.selected_commit_file_idx;
                let file_path = file.path.clone();
                let file_path_ctx = file.path.clone();
                let sha_ctx = commit.sha.clone();
                let parent_ctx = active_parent_sha.clone();
                let is_merge_commit = commit.parents.len() > 1;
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
                        .px(px(6.0))
                        .py(px(4.0))
                        .rounded(px(4.0))
                        .bg(if is_active_file {
                            palette.select_soft.gpui()
                        } else {
                            gpui::rgba(0x00_00_00_00)
                        })
                        .border_1()
                        .border_color(if is_active_file {
                            palette.active_border.gpui()
                        } else {
                            gpui::rgba(0x00_00_00_00)
                        })
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .flex()
                        .flex_col()
                        .gap(px(1.5))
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
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                let x: f32 = ev.position.x.into();
                                let y: f32 = ev.position.y.into();
                                let mut items = vec![
                                    ContextMenuItem::Header(file_path_ctx.clone()),
                                    ContextMenuItem::Action {
                                        id: CommandId::CherryPickCommitFile {
                                            commit_sha: sha_ctx.clone(),
                                            path: file_path_ctx.clone(),
                                            parent_sha: parent_ctx.clone(),
                                        },
                                        label: if is_tr {
                                            "Seçili Dosya Değişikliğini Cherry-Pick Yap".to_string()
                                        } else {
                                            "Cherry-Pick File Changes to Working Tree".to_string()
                                        },
                                        shortcut: None,
                                        danger: false,
                                        enabled: true,
                                        subtitle: None,
                                        checked: None,
                                    },
                                    ContextMenuItem::Action {
                                        id: CommandId::RevertCommitFile {
                                            commit_sha: sha_ctx.clone(),
                                            path: file_path_ctx.clone(),
                                            parent_sha: parent_ctx.clone(),
                                        },
                                        label: if is_tr {
                                            "Seçili Dosya Değişikliğini Revert Et".to_string()
                                        } else {
                                            "Revert File Changes in Working Tree".to_string()
                                        },
                                        shortcut: None,
                                        danger: false,
                                        enabled: true,
                                        subtitle: None,
                                        checked: None,
                                    },
                                    ContextMenuItem::Action {
                                        id: CommandId::GetFileFromRevision {
                                            commit_sha: sha_ctx.clone(),
                                            path: file_path_ctx.clone(),
                                        },
                                        label: if is_tr {
                                            "Bu Revizyondaki Dosyayı Al (Get from Revision)"
                                                .to_string()
                                        } else {
                                            "Get File from This Revision".to_string()
                                        },
                                        shortcut: None,
                                        danger: false,
                                        enabled: true,
                                        subtitle: None,
                                        checked: None,
                                    },
                                    ContextMenuItem::Separator,
                                    ContextMenuItem::Action {
                                        id: CommandId::CompareRevisionFileWithLocal {
                                            commit_sha: sha_ctx.clone(),
                                            path: file_path_ctx.clone(),
                                            before_commit: false,
                                        },
                                        label: if is_tr {
                                            "Yerel Dosya ile Karşılaştır".to_string()
                                        } else {
                                            "Compare with Local".to_string()
                                        },
                                        shortcut: None,
                                        danger: false,
                                        enabled: true,
                                        subtitle: None,
                                        checked: None,
                                    },
                                    ContextMenuItem::Action {
                                        id: CommandId::CompareRevisionFileWithLocal {
                                            commit_sha: sha_ctx.clone(),
                                            path: file_path_ctx.clone(),
                                            before_commit: true,
                                        },
                                        label: if is_tr {
                                            "Commit Öncesini Yerel Dosya ile Karşılaştır"
                                                .to_string()
                                        } else {
                                            "Compare Before Commit with Local".to_string()
                                        },
                                        shortcut: None,
                                        danger: false,
                                        enabled: true,
                                        subtitle: None,
                                        checked: None,
                                    },
                                    ContextMenuItem::Action {
                                        id: CommandId::OpenRepositoryFileVersion {
                                            commit_sha: sha_ctx.clone(),
                                            path: file_path_ctx.clone(),
                                        },
                                        label: if is_tr {
                                            "Depo Sürümünü Aç (Salt Okunur)".to_string()
                                        } else {
                                            "Open Repository Version".to_string()
                                        },
                                        shortcut: None,
                                        danger: false,
                                        enabled: true,
                                        subtitle: None,
                                        checked: None,
                                    },
                                    ContextMenuItem::Action {
                                        id: CommandId::CopyPatchFromCommitFile {
                                            commit_sha: sha_ctx.clone(),
                                            path: file_path_ctx.clone(),
                                            parent_sha: parent_ctx.clone(),
                                        },
                                        label: if is_tr {
                                            "Yama (Patch) Oluştur & Panoya Kopyala".to_string()
                                        } else {
                                            "Create Patch (Copy to Clipboard)".to_string()
                                        },
                                        shortcut: None,
                                        danger: false,
                                        enabled: true,
                                        subtitle: None,
                                        checked: None,
                                    },
                                ];
                                if !is_merge_commit {
                                    items.push(ContextMenuItem::Separator);
                                    items.push(ContextMenuItem::Action {
                                        id: CommandId::OpenExtractCommitFileDialog {
                                            commit_sha: sha_ctx.clone(),
                                            path: file_path_ctx.clone(),
                                        },
                                        label: if is_tr {
                                            "Değişikliği Ayrı Commit'e Ayır (Extract)..."
                                                .to_string()
                                        } else {
                                            "Extract Changes to Separate Commit...".to_string()
                                        },
                                        shortcut: None,
                                        danger: false,
                                        enabled: true,
                                        subtitle: None,
                                        checked: None,
                                    });
                                    items.push(ContextMenuItem::Action {
                                        id: CommandId::DropCommitFile {
                                            commit_sha: sha_ctx.clone(),
                                            path: file_path_ctx.clone(),
                                        },
                                        label: if is_tr {
                                            "Dosya Değişikliğini Commit'ten Düşür (Drop)"
                                                .to_string()
                                        } else {
                                            "Drop Changes from Commit".to_string()
                                        },
                                        shortcut: None,
                                        danger: true,
                                        enabled: true,
                                        subtitle: None,
                                        checked: None,
                                    });
                                }
                                this.open_context_menu(x, y, items, cx);
                            }),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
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
                                                .font_family(crate::theme::active_code_font())
                                                .text_color(icon_color)
                                                .child(icon.badge),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .truncate()
                                                .text_xs()
                                                .font_weight(if is_active_file {
                                                    gpui::FontWeight::SEMIBOLD
                                                } else {
                                                    gpui::FontWeight::NORMAL
                                                })
                                                .text_color(palette.text.gpui())
                                                .child(file_name),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .flex_shrink_0()
                                        .text_size(px(11.0))
                                        .font_family(crate::theme::active_code_font())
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
                        )
                        .when_some(parent_dir, |el, dir| {
                            el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .pl(px(25.0))
                                    .flex()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(10.5))
                                            .text_color(palette.subtle.gpui())
                                            .child(dir),
                                    ),
                            )
                        }),
                );
            }

            let parents_text = if commit.parents.is_empty() {
                "root".to_string()
            } else {
                commit.parents.join("  ")
            };

            let sha_actions = commit.sha.clone();
            let mut containing_row = div().flex().flex_wrap().gap(px(3.0));
            for br in commit.containing_branches.iter().take(12) {
                containing_row = containing_row.child(
                    div()
                        .px(px(5.0))
                        .py(px(0.5))
                        .rounded(px(3.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .text_size(px(10.0))
                        .font_family(crate::theme::active_code_font())
                        .text_color(palette.muted.gpui())
                        .child(br.clone()),
                );
            }
            for tg in commit.containing_tags.iter().take(8) {
                containing_row = containing_row.child(
                    div()
                        .px(px(5.0))
                        .py(px(0.5))
                        .rounded(px(3.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .text_size(px(10.0))
                        .font_family(crate::theme::active_code_font())
                        .text_color(palette.warning.gpui())
                        .child(format!("tag:{tg}")),
                );
            }
            let has_containing =
                !commit.containing_branches.is_empty() || !commit.containing_tags.is_empty();
            let has_body = !commit.body.trim().is_empty();
            let has_merge_parents = commit.parent_diffs.len() > 1;
            let mut parent_tabs_row = div().flex().flex_wrap().gap(px(4.0));
            if has_merge_parents {
                let combined_active = active_parent_idx.is_none();
                parent_tabs_row = parent_tabs_row.child(
                    div()
                        .id("insp-parent-all")
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(if combined_active {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if combined_active {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_size(px(10.5))
                        .text_color(if combined_active {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.history.selected_commit_parent_idx = None;
                                this.history.selected_commit_file_idx = 0;
                                cx.notify();
                            }),
                        )
                        .child(if is_tr { "Birleşik" } else { "Combined" }),
                );
                for (p_idx, (p_sha, p_files)) in commit.parent_diffs.iter().enumerate() {
                    let p_active = active_parent_idx == Some(p_idx);
                    let short_p: String = p_sha.chars().take(7).collect();
                    parent_tabs_row = parent_tabs_row.child(
                        div()
                            .id(("insp-parent-tab", p_idx))
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(if p_active {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(if p_active {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .text_size(px(10.5))
                            .font_family(crate::theme::active_code_font())
                            .text_color(if p_active {
                                palette.primary.gpui()
                            } else {
                                palette.muted.gpui()
                            })
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.history.selected_commit_parent_idx = Some(p_idx);
                                    this.history.selected_commit_file_idx = 0;
                                    if this.center_tab == CenterTab::CommitDiff {
                                        this.reload_active_diff(true, cx);
                                    } else {
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(format!("P{} {short_p} ({})", p_idx + 1, p_files.len())),
                    );
                }
            }

            div()
                .id("inspector-scroll-body")
                .flex_1()
                .min_h_0()
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .overflow_y_scroll()
                // Commit subject
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.text.gpui())
                        .child(commit.summary.clone()),
                )
                // Full commit message body (when present)
                .when(has_body, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .w_full()
                            .p(px(6.0))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_size(px(11.0))
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.muted.gpui())
                            .child(commit.body.clone()),
                    )
                })
                // Author · relative time + copyable SHA on one compact row
                .child(
                    div()
                        .flex_shrink_0()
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
                                .font_family(crate::theme::active_code_font())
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
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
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
                                        .font_family(crate::theme::active_code_font())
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
                        })
                        .when(has_containing, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(10.5))
                                            .text_color(palette.subtle.gpui())
                                            .child(if is_tr { "İçeren:" } else { "In:" }),
                                    )
                                    .child(containing_row),
                            )
                        }),
                )
                // Clean single-row action bar (primary actions + structured Actions dropdown)
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .id("insp-act-diff")
                                .flex_1()
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(5.0))
                                .bg(if self.center_tab == CenterTab::CommitDiff {
                                    palette.select_soft.gpui()
                                } else {
                                    palette.card.gpui()
                                })
                                .border_1()
                                .border_color(if self.center_tab == CenterTab::CommitDiff {
                                    palette.active_border.gpui()
                                } else {
                                    palette.border.gpui()
                                })
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(palette.text.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.center_tab = CenterTab::CommitDiff;
                                        if this.active_commit_diff.is_none() {
                                            this.reload_active_diff(true, cx);
                                        } else {
                                            cx.notify();
                                        }
                                    }),
                                )
                                .child(strings.action_open_diff),
                        )
                        .when(self.active_github_remote.is_some(), |el| {
                            el.child(
                                div()
                                    .id("insp-act-github")
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .rounded(px(5.0))
                                    .bg(palette.card.gpui())
                                    .border_1()
                                    .border_color(palette.border.gpui())
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(4.0))
                                    .text_size(px(11.0))
                                    .text_color(palette.primary.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.execute_command(
                                                CommandId::ViewCommitOnGitHub,
                                                window,
                                                cx,
                                            );
                                        }),
                                    )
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
                                .id("insp-act-more-menu")
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(5.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(4.0))
                                .text_size(px(11.0))
                                .text_color(palette.text.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                        let sha = sha_actions.clone();
                                        let items = vec![
                                            ContextMenuItem::Header(if is_tr {
                                                "COMMIT İŞLEMLERİ".to_string()
                                            } else {
                                                "COMMIT ACTIONS".to_string()
                                            }),
                                            ContextMenuItem::Action {
                                                id: CommandId::OpenSmartPushDialog(Some(
                                                    sha.clone(),
                                                )),
                                                label: if is_tr {
                                                    "Bu Commit'e Kadar Push...".to_string()
                                                } else {
                                                    "Push Up to Here...".to_string()
                                                },
                                                shortcut: None,
                                                danger: false, enabled: true, subtitle: None, checked: None, },
                                            ContextMenuItem::Action {
                                                id: CommandId::OpenCherryPickDialog(vec![
                                                    sha.clone(),
                                                ]),
                                                label: if is_tr {
                                                    "Cherry-pick Uygula...".to_string()
                                                } else {
                                                    "Cherry-pick Commit...".to_string()
                                                },
                                                shortcut: None,
                                                danger: false, enabled: true, subtitle: None, checked: None, },
                                            ContextMenuItem::Action {
                                                id: CommandId::OpenRevertDialog(vec![sha.clone()]),
                                                label: if is_tr {
                                                    "Geri Al (Revert)...".to_string()
                                                } else {
                                                    "Revert Commit...".to_string()
                                                },
                                                shortcut: None,
                                                danger: false, enabled: true, subtitle: None, checked: None, },
                                            ContextMenuItem::Separator,
                                            ContextMenuItem::Header(if is_tr {
                                                "GEÇMİŞİ DÜZENLE".to_string()
                                            } else {
                                                "REWRITE HISTORY".to_string()
                                            }),
                                            ContextMenuItem::Action {
                                                id: CommandId::OpenInteractiveRebaseDialog(
                                                    sha.clone(),
                                                ),
                                                label: if is_tr {
                                                    "Etkileşimli Rebase (Rebase -i)...".to_string()
                                                } else {
                                                    "Interactive Rebase (Rebase -i)...".to_string()
                                                },
                                                shortcut: None,
                                                danger: false, enabled: true, subtitle: None, checked: None, },
                                            ContextMenuItem::Action {
                                                id: CommandId::OpenResetDialog(sha),
                                                label: if is_tr {
                                                    "Bu Commit'e Sıfırla (Reset)...".to_string()
                                                } else {
                                                    "Reset Branch to Here...".to_string()
                                                },
                                                shortcut: None,
                                                danger: true, enabled: true, subtitle: None, checked: None, },
                                        ];
                                        let x: f32 = ev.position.x.into();
                                        let y: f32 = ev.position.y.into();
                                        this.open_context_menu(x, y + 14.0, items, cx);
                                    }),
                                )
                                .child(if is_tr { "İşlemler" } else { "Actions" })
                                .child(render_ui_icon(
                                    UiIcon::ChevronDown,
                                    10.0,
                                    palette.muted.gpui(),
                                )),
                        ),
                )
                // Changed files header + list
                .child(
                    div()
                        .flex_shrink_0()
                        .pt(px(6.0))
                        .border_t_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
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
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(999.0))
                                        .bg(palette.card.gpui())
                                        .text_color(palette.muted.gpui())
                                        .child(format!("{displayed_files_count}")),
                                ),
                        )
                        .when(has_merge_parents, |el| el.child(parent_tabs_row))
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
}
