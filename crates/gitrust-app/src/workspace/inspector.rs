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
use crate::components::virtual_list::build_virtual_list;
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
            let (adds, dels, file_cnt) =
                if let Some(ref summary) = self.history.multi_commit_summary {
                    (
                        summary.total_additions,
                        summary.total_deletions,
                        summary.files.len(),
                    )
                } else {
                    (0, 0, 0)
                };
            let m_files = div()
                .id("inspector-multi-files-scroll")
                .flex_1()
                .min_h_0()
                .p(px(6.0))
                .overflow_hidden()
                .child(build_virtual_list(
                    "inspector-multi-files-vlist",
                    file_cnt,
                    &self.history.inspector_multi_files_list_state,
                    cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                        let palette = active_palette();
                        let mut items = Vec::with_capacity(range.len());
                        let Some(summary) = this.history.multi_commit_summary.as_ref() else {
                            return items;
                        };
                        for i in range {
                            let Some(f) = summary.files.get(i) else {
                                continue;
                            };
                            let fp = f.path.clone();
                            let icon = icon_for_path(&f.path);
                            let icon_color = ColorToken::rgb(icon.hex_for_theme(is_dark)).gpui();
                            let (parent_dir, file_name) = match f.path.rsplit_once('/') {
                                Some((dir, name)) => (Some(dir.to_string()), name.to_string()),
                                None => (None, f.path.clone()),
                            };
                            items.push(
                                div()
                                    .w_full()
                                    .h(px(38.0))
                                    .pb(px(2.0))
                                    .child(
                                        div()
                                            .id(("multi-insp-file", i))
                                            .w_full()
                                            .h_full()
                                            .min_w_0()
                                            .px(px(6.0))
                                            .rounded(px(4.0))
                                            .hover(|s| s.bg(palette.hover.gpui()))
                                            .flex()
                                            .flex_col()
                                            .justify_center()
                                            .gap(px(1.0))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.open_multi_commit_file_diff(&fp, cx);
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
                                                            .gap(px(6.0))
                                                            .min_w_0()
                                                            .flex_1()
                                                            .child(render_ui_icon(
                                                                UiIcon::for_file_path(&f.path),
                                                                13.0,
                                                                icon_color,
                                                            ))
                                                            .child(
                                                                div()
                                                                    .min_w_0()
                                                                    .flex_1()
                                                                    .text_xs()
                                                                    .text_color(palette.text.gpui())
                                                                    .truncate()
                                                                    .child(file_name),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(4.0))
                                                            .flex_shrink_0()
                                                            .text_size(px(10.5))
                                                            .font_family(
                                                                crate::theme::active_code_font(),
                                                            )
                                                            .when(f.additions > 0, |el| {
                                                                el.child(
                                                                    div()
                                                                        .text_color(
                                                                            palette.success.gpui(),
                                                                        )
                                                                        .child(format!(
                                                                            "+{}",
                                                                            f.additions
                                                                        )),
                                                                )
                                                            })
                                                            .when(f.deletions > 0, |el| {
                                                                el.child(
                                                                    div()
                                                                        .text_color(
                                                                            palette.danger.gpui(),
                                                                        )
                                                                        .child(format!(
                                                                            "-{}",
                                                                            f.deletions
                                                                        )),
                                                                )
                                                            }),
                                                    ),
                                            )
                                            .when_some(parent_dir, |el, dir| {
                                                el.child(
                                                    div()
                                                        .pl(px(19.0))
                                                        .text_size(px(10.0))
                                                        .text_color(palette.subtle.gpui())
                                                        .truncate()
                                                        .child(dir),
                                                )
                                            }),
                                    ),
                            );
                        }
                        items
                    }),
                ));

            // Batch cherry-pick replays oldest -> newest; batch revert stays newest -> oldest.
            let sel_shas_for_cmp = sel_shas.clone();
            let mut cp_shas = sel_shas.clone();
            cp_shas.reverse();
            let rv_shas = sel_shas;

            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(
                    div()
                        .flex_shrink_0()
                        .p(px(10.0))
                        .border_b_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(palette.text.gpui())
                                .child(if is_tr {
                                    format!("{count} Commit Seçili")
                                } else {
                                    format!("{count} Commits Selected")
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(5.0))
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
                                            "Karşılaştır"
                                        } else {
                                            "Compare"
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
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(10.0))
                        .py(px(6.0))
                        .bg(palette.sidebar_bg.gpui())
                        .border_b_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(11.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.muted.gpui())
                                        .child(strings.inspector_changed_files),
                                )
                                .child(
                                    div()
                                        .px(px(5.0))
                                        .rounded(px(999.0))
                                        .bg(palette.card.gpui())
                                        .text_size(px(10.0))
                                        .text_color(palette.muted.gpui())
                                        .child(format!("{file_cnt}")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .font_family(crate::theme::active_code_font())
                                .text_size(px(10.5))
                                .child(
                                    div()
                                        .text_color(palette.success.gpui())
                                        .child(format!("+{adds}")),
                                )
                                .child(
                                    div()
                                        .text_color(palette.danger.gpui())
                                        .child(format!("-{dels}")),
                                ),
                        ),
                )
                .child(m_files)
        } else if let Some(commit) = selected_commit {
            let avatar_bg = author_avatar_color(palette, &commit.author);
            let initials = author_initials(&commit.author);
            let sha_full = commit.sha.clone();
            let short_sha = commit.short_sha.clone();

            let mut refs_row = div().flex().flex_wrap().gap(px(4.0));
            for (kind, ref_name) in commit.refs.iter().take(6) {
                let (bg, fg) = match kind {
                    RefKind::Head => (palette.select_soft.gpui(), palette.primary.gpui()),
                    RefKind::Local => (palette.card.gpui(), palette.text.gpui()),
                    RefKind::Remote => (palette.diff.mod_line_bg.gpui(), palette.remote.gpui()),
                    RefKind::Tag => (palette.card.gpui(), palette.warning.gpui()),
                };
                refs_row = refs_row.child(
                    div()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(bg)
                        .border_1()
                        .border_color(palette.border.gpui())
                        .text_size(px(10.0))
                        .font_family(crate::theme::active_code_font())
                        .text_color(fg)
                        .child(ref_name.clone()),
                );
            }
            if commit.refs.len() > 6 {
                refs_row = refs_row.child(
                    div()
                        .px(px(4.0))
                        .py(px(1.0))
                        .text_size(px(10.0))
                        .text_color(palette.subtle.gpui())
                        .child(format!("+{}", commit.refs.len() - 6)),
                );
            }

            let active_parent_idx = self
                .history
                .selected_commit_parent_idx
                .filter(|&i| i < commit.parent_diffs.len());
            let displayed_files = active_parent_idx
                .and_then(|i| {
                    commit
                        .parent_diffs
                        .get(i)
                        .map(|(_, files)| files.as_slice())
                })
                .unwrap_or(&commit.changed_files);
            let displayed_files_count = displayed_files.len();
            let total_adds: u32 = displayed_files.iter().map(|f| f.additions).sum();
            let total_dels: u32 = displayed_files.iter().map(|f| f.deletions).sum();
            let is_tr = active_locale() == gitrust_core::Locale::Tr;

            let files_vlist = build_virtual_list(
                "inspector-files-vlist",
                displayed_files_count,
                &self.history.inspector_files_list_state,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let palette = active_palette();
                    let mut items = Vec::with_capacity(range.len());
                    let Some(commit_ref) = this.selected_commit() else {
                        return items;
                    };
                    let active_parent = this
                        .history
                        .selected_commit_parent_idx
                        .filter(|&i| i < commit_ref.parent_diffs.len());
                    let parent_sha_opt = active_parent
                        .and_then(|i| commit_ref.parent_diffs.get(i).map(|(p, _)| p.clone()));
                    let files_slice = active_parent
                        .and_then(|i| {
                            commit_ref
                                .parent_diffs
                                .get(i)
                                .map(|(_, files)| files.as_slice())
                        })
                        .unwrap_or(&commit_ref.changed_files);
                    let commit_sha = commit_ref.sha.clone();
                    let is_merge_commit = commit_ref.parents.len() > 1;
                    for idx in range {
                        let Some(file) = files_slice.get(idx) else {
                            continue;
                        };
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
                        let is_active_file = this.center_tab == CenterTab::CommitDiff
                            && idx == this.history.selected_commit_file_idx;
                        let file_path = file.path.clone();
                        let file_path_ctx = file.path.clone();
                        let sha_ctx = commit_sha.clone();
                        let parent_ctx = parent_sha_opt.clone();
                        let (parent_dir, file_name) = match file.path.rsplit_once('/') {
                            Some((dir, name)) => (Some(dir.to_string()), name.to_string()),
                            None => (None, file.path.clone()),
                        };
                        let status_bar_hover = this.status_bar.clone();
                        items.push(
                            div()
                                .w_full()
                                .h(px(38.0))
                                .pb(px(2.0))
                                .child(
                                    div()
                                        .id(("inspector-file", idx))
                                        .w_full()
                                        .h_full()
                                        .min_w_0()
                                        .px(px(6.0))
                                        .rounded(px(5.0))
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
                                        .justify_center()
                                        .gap(px(1.5))
                                        .overflow_hidden()
                                        .cursor_pointer()
                                        .on_hover(move |hovered, _, cx| {
                                            let hint = hovered.then(|| {
                                                format!("{} ({})", file_path, icon.language)
                                            });
                                            status_bar_hover
                                                .update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                                    this.open_commit_file_diff(
                                                        idx,
                                                        ev.click_count >= 2,
                                                        cx,
                                                    );
                                                },
                                            ),
                                        )
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(
                                                move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                                    let x: f32 = ev.position.x.into();
                                                    let y: f32 = ev.position.y.into();
                                                    let mut ctx_items = vec![
                                                        ContextMenuItem::Header(
                                                            file_path_ctx.clone(),
                                                        ),
                                                        ContextMenuItem::Action {
                                                            id: CommandId::CherryPickCommitFile {
                                                                commit_sha: sha_ctx.clone(),
                                                                path: file_path_ctx.clone(),
                                                                parent_sha: parent_ctx.clone(),
                                                            },
                                                            label: if is_tr {
                                                                "Seçili Dosya Değişikliğini Cherry-Pick Yap"
                                                                    .to_string()
                                                            } else {
                                                                "Cherry-Pick File Changes to Working Tree"
                                                                    .to_string()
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
                                                                "Seçili Dosya Değişikliğini Revert Et"
                                                                    .to_string()
                                                            } else {
                                                                "Revert File Changes in Working Tree"
                                                                    .to_string()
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
                                                                "Bu Revizyondaki Dosyayı Al (Get from Revision)..."
                                                                    .to_string()
                                                            } else {
                                                                "Get File from This Revision..."
                                                                    .to_string()
                                                            },
                                                            shortcut: None,
                                                            danger: true,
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
                                                                "Yerel Dosya ile Karşılaştır"
                                                                    .to_string()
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
                                                                "Compare Before Commit with Local"
                                                                    .to_string()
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
                                                                "Depo Sürümünü Aç (Salt Okunur)"
                                                                    .to_string()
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
                                                                "Yama (Patch) Oluştur & Panoya Kopyala"
                                                                    .to_string()
                                                            } else {
                                                                "Create Patch (Copy to Clipboard)"
                                                                    .to_string()
                                                            },
                                                            shortcut: None,
                                                            danger: false,
                                                            enabled: true,
                                                            subtitle: None,
                                                            checked: None,
                                                        },
                                                    ];
                                                    if !is_merge_commit {
                                                        ctx_items.push(ContextMenuItem::Separator);
                                                        ctx_items.push(ContextMenuItem::Action {
                                                            id: CommandId::OpenExtractCommitFileDialog {
                                                                commit_sha: sha_ctx.clone(),
                                                                path: file_path_ctx.clone(),
                                                            },
                                                            label: if is_tr {
                                                                "Değişikliği Ayrı Commit'e Ayır (Extract)..."
                                                                    .to_string()
                                                            } else {
                                                                "Extract Changes to Separate Commit..."
                                                                    .to_string()
                                                            },
                                                            shortcut: None,
                                                            danger: false,
                                                            enabled: true,
                                                            subtitle: None,
                                                            checked: None,
                                                        });
                                                        ctx_items.push(ContextMenuItem::Action {
                                                            id: CommandId::DropCommitFile {
                                                                commit_sha: sha_ctx.clone(),
                                                                path: file_path_ctx.clone(),
                                                            },
                                                            label: if is_tr {
                                                                "Dosya Değişikliğini Commit'ten Düşür (Drop)..."
                                                                    .to_string()
                                                            } else {
                                                                "Drop Changes from Commit..."
                                                                    .to_string()
                                                            },
                                                            shortcut: None,
                                                            danger: true,
                                                            enabled: true,
                                                            subtitle: None,
                                                            checked: None,
                                                        });
                                                    }
                                                    this.open_context_menu(x, y, ctx_items, cx);
                                                },
                                            ),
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
                                                        .gap(px(6.0))
                                                        .min_w_0()
                                                        .flex_1()
                                                        .overflow_hidden()
                                                        .child(render_ui_icon(
                                                            UiIcon::for_file_path(&file.path),
                                                            13.5,
                                                            icon_color,
                                                        ))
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
                                                        .text_size(px(10.5))
                                                        .font_family(
                                                            crate::theme::active_code_font(),
                                                        )
                                                        .when(file.additions > 0, |el| {
                                                            el.child(
                                                                div()
                                                                    .text_color(
                                                                        palette.success.gpui(),
                                                                    )
                                                                    .child(format!(
                                                                        "+{}",
                                                                        file.additions
                                                                    )),
                                                            )
                                                        })
                                                        .when(file.deletions > 0, |el| {
                                                            el.child(
                                                                div()
                                                                    .text_color(
                                                                        palette.danger.gpui(),
                                                                    )
                                                                    .child(format!(
                                                                        "-{}",
                                                                        file.deletions
                                                                    )),
                                                            )
                                                        })
                                                        .child(
                                                            div()
                                                                .w(px(13.0))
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
                                                    .pl(px(19.5))
                                                    .flex()
                                                    .items_center()
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_size(px(10.0))
                                                            .text_color(palette.subtle.gpui())
                                                            .child(dir),
                                                    ),
                                            )
                                        }),
                                ),
                        );
                    }
                    items
                }),
            );

            let parents_text = if commit.parents.is_empty() {
                "root".to_string()
            } else {
                commit
                    .parents
                    .iter()
                    .map(|p| p.chars().take(7).collect::<String>())
                    .collect::<Vec<_>>()
                    .join(", ")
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
            let has_tech_details = !commit.parents.is_empty() || has_containing;
            let details_expanded = self.history.inspector_details_expanded;
            let trimmed_body = commit.body.trim();
            let has_body = !trimmed_body.is_empty();
            let body_expanded =
                self.history.expanded_commit_body_sha.as_deref() == Some(commit.sha.as_str());
            let approx_chars_per_line = match dock {
                InspectorDock::Right => {
                    ((self.layout.inspector_width - 36.0) / 6.8).clamp(24.0, 72.0) as usize
                }
                InspectorDock::Bottom | InspectorDock::Hidden => 64,
            };
            let (body_preview, body_is_long) =
                truncate_commit_body_preview(trimmed_body, 2, approx_chars_per_line);
            let body_sha_for_toggle = commit.sha.clone();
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

            let summary_section = div()
                .id("inspector-summary-section")
                .flex_shrink_0()
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                // Commit subject — clear primary visual anchor
                .child(
                    div()
                        .text_sm()
                        .line_height(px(18.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.text.gpui())
                        .child(commit.summary.clone()),
                )
                // Author · time + copyable short SHA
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
                                .gap(px(6.0))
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
                                .text_size(px(10.5))
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            sha_full.clone(),
                                        ));
                                        let msg = format!(
                                            "{}: {}",
                                            strings.inspector_copy_sha, short_sha
                                        );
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
                                .child(render_ui_icon(UiIcon::Copy, 10.5, palette.primary.gpui())),
                        ),
                )
                // Direct branch/tag badges only when present
                .when(!commit.refs.is_empty(), |el| el.child(refs_row))
                // Optional commit message body (2-line compact preview with toggle)
                .when(has_body, |el| {
                    let displayed_body = if body_expanded || !body_is_long {
                        trimmed_body.to_string()
                    } else {
                        body_preview.clone()
                    };
                    let toggle_sha = body_sha_for_toggle.clone();
                    el.child(
                        div()
                            .w_full()
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(5.0))
                            .bg(palette.sidebar_bg.gpui())
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(11.0))
                                    .line_height(px(15.5))
                                    .text_color(palette.muted.gpui())
                                    .child(displayed_body),
                            )
                            .when(body_is_long, |box_el| {
                                box_el.child(
                                    div()
                                        .id("inspector-body-toggle")
                                        .text_size(px(10.5))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(palette.primary.gpui())
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                if this
                                                    .history
                                                    .expanded_commit_body_sha
                                                    .as_deref()
                                                    == Some(toggle_sha.as_str())
                                                {
                                                    this.history.expanded_commit_body_sha = None;
                                                } else {
                                                    this.history.expanded_commit_body_sha =
                                                        Some(toggle_sha.clone());
                                                }
                                                cx.notify();
                                            }),
                                        )
                                        .child(if body_expanded {
                                            if is_tr { "Daha az ▴" } else { "Show less ▴" }
                                        } else if is_tr {
                                            "Devamını oku ▾"
                                        } else {
                                            "Read more ▾"
                                        }),
                                )
                            }),
                    )
                })
                // Compact primary action bar
                .child(
                    div()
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
                                .text_color(if self.center_tab == CenterTab::CommitDiff {
                                    palette.primary.gpui()
                                } else {
                                    palette.text.gpui()
                                })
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
                                    .px(px(7.0))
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
                                                danger: false,
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
                                            },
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
                                                danger: false,
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
                                            },
                                            ContextMenuItem::Action {
                                                id: CommandId::OpenRevertDialog(vec![sha.clone()]),
                                                label: if is_tr {
                                                    "Geri Al (Revert)...".to_string()
                                                } else {
                                                    "Revert Commit...".to_string()
                                                },
                                                shortcut: None,
                                                danger: false,
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
                                            },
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
                                                danger: false,
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
                                            },
                                            ContextMenuItem::Action {
                                                id: CommandId::OpenResetDialog(sha),
                                                label: if is_tr {
                                                    "Bu Commit'e Sıfırla (Reset)...".to_string()
                                                } else {
                                                    "Reset Branch to Here...".to_string()
                                                },
                                                shortcut: None,
                                                danger: true,
                                                enabled: true,
                                                subtitle: None,
                                                checked: None,
                                            },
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
                // Progressive disclosure for technical metadata (parents & containing branches/tags)
                .when(has_tech_details, |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id("inspector-tech-details-toggle")
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(10.5))
                                    .text_color(palette.subtle.gpui())
                                    .hover(|s| s.text_color(palette.text.gpui()))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.history.inspector_details_expanded =
                                                !this.history.inspector_details_expanded;
                                            cx.notify();
                                        }),
                                    )
                                    .child(render_ui_icon(
                                        if details_expanded {
                                            UiIcon::ChevronDown
                                        } else {
                                            UiIcon::ChevronRight
                                        },
                                        10.0,
                                        palette.subtle.gpui(),
                                    ))
                                    .child(if is_tr {
                                        "Teknik detaylar (ebeveynler ve dallar)"
                                    } else {
                                        "Technical details (parents & branches)"
                                    }),
                            )
                            .when(details_expanded, |d| {
                                d.child(
                                    div()
                                        .pl(px(14.0))
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_size(px(10.5))
                                                .child(
                                                    div()
                                                        .text_color(palette.subtle.gpui())
                                                        .child(format!(
                                                            "{}:",
                                                            strings.inspector_parents
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(
                                                            crate::theme::active_code_font(),
                                                        )
                                                        .text_color(palette.muted.gpui())
                                                        .child(parents_text),
                                                ),
                                        )
                                        .when(has_containing, |c| {
                                            c.child(
                                                div()
                                                    .flex()
                                                    .items_start()
                                                    .gap(px(5.0))
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_size(px(10.5))
                                                            .text_color(palette.subtle.gpui())
                                                            .child(if is_tr {
                                                                "İçeren:"
                                                            } else {
                                                                "In:"
                                                            }),
                                                    )
                                                    .child(containing_row),
                                            )
                                        }),
                                )
                            }),
                    )
                });

            let files_section = div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(10.0))
                        .py(px(6.0))
                        .bg(palette.sidebar_bg.gpui())
                        .border_b_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.muted.gpui())
                                        .child(strings.inspector_changed_files),
                                )
                                .child(
                                    div()
                                        .px(px(5.0))
                                        .rounded(px(999.0))
                                        .bg(palette.card.gpui())
                                        .text_size(px(10.0))
                                        .text_color(palette.muted.gpui())
                                        .child(format!("{displayed_files_count}")),
                                ),
                        )
                        .when(total_adds > 0 || total_dels > 0, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .font_family(crate::theme::active_code_font())
                                    .text_size(px(10.5))
                                    .when(total_adds > 0, |e| {
                                        e.child(
                                            div()
                                                .text_color(palette.success.gpui())
                                                .child(format!("+{total_adds}")),
                                        )
                                    })
                                    .when(total_dels > 0, |e| {
                                        e.child(
                                            div()
                                                .text_color(palette.danger.gpui())
                                                .child(format!("-{total_dels}")),
                                        )
                                    }),
                            )
                        }),
                )
                .when(has_merge_parents, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px(px(8.0))
                            .py(px(5.0))
                            .border_b_1()
                            .border_color(palette.border.gpui())
                            .child(parent_tabs_row),
                    )
                })
                .child(
                    div()
                        .id("inspector-files-scroll")
                        .flex_1()
                        .min_h_0()
                        .p(px(6.0))
                        .overflow_hidden()
                        .child(if displayed_files_count == 0 {
                            div()
                                .p(px(10.0))
                                .text_xs()
                                .text_color(palette.subtle.gpui())
                                .child(if is_tr {
                                    "Bu commit'te değişen dosya yok."
                                } else {
                                    "No changed files in this commit."
                                })
                                .into_any_element()
                        } else {
                            files_vlist.into_any_element()
                        }),
                );

            if dock == InspectorDock::Bottom {
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("inspector-bottom-summary")
                            .w(px(320.0))
                            .flex_shrink_0()
                            .h_full()
                            .border_r_1()
                            .border_color(palette.border.gpui())
                            .overflow_y_scroll()
                            .child(summary_section),
                    )
                    .child(files_section)
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("inspector-right-summary-scroll")
                            .flex_shrink_0()
                            .max_h(px(280.0))
                            .border_b_1()
                            .border_color(palette.border.gpui())
                            .overflow_y_scroll()
                            .child(summary_section),
                    )
                    .child(files_section)
            }
        } else {
            let empty_msg = if active_locale() == gitrust_core::Locale::Tr {
                "İncelemek için geçmişten bir commit seçin."
            } else {
                "Select a commit from history to inspect its details."
            };
            div()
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

/// Collapses a commit message body to at most `max_visual_lines` estimated wrapped lines
/// (using `chars_per_line` as the approximate wrap width), returning `(preview, was_truncated)`.
#[cfg(any(feature = "gui", test))]
pub(crate) fn truncate_commit_body_preview(
    body: &str,
    max_visual_lines: usize,
    chars_per_line: usize,
) -> (String, bool) {
    let trimmed = body.trim();
    if trimmed.is_empty() || max_visual_lines == 0 {
        return (String::new(), !trimmed.is_empty());
    }
    let width = chars_per_line.max(12);
    let mut out = Vec::new();
    let mut used_lines = 0usize;
    let lines: Vec<&str> = trimmed.lines().collect();

    for (idx, line) in lines.iter().enumerate() {
        let char_count = line.chars().count();
        let needed = char_count.max(1).div_ceil(width);
        let remaining_budget = max_visual_lines.saturating_sub(used_lines);

        if needed <= remaining_budget {
            out.push((*line).to_string());
            used_lines += needed;
            if used_lines >= max_visual_lines && idx + 1 < lines.len() {
                if let Some(last) = out.last_mut() {
                    let trimmed_last = last.trim_end();
                    *last = format!("{trimmed_last}…");
                }
                return (out.join("\n"), true);
            }
        } else {
            let max_chars = remaining_budget.saturating_mul(width).saturating_sub(1);
            if max_chars > 0 {
                let mut prefix: String = line.chars().take(max_chars).collect();
                if let Some(space_idx) = prefix.rfind(char::is_whitespace)
                    && space_idx >= max_chars / 2
                {
                    prefix.truncate(space_idx);
                }
                let clean = prefix.trim_end();
                if !clean.is_empty() {
                    out.push(format!("{clean}…"));
                } else if let Some(last) = out.last_mut() {
                    *last = format!("{}…", last.trim_end());
                }
            } else if let Some(last) = out.last_mut() {
                *last = format!("{}…", last.trim_end());
            }
            return (out.join("\n"), true);
        }
    }

    (out.join("\n"), false)
}

#[cfg(test)]
mod tests {
    use super::truncate_commit_body_preview;

    #[test]
    fn short_commit_body_is_not_truncated() {
        let body = "- Fix scrollbar visibility\n- Add unit tests";
        let (preview, truncated) = truncate_commit_body_preview(body, 4, 40);
        assert!(!truncated);
        assert_eq!(preview, body);
    }

    #[test]
    fn multiline_commit_body_truncates_after_four_lines() {
        let body = "Line 1\nLine 2\nLine 3\nLine 4\nLine 5\nLine 6";
        let (preview, truncated) = truncate_commit_body_preview(body, 4, 40);
        assert!(truncated);
        assert_eq!(preview.lines().count(), 4);
        assert!(preview.ends_with('…'));
    }

    #[test]
    fn long_wrapped_paragraph_truncates_by_visual_lines() {
        let body = "- Harden git CLI execution, repo write locking, safe no-follow path resolution, streaming progress/cancellation, and atomic index/worktree handling across every repository command";
        let (preview, truncated) = truncate_commit_body_preview(body, 4, 34);
        assert!(truncated);
        assert!(preview.chars().count() <= 4 * 34 + 1);
        assert!(preview.ends_with('…'));
    }
}
