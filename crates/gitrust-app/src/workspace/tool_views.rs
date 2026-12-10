//! Center Workspace Tool Views:
//! - Persistent In-Progress Operation Recovery Banner
//! - Built-in 3-Way Conflict Resolver
//! - Unified Stash (Staged/Unstaged/Untracked layers) & Independent Patch Shelf Diff View
//! - File History & Line-by-Line Git Blame View
//! - Revision Compare View
//! - Project Files Explorer + Code Viewer/Editor + Inline Git Gutter Diff + Markdown Preview
//! - Repository Management Panel: Remotes, Git LFS & Git Submodules

#[cfg(feature = "gui")]
use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    ConflictKind, ConflictResolution, GutterMarkerKind, Locale, MarkdownDocBlock, StashLayerKind,
    SubmoduleState, active_locale, current_unix_secs, format_relative_timestamp, resolve_conflict,
};

#[cfg(feature = "gui")]
use crate::components::overlays::CommandId;
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::CenterTab;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    // -----------------------------------------------------------------------
    // Persistent In-Progress Operation Recovery Banner
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_in_progress_recovery_banner(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let op = self.in_progress_op.as_ref()?;
        let palette = active_palette();
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;
        let op_name = if is_tr {
            op.kind.label_tr()
        } else {
            op.kind.label_en()
        };
        let step_text = match (op.step_current, op.step_total) {
            (Some(c), Some(t)) => format!(" · {c}/{t}"),
            _ => String::new(),
        };
        let conflicts_cnt = op.conflicted_files.len();
        let summary = if conflicts_cnt > 0 {
            if is_tr {
                format!("{op_name} devam ediyor{step_text} — {conflicts_cnt} çakışan dosya")
            } else {
                format!("{op_name} in progress{step_text} — {conflicts_cnt} conflicted file(s)")
            }
        } else if is_tr {
            format!(
                "{op_name} devam ediyor{step_text} — Tüm çakışmalar çözüldü, devam etmeye hazır"
            )
        } else {
            format!("{op_name} in progress{step_text} — Ready to continue")
        };

        let can_skip = op.kind.supports_skip();
        let banner = div()
            .w_full()
            .px(px(8.0))
            .py(px(4.0))
            .bg(palette.diff.del_line_bg.gpui())
            .border_b_1()
            .border_color(palette.warning.gpui())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
                    .child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .bg(palette.warning.gpui())
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(palette.primary_text.gpui())
                            .child("RECOVERY"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.text.gpui())
                            .truncate()
                            .child(summary),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .flex_shrink_0()
                    .when(conflicts_cnt > 0, |el| {
                        el.child(Self::action_chip(
                            "recovery-open-conflicts",
                            if is_tr {
                                "Çakışmaları Çöz"
                            } else {
                                "Resolve Conflicts"
                            },
                            true,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(
                                    CommandId::OpenConflictResolver(None),
                                    window,
                                    cx,
                                );
                            }),
                        ))
                    })
                    .child(Self::action_chip(
                        "recovery-continue",
                        if is_tr {
                            "Devam Et (Continue)"
                        } else {
                            "Continue"
                        },
                        conflicts_cnt == 0,
                        false,
                        cx.listener(|this, _, window, cx| {
                            this.execute_command(CommandId::ContinueInProgressOp, window, cx);
                        }),
                    ))
                    .when(can_skip, |el| {
                        el.child(Self::action_chip(
                            "recovery-skip",
                            if is_tr { "Atla (Skip)" } else { "Skip" },
                            false,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::SkipInProgressOp, window, cx);
                            }),
                        ))
                    })
                    .child(Self::action_chip(
                        "recovery-abort",
                        if is_tr { "İptal (Abort)" } else { "Abort" },
                        false,
                        true,
                        cx.listener(|this, _, window, cx| {
                            this.execute_command(CommandId::AbortInProgressOpConfirm, window, cx);
                        }),
                    )),
            );

        Some(banner.into_any_element())
    }

    // -----------------------------------------------------------------------
    // Built-In 3-Way Visual Conflict Resolver
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_conflict_resolver_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let is_tr = active_locale() == Locale::Tr;

        let Some(op) = self.in_progress_op.clone() else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.0))
                .child(
                    div()
                        .p(px(14.0))
                        .rounded(px(8.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .child(if is_tr {
                            "Aktif çakışma veya yarıda kalan Merge/Rebase/Cherry-Pick işlemi yok."
                        } else {
                            "No active conflicts or in-progress Merge/Rebase/Cherry-Pick operation."
                        }),
                );
        };

        // Left conflicted file list
        let mut file_sidebar = div()
            .id("conflict-file-list")
            .w(px(210.0))
            .h_full()
            .bg(palette.sidebar_bg.gpui())
            .border_r_1()
            .border_color(palette.border.gpui())
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .overflow_y_scroll()
            .child(
                div()
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.subtle.gpui())
                    .pb(px(3.0))
                    .child(format!(
                        "{} ({})",
                        if is_tr {
                            "Çakışan Dosyalar"
                        } else {
                            "Conflicted Files"
                        },
                        op.conflicted_files.len()
                    )),
            );

        for (i, path) in op.conflicted_files.iter().enumerate() {
            let active = self.active_conflict_path.as_deref() == Some(path.as_str());
            let p_clone = path.clone();
            file_sidebar = file_sidebar.child(
                div()
                    .id(("conflict-file-row", i))
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(4.0))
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
                    .text_xs()
                    .font_family(crate::theme::active_code_font())
                    .text_color(palette.text.gpui())
                    .truncate()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.load_conflict_file(&p_clone, cx);
                        }),
                    )
                    .child(path.clone()),
            );
        }

        // Right 3-way resolution workspace
        let right_pane = if let Some(conflict) = self.active_conflict.clone() {
            let path = conflict.path.clone();
            let path_ours = path.clone();
            let path_theirs = path.clone();
            let path_both1 = path.clone();
            let path_both2 = path.clone();
            let path_del = path.clone();
            let path_custom = path.clone();

            let kind_badge = match conflict.kind {
                ConflictKind::Content => "3-Way Content Conflict",
                ConflictKind::Binary => "Binary Conflict",
                ConflictKind::ModifyDelete {
                    deleted_by_theirs: true,
                } => "Modify / Delete (Deleted by Theirs)",
                ConflictKind::ModifyDelete {
                    deleted_by_theirs: false,
                } => "Delete / Modify (Deleted by Yours)",
                ConflictKind::AddAdd => "Add / Add Conflict",
                ConflictKind::BothDeleted => "Both Deleted",
            };

            let editor_text = self.conflict_editor_input.read(cx).text().to_string();
            let remaining_blocks = gitrust_core::unresolved_conflict_blocks(&editor_text);
            let remaining_count = remaining_blocks.len();

            let action_bar = div()
                .w_full()
                .px(px(8.0))
                .py(px(5.0))
                .bg(palette.chrome.gpui())
                .border_b_1()
                .border_color(palette.border.gpui())
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_xs()
                                .font_family(crate::theme::active_code_font())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(palette.text.gpui())
                                .child(conflict.path.clone()),
                        )
                        .child(
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.warning.gpui())
                                .text_size(px(10.5))
                                .text_color(palette.warning.gpui())
                                .child(kind_badge),
                        )
                        .when(!conflict.is_binary, |el| {
                            el.child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded(px(3.0))
                                    .bg(palette.card.gpui())
                                    .border_1()
                                    .border_color(if remaining_count > 0 {
                                        palette.danger.gpui()
                                    } else {
                                        palette.success.gpui()
                                    })
                                    .text_size(px(10.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if remaining_count > 0 {
                                        palette.danger.gpui()
                                    } else {
                                        palette.success.gpui()
                                    })
                                    .child(if remaining_count > 0 {
                                        if is_tr {
                                            format!("{remaining_count} çözülmemiş blok")
                                        } else {
                                            format!("{remaining_count} unresolved")
                                        }
                                    } else if is_tr {
                                        "✓ 0 çakışma bloğu".to_string()
                                    } else {
                                        "✓ 0 unresolved".to_string()
                                    }),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(4.0))
                        .child(Self::action_chip(
                            "cf-accept-ours",
                            if is_tr {
                                "Kendiminkini Kabul Et"
                            } else {
                                "Accept Yours"
                            },
                            false,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                this.apply_conflict_resolution(
                                    &path_ours,
                                    &ConflictResolution::AcceptOurs,
                                    cx,
                                );
                            }),
                        ))
                        .child(Self::action_chip(
                            "cf-accept-theirs",
                            if is_tr {
                                "Diğerini Kabul Et"
                            } else {
                                "Accept Theirs"
                            },
                            false,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                this.apply_conflict_resolution(
                                    &path_theirs,
                                    &ConflictResolution::AcceptTheirs,
                                    cx,
                                );
                            }),
                        ))
                        .when(!conflict.is_binary, |el| {
                            el.child(Self::action_chip(
                                "cf-both-ours-first",
                                if is_tr {
                                    "İkisi (Önce Benim)"
                                } else {
                                    "Both (Yours First)"
                                },
                                false,
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    this.apply_conflict_resolution(
                                        &path_both1,
                                        &ConflictResolution::AcceptBothOursFirst,
                                        cx,
                                    );
                                }),
                            ))
                            .child(Self::action_chip(
                                "cf-both-theirs-first",
                                if is_tr {
                                    "İkisi (Önce Diğer)"
                                } else {
                                    "Both (Theirs First)"
                                },
                                false,
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    this.apply_conflict_resolution(
                                        &path_both2,
                                        &ConflictResolution::AcceptBothTheirsFirst,
                                        cx,
                                    );
                                }),
                            ))
                        })
                        .when(
                            matches!(
                                conflict.kind,
                                ConflictKind::ModifyDelete { .. } | ConflictKind::BothDeleted
                            ),
                            |el| {
                                el.child(Self::action_chip(
                                    "cf-delete-file",
                                    if is_tr { "Dosyayı Sil" } else { "Delete File" },
                                    false,
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        this.apply_conflict_resolution(
                                            &path_del,
                                            &ConflictResolution::DeleteFile,
                                            cx,
                                        );
                                    }),
                                ))
                            },
                        )
                        .when(!conflict.is_binary, |el| {
                            let locked = remaining_count > 0;
                            el.child(
                                div()
                                    .id("cf-save-resolved")
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(4.0))
                                    .bg(if locked {
                                        palette.card.gpui()
                                    } else {
                                        palette.primary.gpui()
                                    })
                                    .border_1()
                                    .border_color(if locked {
                                        palette.border.gpui()
                                    } else {
                                        palette.primary.gpui()
                                    })
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if locked {
                                        palette.subtle.gpui()
                                    } else {
                                        palette.primary_text.gpui()
                                    })
                                    .when(!locked, Styled::cursor_pointer)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            if locked {
                                                this.push_warn_notice(
                                                    if is_tr {
                                                        format!("Önce kalan {remaining_count} çakışma bloğunu çözün")
                                                    } else {
                                                        format!("Resolve the remaining {remaining_count} conflict block(s) first")
                                                    },
                                                    cx,
                                                );
                                                return;
                                            }
                                            let text = this
                                                .conflict_editor_input
                                                .read(cx)
                                                .text()
                                                .to_string();
                                            this.apply_conflict_resolution(
                                                &path_custom,
                                                &ConflictResolution::CustomContent(text),
                                                cx,
                                            );
                                        }),
                                    )
                                    .child(if is_tr {
                                        "Kaydet ve Çözüldü İşaretle"
                                    } else {
                                        "Save & Mark Resolved"
                                    }),
                            )
                        }),
                );

            let block_bar =
                (!conflict.is_binary && remaining_count > 0).then(|| {
                    let first_line = remaining_blocks.first().map_or(1, |b| b.start_line + 1);
                    let has_diff3 = remaining_blocks.first().is_some_and(|b| b.base.is_some());
                    let apply_block =
                        |id: &'static str,
                         label: &'static str,
                         choice: gitrust_core::BlockSideChoice,
                         cx: &mut Context<Self>| {
                            Self::action_chip(
                                id,
                                label,
                                false,
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    let cur =
                                        this.conflict_editor_input.read(cx).text().to_string();
                                    match gitrust_core::resolve_next_conflict_block(&cur, choice) {
                                        Ok(updated) => {
                                            this.conflict_editor_input
                                                .update(cx, |f, cx| f.set_text(updated, cx));
                                            cx.notify();
                                        }
                                        Err(err) => this.push_error_notice(err.to_string(), cx),
                                    }
                                }),
                            )
                        };
                    div()
                    .w_full()
                    .px(px(8.0))
                    .py(px(4.0))
                    .bg(palette.card.gpui())
                    .border_b_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.muted.gpui())
                            .child(if is_tr {
                                format!(
                                    "Sıradaki Blok (1/{remaining_count}, satır {first_line}{}):",
                                    if has_diff3 { ", diff3" } else { "" }
                                )
                            } else {
                                format!(
                                    "Next Block (1/{remaining_count}, line {first_line}{}):",
                                    if has_diff3 { ", diff3" } else { "" }
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(apply_block(
                                "cf-blk-ours",
                                if is_tr { "Blok: Benim" } else { "Block: Yours" },
                                gitrust_core::BlockSideChoice::Ours,
                                cx,
                            ))
                            .child(apply_block(
                                "cf-blk-theirs",
                                if is_tr { "Blok: Diğer" } else { "Block: Theirs" },
                                gitrust_core::BlockSideChoice::Theirs,
                                cx,
                            ))
                            .child(apply_block(
                                "cf-blk-both1",
                                if is_tr {
                                    "Blok: İkisi (Benim→Diğer)"
                                } else {
                                    "Block: Both (Y→T)"
                                },
                                gitrust_core::BlockSideChoice::BothOursFirst,
                                cx,
                            ))
                            .child(apply_block(
                                "cf-blk-both2",
                                if is_tr {
                                    "Blok: İkisi (Diğer→Benim)"
                                } else {
                                    "Block: Both (T→Y)"
                                },
                                gitrust_core::BlockSideChoice::BothTheirsFirst,
                                cx,
                            )),
                    )
                });

            let three_cols = if conflict.is_binary {
                div()
                    .p(px(14.0))
                    .text_xs()
                    .text_color(palette.muted.gpui())
                    .child(if is_tr {
                        "İkili (binary) dosya çakışması: yukarıdan 'Kendiminkini Kabul Et' veya 'Diğerini Kabul Et' seçerek çözün."
                    } else {
                        "Binary file conflict: resolve using 'Accept Yours' or 'Accept Theirs' above."
                    })
                    .into_any_element()
            } else {
                let stage_pane = |id: &'static str,
                                  title: String,
                                  content: Option<String>,
                                  accent: gpui::Rgba| {
                    let body = content.unwrap_or_else(|| "(file absent in this stage)".to_string());
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(210.0))
                        .rounded(px(5.0))
                        .bg(palette.chrome.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(3.0))
                                .border_b_1()
                                .border_color(palette.border.gpui())
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(accent)
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .id(id)
                                .flex_1()
                                .p(px(6.0))
                                .overflow_y_scroll()
                                .font_family(crate::theme::active_code_font())
                                .text_size(px(11.0))
                                .text_color(palette.text.gpui())
                                .child(body),
                        )
                };

                div()
                    .flex_1()
                    .min_h_0()
                    .p(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .child(stage_pane(
                                "cf-pane-ours",
                                conflict.ours_label,
                                conflict.ours_content,
                                palette.success.gpui(),
                            ))
                            .child(stage_pane(
                                "cf-pane-base",
                                conflict.base_label,
                                conflict.base_content,
                                palette.muted.gpui(),
                            ))
                            .child(stage_pane(
                                "cf-pane-theirs",
                                conflict.theirs_label,
                                conflict.theirs_content,
                                palette.remote.gpui(),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.muted.gpui())
                                    .child(if is_tr {
                                        "Sonuç Düzenleyici (Elle düzenleyip 'Çözüldü Olarak İşaretle'ye basın)"
                                    } else {
                                        "Merged Output Editor (Edit manually then click Mark Resolved)"
                                    }),
                            )
                            .child(self.conflict_editor_input.clone()),
                    )
                    .into_any_element()
            };

            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(action_bar)
                .when_some(block_bar, ParentElement::child)
                .child(three_cols)
        } else {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(palette.subtle.gpui())
                .child(if is_tr {
                    "Tüm çakışmalar çözüldü. Yukarıdaki 'Devam Et' butonuna tıklayabilirsiniz."
                } else {
                    "All conflicts resolved. Click Continue in the recovery banner above."
                })
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .overflow_hidden()
            .child(file_sidebar)
            .child(right_pane)
    }

    fn apply_conflict_resolution(
        &mut self,
        rel_path: &str,
        resolution: &ConflictResolution,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let path_owned = rel_path.to_string();
        let resolution_owned = resolution.clone();
        self.spawn_repo_write(
            format!("Resolving {path_owned}..."),
            move || {
                resolve_conflict(&repo_path, &path_owned, &resolution_owned).map(|()| path_owned)
            },
            |ws, res, cx| match res {
                Ok(path) => {
                    ws.active_conflict = None;
                    ws.active_conflict_path = None;
                    ws.push_ok_notice(format!("Resolved and staged {path}"), cx);
                    ws.refresh_active_repo(cx);
                }
                Err(err) => ws.push_error_notice(err.to_string(), cx),
            },
            cx,
        );
    }

    // -----------------------------------------------------------------------
    // Unified Stash (Staged/Unstaged/Untracked Layers) & Patch Shelf Diff
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_stash_and_shelf_center_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let is_tr = active_locale() == Locale::Tr;

        if let Some(preview) = self.selected_stash_preview.clone() {
            let stash_ref = preview.reference.clone();
            let active_layer = self.selected_stash_layer;
            let active_files = match active_layer {
                StashLayerKind::Staged => preview.staged_files.clone(),
                StashLayerKind::Unstaged => preview.unstaged_files.clone(),
                StashLayerKind::Untracked => preview.untracked_files.clone(),
            };

            let stash_target_oid = self
                .detailed_stashes
                .iter()
                .find(|s| s.reference == stash_ref || s.oid == stash_ref)
                .map_or_else(|| stash_ref.clone(), |s| s.oid.clone());
            let restore_index = self.stash_restore_index;

            let r_apply = stash_target_oid.clone();
            let r_pop = stash_target_oid.clone();
            let r_branch = stash_ref.clone();
            let r_drop = stash_target_oid;

            let mut layer_tabs = div().flex().items_center().gap(px(4.0));
            for (kind, label, cnt) in [
                (StashLayerKind::Staged, "Staged", preview.staged_files.len()),
                (
                    StashLayerKind::Unstaged,
                    "Unstaged",
                    preview.unstaged_files.len(),
                ),
                (
                    StashLayerKind::Untracked,
                    "Untracked",
                    preview.untracked_files.len(),
                ),
            ] {
                let sref = stash_ref.clone();
                let first_f = match kind {
                    StashLayerKind::Staged => preview.staged_files.first().map(|f| f.path.clone()),
                    StashLayerKind::Unstaged => {
                        preview.unstaged_files.first().map(|f| f.path.clone())
                    }
                    StashLayerKind::Untracked => {
                        preview.untracked_files.first().map(|f| f.path.clone())
                    }
                };
                layer_tabs = layer_tabs.child(Self::action_chip(
                    ("stash-layer-tab", kind as usize),
                    &format!("{label} ({cnt})"),
                    active_layer == kind,
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.selected_stash_layer = kind;
                        if let Some(ref p) = first_f {
                            this.load_stash_layer_diff_for_file(&sref, kind, p, cx);
                        } else {
                            this.active_stash_diff = None;
                            cx.notify();
                        }
                    }),
                ));
            }

            let toolbar = div()
                .w_full()
                .px(px(8.0))
                .py(px(5.0))
                .bg(palette.chrome.gpui())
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
                        .gap(px(8.0))
                        .child(
                            div()
                                .font_family(crate::theme::active_code_font())
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(palette.primary.gpui())
                                .child(stash_ref.clone()),
                        )
                        .child(layer_tabs),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .id("stash-restore-index-toggle")
                                .px(px(6.0))
                                .py(px(2.5))
                                .rounded(px(4.0))
                                .bg(if restore_index {
                                    palette.select_soft.gpui()
                                } else {
                                    palette.card.gpui()
                                })
                                .border_1()
                                .border_color(if restore_index {
                                    palette.active_border.gpui()
                                } else {
                                    palette.border.gpui()
                                })
                                .text_size(px(10.5))
                                .font_family(crate::theme::active_code_font())
                                .text_color(if restore_index {
                                    palette.primary.gpui()
                                } else {
                                    palette.muted.gpui()
                                })
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.stash_restore_index = !this.stash_restore_index;
                                        cx.notify();
                                    }),
                                )
                                .child(format!(
                                    "[{}] --index",
                                    if restore_index { "x" } else { " " }
                                )),
                        )
                        .child(Self::action_chip(
                            "stash-act-apply",
                            "Apply",
                            false,
                            false,
                            cx.listener(move |this, _, window, cx| {
                                this.execute_command(
                                    CommandId::ApplyStash(r_apply.clone()),
                                    window,
                                    cx,
                                );
                            }),
                        ))
                        .child(Self::action_chip(
                            "stash-act-pop",
                            "Pop",
                            true,
                            false,
                            cx.listener(move |this, _, window, cx| {
                                this.execute_command(
                                    CommandId::PopStash(r_pop.clone()),
                                    window,
                                    cx,
                                );
                            }),
                        ))
                        .child(Self::action_chip(
                            "stash-act-branch",
                            if is_tr {
                                "Yeni Branch'e Kurtar"
                            } else {
                                "Stash Branch..."
                            },
                            false,
                            false,
                            cx.listener(move |this, _, window, cx| {
                                this.execute_command(
                                    CommandId::OpenStashBranchDialog(r_branch.clone()),
                                    window,
                                    cx,
                                );
                            }),
                        ))
                        .child(Self::action_chip(
                            "stash-act-drop",
                            "Drop",
                            false,
                            true,
                            cx.listener(move |this, _, window, cx| {
                                this.execute_command(
                                    CommandId::DropStashConfirm(r_drop.clone()),
                                    window,
                                    cx,
                                );
                            }),
                        )),
                );

            let mut file_list = div()
                .id("stash-layer-files")
                .w(px(210.0))
                .h_full()
                .bg(palette.sidebar_bg.gpui())
                .border_r_1()
                .border_color(palette.border.gpui())
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .overflow_y_scroll();
            for (idx, f) in active_files.iter().enumerate() {
                let sref = stash_ref.clone();
                let fpath = f.path.clone();
                let is_sel = self.selected_stash_file.as_deref() == Some(f.path.as_str());
                file_list = file_list.child(
                    div()
                        .id(("stash-f-row", idx))
                        .px(px(6.0))
                        .py(px(3.0))
                        .rounded(px(4.0))
                        .bg(if is_sel {
                            palette.select_soft.gpui()
                        } else {
                            gpui::rgba(0x0000_0000)
                        })
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .text_xs()
                        .font_family(crate::theme::active_code_font())
                        .text_color(palette.text.gpui())
                        .truncate()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.load_stash_layer_diff_for_file(
                                    &sref,
                                    active_layer,
                                    &fpath,
                                    cx,
                                );
                            }),
                        )
                        .child(f.path.clone()),
                );
            }
            if active_files.is_empty() {
                file_list =
                    file_list.child(div().text_xs().text_color(palette.subtle.gpui()).child(
                        if is_tr {
                            "Bu katmanda dosya yok."
                        } else {
                            "No files in this layer."
                        },
                    ));
            }

            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(toolbar)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .overflow_hidden()
                        .child(file_list)
                        .child({
                            let diff_clone = self.active_stash_diff.clone();
                            self.render_readonly_diff_pane(diff_clone.as_ref(), cx)
                        }),
                );
        }

        // Independent Patch Shelf preview
        if let Some(shelf_id) = self.selected_shelf_id.clone()
            && let Some(shelf) = self.shelves.iter().find(|s| s.id == shelf_id).cloned()
        {
            let sid_keep = shelf.id.clone();
            let sid_pop = shelf.id.clone();
            let sid_delete = shelf.id.clone();
            let sid_selected = shelf.id.clone();
            let selected_paths: Vec<String> = shelf
                .files
                .iter()
                .filter(|f| self.selected_shelf_files.contains(&f.path))
                .map(|f| f.path.clone())
                .collect();
            let selected_count = selected_paths.len();
            let toolbar = div()
                .w_full()
                .px(px(8.0))
                .py(px(5.0))
                .bg(palette.chrome.gpui())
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
                        .gap(px(6.0))
                        .child(
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .bg(palette.select_soft.gpui())
                                .text_size(px(10.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(palette.primary.gpui())
                                .child("SHELF"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(palette.text.gpui())
                                .child(format!("{} ({})", shelf.title, shelf.branch)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .when(selected_count > 0, |el| {
                            let paths_run = selected_paths.clone();
                            let sid_run = sid_selected.clone();
                            el.child(Self::action_chip(
                                "shelf-restore-selected",
                                &if is_tr {
                                    format!("Seçileni Geri Yükle ({selected_count})")
                                } else {
                                    format!("Unshelve Selected ({selected_count})")
                                },
                                true,
                                false,
                                cx.listener(move |this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::RestoreSelectedShelfFiles {
                                            shelf_id: sid_run.clone(),
                                            paths: paths_run.clone(),
                                            keep: true,
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                        })
                        .child(Self::action_chip(
                            "shelf-restore-keep",
                            if is_tr {
                                "Geri Yükle (Sakla)"
                            } else {
                                "Restore (Keep)"
                            },
                            false,
                            false,
                            cx.listener(move |this, _, window, cx| {
                                this.execute_command(
                                    CommandId::RestoreShelf {
                                        shelf_id: sid_keep.clone(),
                                        keep: true,
                                    },
                                    window,
                                    cx,
                                );
                            }),
                        ))
                        .child(Self::action_chip(
                            "shelf-restore-pop",
                            if is_tr {
                                "Geri Yükle & Sil"
                            } else {
                                "Restore & Drop"
                            },
                            true,
                            false,
                            cx.listener(move |this, _, window, cx| {
                                this.execute_command(
                                    CommandId::RestoreShelf {
                                        shelf_id: sid_pop.clone(),
                                        keep: false,
                                    },
                                    window,
                                    cx,
                                );
                            }),
                        ))
                        .child(Self::action_chip(
                            "shelf-delete-btn",
                            if is_tr { "Sil" } else { "Delete" },
                            false,
                            true,
                            cx.listener(move |this, _, window, cx| {
                                this.execute_command(
                                    CommandId::DeleteShelfConfirm(sid_delete.clone()),
                                    window,
                                    cx,
                                );
                            }),
                        )),
                );

            let mut file_list = div()
                .id("shelf-file-list")
                .w(px(210.0))
                .h_full()
                .bg(palette.sidebar_bg.gpui())
                .border_r_1()
                .border_color(palette.border.gpui())
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .overflow_y_scroll();
            for (idx, f) in shelf.files.iter().enumerate() {
                let sid = shelf.id.clone();
                let fpath = f.path.clone();
                let fpath_chk = f.path.clone();
                let is_sel = self.selected_stash_file.as_deref() == Some(f.path.as_str());
                let is_checked = self.selected_shelf_files.contains(&f.path);
                file_list = file_list.child(
                    div()
                        .id(("shelf-f-row", idx))
                        .px(px(6.0))
                        .py(px(3.0))
                        .rounded(px(4.0))
                        .bg(if is_sel {
                            palette.select_soft.gpui()
                        } else {
                            gpui::rgba(0x0000_0000)
                        })
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.load_shelf_diff_for_file(&sid, &fpath, cx);
                            }),
                        )
                        .child(
                            div()
                                .id(("shelf-f-chk", idx))
                                .w(px(14.0))
                                .h(px(14.0))
                                .flex_shrink_0()
                                .rounded(px(3.0))
                                .bg(if is_checked {
                                    palette.primary.gpui()
                                } else {
                                    palette.card.gpui()
                                })
                                .border_1()
                                .border_color(if is_checked {
                                    palette.primary.gpui()
                                } else {
                                    palette.border.gpui()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(9.5))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(palette.primary_text.gpui())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if !this.selected_shelf_files.remove(&fpath_chk) {
                                            this.selected_shelf_files.insert(fpath_chk.clone());
                                        }
                                        cx.notify();
                                    }),
                                )
                                .child(if is_checked { "✓" } else { "" }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_family(crate::theme::active_code_font())
                                .text_color(palette.text.gpui())
                                .child(format!("[{}] {}", f.status, f.path)),
                        ),
                );
            }

            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(toolbar)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .overflow_hidden()
                        .child(file_list)
                        .child({
                            let diff_clone = self.active_stash_diff.clone();
                            self.render_readonly_diff_pane(diff_clone.as_ref(), cx)
                        }),
                );
        }

        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.0))
            .child(
                div()
                    .p(px(14.0))
                    .rounded(px(8.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(if is_tr {
                                "Sol kenar çubuğundaki Stash / Shelf sekmesinden bir kayıt seçin veya yeni kayıt oluşturun."
                            } else {
                                "Select a Git Stash or Patch Shelf entry from the left sidebar, or create one now."
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(Self::action_chip(
                                "empty-save-stash",
                                if is_tr { "+ Stash Kaydet" } else { "+ Save Stash" },
                                true,
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::OpenSaveStashDialog, window, cx);
                                }),
                            ))
                            .child(Self::action_chip(
                                "empty-shelve-files",
                                if is_tr {
                                    "+ Patch Shelf'e Kaldır"
                                } else {
                                    "+ Shelve Files"
                                },
                                false,
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::OpenShelveFilesDialog,
                                        window,
                                        cx,
                                    );
                                }),
                            )),
                    ),
            )
    }

    // -----------------------------------------------------------------------
    // File History & Line-by-Line Git Blame View
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_file_history_and_blame_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;
        let show_blame = self.file_history_show_blame;
        let path_label = self
            .file_history_path
            .clone()
            .unwrap_or_else(|| "(no file selected)".to_string());

        let header = div()
            .w_full()
            .px(px(8.0))
            .py(px(5.0))
            .bg(palette.chrome.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(
                div()
                    .text_xs()
                    .font_family(crate::theme::active_code_font())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.text.gpui())
                    .truncate()
                    .child(path_label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(Self::action_chip(
                        "fh-mode-history",
                        if is_tr {
                            "Dosya Geçmişi"
                        } else {
                            "File History"
                        },
                        !show_blame,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.file_history_show_blame = false;
                            cx.notify();
                        }),
                    ))
                    .child(Self::action_chip(
                        "fh-mode-blame",
                        "Git Blame",
                        show_blame,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.file_history_show_blame = true;
                            cx.notify();
                        }),
                    )),
            );

        let now = current_unix_secs();
        let body = if show_blame {
            let mut rows = div()
                .id("blame-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col();
            for (idx, line) in self.file_blame_lines.iter().take(2_500).enumerate() {
                let color_idx = line
                    .sha
                    .bytes()
                    .fold(0_usize, |acc, b| acc.wrapping_add(b as usize))
                    % palette.graph_lanes.len();
                let lane_color = palette.graph_lanes[color_idx].gpui();
                let rel = format_relative_timestamp(line.author_time, now, "", locale);
                let sha = line.sha.clone();
                rows = rows.child(
                    div()
                        .id(("blame-ln", idx))
                        .w_full()
                        .h(px(20.0))
                        .px(px(6.0))
                        .border_b_1()
                        .border_color(if line.is_group_start {
                            palette.border.gpui()
                        } else {
                            gpui::rgba(0x0000_0000)
                        })
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().w(px(3.0)).h_full().bg(lane_color).flex_shrink_0())
                        .child(
                            div()
                                .id(("blame-jump", idx))
                                .w(px(196.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.jump_to_commit_sha(&sha, cx);
                                    }),
                                )
                                .child(
                                    div()
                                        .w(px(50.0))
                                        .font_family(crate::theme::active_code_font())
                                        .text_size(px(10.5))
                                        .text_color(if line.is_group_start {
                                            palette.primary.gpui()
                                        } else {
                                            palette.subtle.gpui()
                                        })
                                        .child(if line.is_group_start {
                                            line.short_sha.clone()
                                        } else {
                                            String::new()
                                        }),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(10.5))
                                        .text_color(palette.muted.gpui())
                                        .truncate()
                                        .child(if line.is_group_start {
                                            line.author.clone()
                                        } else {
                                            String::new()
                                        }),
                                )
                                .child(
                                    div()
                                        .w(px(56.0))
                                        .text_size(px(10.0))
                                        .text_color(palette.subtle.gpui())
                                        .truncate()
                                        .child(if line.is_group_start {
                                            rel
                                        } else {
                                            String::new()
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .w(px(36.0))
                                .flex_shrink_0()
                                .font_family(crate::theme::active_code_font())
                                .text_size(px(10.5))
                                .text_color(palette.subtle.gpui())
                                .child(format!("{}", line.line_no)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(crate::theme::active_code_font())
                                .text_size(px(11.5))
                                .text_color(palette.text.gpui())
                                .truncate()
                                .child(line.content.clone()),
                        ),
                );
            }
            if self.file_blame_lines.is_empty() {
                rows = rows.child(
                    div()
                        .p(px(12.0))
                        .text_xs()
                        .text_color(palette.subtle.gpui())
                        .child(if is_tr {
                            "Bu dosya için blame verisi yok."
                        } else {
                            "No blame data available for this file."
                        }),
                );
            }
            rows.into_any_element()
        } else {
            let mut rows = div()
                .id("file-history-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(2.0));
            for (idx, commit) in self.file_history_commits.iter().enumerate() {
                let sha = commit.sha.clone();
                let rel = format_relative_timestamp(
                    commit.author_timestamp,
                    now,
                    &commit.author_date_iso,
                    locale,
                );
                rows = rows.child(
                    div()
                        .id(("fhist-row", idx))
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(5.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.jump_to_commit_sha(&sha, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .font_family(crate::theme::active_code_font())
                                        .text_xs()
                                        .text_color(palette.primary.gpui())
                                        .child(commit.short_sha.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .truncate()
                                        .child(commit.summary.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(palette.subtle.gpui())
                                .child(commit.author.clone())
                                .child(rel),
                        ),
                );
            }
            rows.into_any_element()
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(body)
    }

    pub(crate) fn jump_to_commit_sha(&mut self, sha: &str, cx: &mut Context<Self>) {
        self.center_tab = CenterTab::Log;
        if let Some(pos) = self.commits.iter().position(|c| c.sha == sha) {
            self.select_commit_row(pos, sha, cx);
        } else {
            self.push_ok_notice(format!("Commit {}", &sha[..sha.len().min(7)]), cx);
        }
    }

    // -----------------------------------------------------------------------
    // Revision Compare View
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_compare_revisions_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let is_tr = active_locale() == Locale::Tr;

        let controls = div()
            .w_full()
            .px(px(8.0))
            .py(px(5.0))
            .bg(palette.chrome.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(div().w(px(160.0)).child(self.compare_left_input.clone()))
            .child(
                div()
                    .text_xs()
                    .font_family(crate::theme::active_code_font())
                    .text_color(palette.subtle.gpui())
                    .child("↔"),
            )
            .child(div().w(px(160.0)).child(self.compare_right_input.clone()))
            .child(Self::action_chip(
                "cmp-swap",
                "Swap",
                false,
                false,
                cx.listener(|this, _, _, cx| {
                    let l = this.compare_left_input.read(cx).text().to_string();
                    let r = this.compare_right_input.read(cx).text().to_string();
                    this.compare_left_input
                        .update(cx, |f, cx| f.set_text(r, cx));
                    this.compare_right_input
                        .update(cx, |f, cx| f.set_text(l, cx));
                    this.run_revision_compare(cx);
                }),
            ))
            .child(Self::action_chip(
                "cmp-run",
                if is_tr { "Karşılaştır" } else { "Compare" },
                true,
                false,
                cx.listener(|this, _, _, cx| {
                    this.run_revision_compare(cx);
                }),
            ))
            .child(Self::action_chip(
                "cmp-preset-wt",
                "HEAD ↔ Working",
                false,
                false,
                cx.listener(|this, _, _, cx| {
                    this.compare_left_input
                        .update(cx, |f, cx| f.set_text("HEAD".to_string(), cx));
                    this.compare_right_input
                        .update(cx, |f, cx| f.set_text("Working Tree".to_string(), cx));
                    this.run_revision_compare(cx);
                }),
            ));

        let mut left_files = div()
            .id("cmp-files-scroll")
            .w(px(230.0))
            .h_full()
            .bg(palette.sidebar_bg.gpui())
            .border_r_1()
            .border_color(palette.border.gpui())
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .overflow_y_scroll();

        if let Some(ref summary) = self.compare_summary {
            left_files = left_files.child(
                div()
                    .pb(px(4.0))
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.muted.gpui())
                    .child(format!(
                        "{} files · +{} -{} · {} commits",
                        summary.files.len(),
                        summary.total_additions,
                        summary.total_deletions,
                        summary.commits_between.len()
                    )),
            );
            for (idx, f) in summary.files.iter().enumerate() {
                let fp = f.path.clone();
                let is_sel = self.compare_selected_file.as_deref() == Some(f.path.as_str());
                left_files = left_files.child(
                    div()
                        .id(("cmp-file-row", idx))
                        .px(px(6.0))
                        .py(px(3.0))
                        .rounded(px(4.0))
                        .bg(if is_sel {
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
                                this.select_compare_file(&fp, cx);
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
        } else {
            left_files = left_files.child(div().text_xs().text_color(palette.subtle.gpui()).child(
                if is_tr {
                    "İki branch, tag, commit veya Working Tree seçip Karşılaştır'a basın."
                } else {
                    "Enter two branches, tags, commits, or Working Tree and click Compare."
                },
            ));
        }

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(controls)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .overflow_hidden()
                    .child(left_files)
                    .child({
                        let diff_clone = self.compare_file_diff.clone();
                        self.render_readonly_diff_pane(diff_clone.as_ref(), cx)
                    }),
            )
    }

    // -----------------------------------------------------------------------
    // Project Files Viewer/Editor + Inline Git Gutter Diff + Markdown Preview
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_project_files_editor_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let is_tr = active_locale() == Locale::Tr;

        if self.project_files.is_empty() && self.active_real_repo_path().is_some() {
            self.reload_project_files(cx);
        }

        // Left Project File Explorer
        let mut tree = div()
            .id("proj-files-tree")
            .w(px(210.0))
            .h_full()
            .bg(palette.sidebar_bg.gpui())
            .border_r_1()
            .border_color(palette.border.gpui())
            .p(px(5.0))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pb(px(4.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.subtle.gpui())
                            .child(format!(
                                "{} ({})",
                                if is_tr { "Dosyalar" } else { "Project Files" },
                                self.project_files.len()
                            )),
                    )
                    .child(Self::action_chip(
                        "proj-files-refresh",
                        "↻",
                        false,
                        false,
                        cx.listener(|this, _, _, cx| this.reload_project_files(cx)),
                    )),
            );

        for (idx, entry) in self.project_files.iter().take(400).enumerate() {
            let indent = (entry.depth as f32) * 10.0 + 4.0;
            let is_sel = self.editor_file_path.as_deref() == Some(entry.rel_path.as_str());
            let rel = entry.rel_path.clone();
            let is_dir = entry.is_dir;
            tree = tree.child(
                div()
                    .id(("proj-f-row", idx))
                    .pl(px(indent))
                    .pr(px(5.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(if is_sel {
                        palette.select_soft.gpui()
                    } else {
                        gpui::rgba(0x0000_0000)
                    })
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .text_xs()
                    .font_family(crate::theme::active_code_font())
                    .text_color(if is_dir {
                        palette.muted.gpui()
                    } else {
                        palette.text.gpui()
                    })
                    .truncate()
                    .when(!is_dir, |el| {
                        el.cursor_pointer().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.open_project_file_in_viewer(&rel, cx);
                            }),
                        )
                    })
                    .child(if is_dir {
                        format!("▸ {}/", entry.name)
                    } else {
                        entry.name.clone()
                    }),
            );
        }

        // Right Code Viewer / Editor / Markdown Preview
        let rel_path = self.editor_file_path.clone();
        let is_md = rel_path
            .as_deref()
            .is_some_and(|p| p.to_ascii_lowercase().ends_with(".md"));
        let edit_mode = self.editor_edit_mode;
        let md_preview = self.editor_markdown_preview && is_md;
        let find_query = self.editor_find_input.read(cx).text().to_string();
        let goto_line = self
            .editor_goto_input
            .read(cx)
            .text()
            .trim()
            .parse::<usize>()
            .ok();

        let toolbar = div()
            .w_full()
            .px(px(8.0))
            .py(px(4.0))
            .bg(palette.chrome.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(5.0))
            .child(
                div()
                    .text_xs()
                    .font_family(crate::theme::active_code_font())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.text.gpui())
                    .truncate()
                    .child(rel_path.clone().map_or_else(
                        || "Select a file from the project tree".to_string(),
                        |p| {
                            if self.editor_dirty {
                                format!("● {p}")
                            } else {
                                p
                            }
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(div().w(px(120.0)).child(self.editor_find_input.clone()))
                    .child(div().w(px(64.0)).child(self.editor_goto_input.clone()))
                    .when(is_md, |el| {
                        el.child(Self::action_chip(
                            "ed-md-toggle",
                            "MD Preview",
                            md_preview,
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.editor_markdown_preview = !this.editor_markdown_preview;
                                if this.editor_markdown_preview {
                                    this.editor_edit_mode = false;
                                }
                                cx.notify();
                            }),
                        ))
                    })
                    .when(rel_path.is_some(), |el| {
                        let p_hist = rel_path.clone().unwrap_or_default();
                        let p_blame = rel_path.clone().unwrap_or_default();
                        el.child(Self::action_chip(
                            "ed-edit-toggle",
                            if edit_mode {
                                if is_tr { "Okuma" } else { "Read" }
                            } else if is_tr {
                                "Düzenle"
                            } else {
                                "Edit"
                            },
                            edit_mode,
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.editor_edit_mode = !this.editor_edit_mode;
                                if this.editor_edit_mode {
                                    this.editor_markdown_preview = false;
                                }
                                cx.notify();
                            }),
                        ))
                        .when(edit_mode, |e2| {
                            e2.child(Self::action_chip(
                                "ed-save-btn",
                                if is_tr { "Kaydet" } else { "Save" },
                                true,
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.save_active_project_file(cx);
                                }),
                            ))
                        })
                        .child(Self::action_chip(
                            "ed-hist-btn",
                            if is_tr { "Geçmiş" } else { "History" },
                            false,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                this.open_file_history_or_blame(&p_hist, false, cx);
                            }),
                        ))
                        .child(Self::action_chip(
                            "ed-blame-btn",
                            "Blame",
                            false,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                this.open_file_history_or_blame(&p_blame, true, cx);
                            }),
                        ))
                    }),
            );

        let content_pane = if rel_path.is_none() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(palette.subtle.gpui())
                .child(if is_tr {
                    "Görüntülemek veya düzenlemek için soldan bir proje dosyası seçin."
                } else {
                    "Select a file from the left tree to inspect, edit, or preview Markdown."
                })
                .into_any_element()
        } else if edit_mode {
            div()
                .flex_1()
                .min_h_0()
                .p(px(8.0))
                .flex()
                .flex_col()
                .child(self.editor_buffer_input.clone())
                .into_any_element()
        } else if md_preview {
            let mut md_col = div()
                .id("ed-md-scroll")
                .flex_1()
                .min_h_0()
                .p(px(14.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(6.0));
            for block in &self.editor_markdown_blocks {
                md_col = match block {
                    MarkdownDocBlock::Heading { level, text } => md_col.child(
                        div()
                            .text_size(px(match level {
                                1 => 18.0,
                                2 => 15.0,
                                _ => 13.0,
                            }))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(palette.text.gpui())
                            .child(text.clone()),
                    ),
                    MarkdownDocBlock::Paragraph(text) => md_col.child(
                        div()
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .child(text.clone()),
                    ),
                    MarkdownDocBlock::CodeBlock { language, code } => md_col.child(
                        div()
                            .p(px(8.0))
                            .rounded(px(5.0))
                            .bg(palette.chrome.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .when(!language.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(palette.subtle.gpui())
                                        .child(language.clone()),
                                )
                            })
                            .child(
                                div()
                                    .font_family(crate::theme::active_code_font())
                                    .text_size(px(11.0))
                                    .text_color(palette.text.gpui())
                                    .child(code.clone()),
                            ),
                    ),
                    MarkdownDocBlock::ListItem { ordered, text } => md_col.child(
                        div()
                            .pl(px(10.0))
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .child(format!("{} {text}", if *ordered { "1." } else { "•" })),
                    ),
                    MarkdownDocBlock::BlockQuote(text) => md_col.child(
                        div()
                            .pl(px(8.0))
                            .border_l_2()
                            .border_color(palette.primary.gpui())
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(text.clone()),
                    ),
                    MarkdownDocBlock::HorizontalRule => {
                        md_col.child(div().w_full().h(px(1.0)).bg(palette.border.gpui()))
                    }
                };
            }
            md_col.into_any_element()
        } else {
            // Read mode with line numbers, inline Git gutter diff markers, 1-click hunk revert,
            // find highlight, and go-to-line highlight.
            let mut hunk_strip = div().flex().flex_wrap().items_center().gap(px(4.0));
            for h in &self.editor_gutter_diff.hunks {
                let h_idx = h.hunk_index;
                hunk_strip = hunk_strip.child(Self::action_chip(
                    ("ed-rev-hunk", h_idx),
                    &format!("↺ Revert Hunk #{} (L{})", h_idx + 1, h.new_start),
                    false,
                    true,
                    cx.listener(move |this, _, _, cx| {
                        this.revert_active_editor_hunk(h_idx, cx);
                    }),
                ));
            }

            let mut code_scroll = div()
                .id("ed-code-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col();

            let q_lower = find_query.to_ascii_lowercase();
            let all_lines: Vec<&str> = self.editor_file_content.lines().collect();
            let start_line = goto_line
                .map_or(0, |ln| ln.saturating_sub(10))
                .min(all_lines.len());

            for (offset, text) in all_lines[start_line..].iter().take(1_500).enumerate() {
                let line_no = start_line + offset + 1;
                let marker = self.editor_gutter_diff.line_markers.get(&line_no).copied();
                let gutter_color = match marker.map(|(k, _)| k) {
                    Some(GutterMarkerKind::Added) => palette.success.gpui(),
                    Some(GutterMarkerKind::Modified) => palette.remote.gpui(),
                    Some(GutterMarkerKind::Deleted) => palette.danger.gpui(),
                    None => gpui::rgba(0x0000_0000),
                };
                let is_find_hit =
                    !q_lower.is_empty() && text.to_ascii_lowercase().contains(&q_lower);
                let is_goto_hit = goto_line == Some(line_no);

                code_scroll = code_scroll.child(
                    div()
                        .w_full()
                        .h(px(19.0))
                        .px(px(6.0))
                        .bg(if is_goto_hit {
                            palette.select_soft.gpui()
                        } else if is_find_hit {
                            palette.diff.mod_line_bg.gpui()
                        } else {
                            gpui::rgba(0x0000_0000)
                        })
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().w(px(3.0)).h_full().bg(gutter_color).flex_shrink_0())
                        .child(
                            div()
                                .w(px(38.0))
                                .flex_shrink_0()
                                .font_family(crate::theme::active_code_font())
                                .text_size(px(10.5))
                                .text_color(palette.subtle.gpui())
                                .child(format!("{line_no}")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(crate::theme::active_code_font())
                                .text_size(px(11.5))
                                .text_color(palette.text.gpui())
                                .truncate()
                                .child((*text).to_string()),
                        ),
                );
            }

            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .when(!self.editor_gutter_diff.hunks.is_empty(), |el| {
                    el.child(
                        div()
                            .px(px(8.0))
                            .py(px(4.0))
                            .bg(palette.sidebar_bg.gpui())
                            .border_b_1()
                            .border_color(palette.border.gpui())
                            .child(hunk_strip),
                    )
                })
                .child(code_scroll)
                .into_any_element()
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .overflow_hidden()
            .child(tree)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(toolbar)
                    .child(content_pane),
            )
    }

    // -----------------------------------------------------------------------
    // Repository Management Panel: Remotes, Git LFS & Submodules
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_repo_manage_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let is_tr = active_locale() == Locale::Tr;

        // 1. Remotes card
        let mut remotes_card = div()
            .p(px(10.0))
            .rounded(px(7.0))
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
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(palette.text.gpui())
                            .child(format!(
                                "{} ({})",
                                if is_tr {
                                    "Uzak Sunucular (Remotes)"
                                } else {
                                    "Remotes"
                                },
                                self.remotes.len()
                            )),
                    )
                    .child(Self::action_chip(
                        "rm-add-remote",
                        if is_tr {
                            "+ Remote Ekle"
                        } else {
                            "+ Add Remote"
                        },
                        true,
                        false,
                        cx.listener(|this, _, window, cx| {
                            this.execute_command(CommandId::OpenAddRemoteDialog, window, cx);
                        }),
                    )),
            );

        for (i, rem) in self.remotes.iter().enumerate() {
            let n_edit = rem.name.clone();
            let f_edit = rem.fetch_url.clone();
            let p_edit = rem.push_url.clone();
            let n_del = rem.name.clone();
            remotes_card = remotes_card.child(
                div()
                    .id(("rm-row", i))
                    .p(px(7.0))
                    .rounded(px(5.0))
                    .bg(palette.chrome.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(crate::theme::active_code_font())
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(palette.primary.gpui())
                                    .child(rem.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_family(crate::theme::active_code_font())
                                    .text_color(palette.muted.gpui())
                                    .truncate()
                                    .child(format!("fetch: {}", rem.fetch_url)),
                            )
                            .when(rem.push_url != rem.fetch_url, |el| {
                                el.child(
                                    div()
                                        .text_size(px(10.5))
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.remote.gpui())
                                        .truncate()
                                        .child(format!("push:  {}", rem.push_url)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(4.0))
                            .flex_shrink_0()
                            .child(Self::action_chip(
                                ("rm-edit", i),
                                if is_tr { "Düzenle" } else { "Edit" },
                                false,
                                false,
                                cx.listener(move |this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::OpenEditRemoteDialog {
                                            name: n_edit.clone(),
                                            fetch_url: f_edit.clone(),
                                            push_url: p_edit.clone(),
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                            .child(Self::action_chip(
                                ("rm-del", i),
                                if is_tr { "Sil" } else { "Remove" },
                                false,
                                true,
                                cx.listener(move |this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::RemoveRemoteConfirm(n_del.clone()),
                                        window,
                                        cx,
                                    );
                                }),
                            )),
                    ),
            );
        }

        // 2. Git LFS card
        let lfs = &self.lfs_status;
        let lfs_card = div()
            .p(px(10.0))
            .rounded(px(7.0))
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
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(palette.text.gpui())
                            .child("Git LFS"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(4.0))
                            .child(Self::action_chip(
                                "lfs-pull",
                                "LFS Pull",
                                false,
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::RunLfsPull, window, cx);
                                }),
                            ))
                            .child(Self::action_chip(
                                "lfs-fetch",
                                "LFS Fetch",
                                false,
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::RunLfsFetch, window, cx);
                                }),
                            ))
                            .child(Self::action_chip(
                                "lfs-prune",
                                "LFS Prune",
                                false,
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::RunLfsPrune, window, cx);
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .font_family(crate::theme::active_code_font())
                    .text_color(palette.muted.gpui())
                    .child(if lfs.installed {
                        format!(
                            "{} · {} pattern(s) · {} tracked file(s)",
                            lfs.version.as_deref().unwrap_or("installed"),
                            lfs.tracked_patterns.len(),
                            lfs.tracked_files_count
                        )
                    } else {
                        "git-lfs not detected on PATH".to_string()
                    }),
            );

        // 3. Git Submodules card
        let mut sub_card = div()
            .p(px(10.0))
            .rounded(px(7.0))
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
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(palette.text.gpui())
                            .child(format!("Git Submodules ({})", self.submodules.len())),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(4.0))
                            .child(Self::action_chip(
                                "sub-init",
                                "Init",
                                false,
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::RunSubmoduleInit, window, cx);
                                }),
                            ))
                            .child(Self::action_chip(
                                "sub-update",
                                "Update --recursive",
                                true,
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::RunSubmoduleUpdate, window, cx);
                                }),
                            ))
                            .child(Self::action_chip(
                                "sub-sync",
                                "Sync",
                                false,
                                false,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::RunSubmoduleSync, window, cx);
                                }),
                            )),
                    ),
            );

        if self.submodules.is_empty() {
            sub_card = sub_card.child(div().text_xs().text_color(palette.subtle.gpui()).child(
                if is_tr {
                    "Bu depoda tanımlı alt modül (submodule) yok."
                } else {
                    "No Git submodules configured in this repository."
                },
            ));
        } else {
            for sub in &self.submodules {
                let (st_label, st_color) = match sub.state {
                    SubmoduleState::UpToDate => ("Clean", palette.success.gpui()),
                    SubmoduleState::Uninitialized => ("Uninitialized", palette.warning.gpui()),
                    SubmoduleState::ModifiedCommit => ("Modified", palette.remote.gpui()),
                    SubmoduleState::MergeConflict => ("Conflict", palette.danger.gpui()),
                };
                sub_card = sub_card.child(
                    div()
                        .px(px(7.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .bg(palette.chrome.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .font_family(crate::theme::active_code_font())
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .child(sub.path.clone()),
                                )
                                .child(
                                    div()
                                        .font_family(crate::theme::active_code_font())
                                        .text_size(px(10.5))
                                        .text_color(palette.subtle.gpui())
                                        .child(sub.short_sha.clone()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(st_color)
                                .child(st_label),
                        ),
                );
            }
        }

        div()
            .id("repo-manage-scroll")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .p(px(12.0))
            .child(
                div()
                    .max_w(px(680.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(remotes_card)
                    .child(lfs_card)
                    .child(sub_card),
            )
    }

    // -----------------------------------------------------------------------
    // Shared chip helper
    // -----------------------------------------------------------------------

    pub(crate) fn action_chip(
        id: impl Into<gpui::ElementId>,
        label: &str,
        primary: bool,
        danger: bool,
        handler: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let palette = active_palette();
        let (bg, border, fg) = if primary {
            (
                palette.primary.gpui(),
                palette.primary.gpui(),
                palette.primary_text.gpui(),
            )
        } else if danger {
            (
                palette.card.gpui(),
                palette.danger.gpui(),
                palette.danger.gpui(),
            )
        } else {
            (
                palette.card.gpui(),
                palette.border.gpui(),
                palette.text.gpui(),
            )
        };
        div()
            .id(id.into())
            .px(px(7.0))
            .py(px(2.5))
            .rounded(px(4.0))
            .bg(bg)
            .border_1()
            .border_color(border)
            .hover(|s| {
                if primary {
                    s
                } else {
                    s.bg(palette.hover.gpui())
                }
            })
            .text_size(px(11.0))
            .font_weight(if primary {
                gpui::FontWeight::SEMIBOLD
            } else {
                gpui::FontWeight::NORMAL
            })
            .text_color(fg)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, handler)
            .child(label.to_string())
    }
}
