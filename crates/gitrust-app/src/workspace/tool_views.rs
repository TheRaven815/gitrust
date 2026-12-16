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
    Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    ConflictKind, ConflictResolution, Locale, StashLayerKind, SubmoduleState, active_locale,
    current_unix_secs, format_relative_timestamp, resolve_conflict,
};

#[cfg(feature = "gui")]
use crate::components::overlays::CommandId;
#[cfg(feature = "gui")]
use crate::components::virtual_list::build_virtual_list;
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

        // Left conflicted file list (virtualized for large merge/rebase conflicts)
        let conflict_count = op.conflicted_files.len();
        let conflict_list = build_virtual_list(
            "conflict-file-vlist",
            conflict_count,
            &self.conflict_files_list_state,
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                let palette = active_palette();
                let mut items = Vec::with_capacity(range.len());
                let Some(op) = this.in_progress_op.as_ref() else {
                    return items;
                };
                for i in range {
                    let Some(path) = op.conflicted_files.get(i) else {
                        continue;
                    };
                    let active = this.active_conflict_path.as_deref() == Some(path.as_str());
                    let p_clone = path.clone();
                    items.push(
                        div().w_full().h(px(27.0)).pb(px(3.0)).child(
                            div()
                                .id(("conflict-file-row", i))
                                .w_full()
                                .h_full()
                                .px(px(6.0))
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
                                .flex()
                                .items_center()
                                .text_xs()
                                .font_family(crate::theme::active_code_font())
                                .text_color(palette.text.gpui())
                                .truncate()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                        this.load_conflict_file(&p_clone, cx);
                                    }),
                                )
                                .child(path.clone()),
                        ),
                    );
                }
                items
            }),
        );
        let file_sidebar = div()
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
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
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
                        conflict_count
                    )),
            )
            .child(self.wrap_virtual_list_scrollbar(
                "conflict-file-scrollbar",
                &self.conflict_files_list_state,
                conflict_list,
                27.0,
                cx,
            ));

        // Right 3-way resolution workspace
        let right_pane = if let Some(conflict) = self.active_conflict.as_ref() {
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

            let remaining_blocks = &self.active_conflict_blocks;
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
                                    .on_click(cx.listener(move |this, _, _, cx| {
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

            let block_bar = (!conflict.is_binary && remaining_count > 0).then(|| {
                let selected_idx = self
                    .active_conflict_block_idx
                    .min(remaining_count.saturating_sub(1));
                let active_blk = &remaining_blocks[selected_idx];
                let block_line = active_blk.start_line + 1;
                let has_diff3 = active_blk.base.is_some();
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
                                let blocks = gitrust_core::unresolved_conflict_blocks(&cur);
                                let target_idx = this
                                    .active_conflict_block_idx
                                    .min(blocks.len().saturating_sub(1));
                                match gitrust_core::resolve_conflict_block(
                                    &cur, target_idx, choice,
                                ) {
                                    Ok(updated) => {
                                        this.active_conflict_blocks =
                                            gitrust_core::unresolved_conflict_blocks(&updated);
                                        this.active_conflict_block_idx = this
                                            .active_conflict_block_idx
                                            .min(this.active_conflict_blocks.len().saturating_sub(1));
                                        this.conflict_editor_input
                                            .update(cx, |f, cx| f.set_text(updated, cx));
                                        cx.notify();
                                    }
                                    Err(err) => this.report_core_error(&err, cx),
                                }
                            }),
                        )
                    };
                let mut block_nav = div().flex().items_center().gap(px(4.0));
                if remaining_count > 1 {
                    block_nav = block_nav
                        .child(Self::action_chip(
                            "cf-blk-prev",
                            "◀",
                            false,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                let len = this.active_conflict_blocks.len();
                                if len > 0 {
                                    this.active_conflict_block_idx =
                                        if this.active_conflict_block_idx == 0 {
                                            len - 1
                                        } else {
                                            this.active_conflict_block_idx - 1
                                        };
                                    cx.notify();
                                }
                            }),
                        ))
                        .child(Self::action_chip(
                            "cf-blk-next",
                            "▶",
                            false,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                let len = this.active_conflict_blocks.len();
                                if len > 0 {
                                    this.active_conflict_block_idx =
                                        (this.active_conflict_block_idx + 1) % len;
                                    cx.notify();
                                }
                            }),
                        ));
                }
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
                        block_nav.child(
                            div()
                                .text_size(px(10.5))
                                .font_family(crate::theme::active_code_font())
                                .text_color(palette.muted.gpui())
                                .child(if is_tr {
                                    format!(
                                        "Blok ({}/{remaining_count}, satır {block_line}{}):",
                                        selected_idx + 1,
                                        if has_diff3 { ", diff3" } else { "" }
                                    )
                                } else {
                                    format!(
                                        "Block ({}/{remaining_count}, line {block_line}{}):",
                                        selected_idx + 1,
                                        if has_diff3 { ", diff3" } else { "" }
                                    )
                                }),
                        ),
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
                                  body: gpui::SharedString,
                                  accent: gpui::Rgba| {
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
                                conflict.ours_label.clone(),
                                self.active_conflict_panes.0.clone(),
                                palette.success.gpui(),
                            ))
                            .child(stage_pane(
                                "cf-pane-base",
                                conflict.base_label.clone(),
                                self.active_conflict_panes.1.clone(),
                                palette.muted.gpui(),
                            ))
                            .child(stage_pane(
                                "cf-pane-theirs",
                                conflict.theirs_label.clone(),
                                self.active_conflict_panes.2.clone(),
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
                    ws.active_conflict_blocks.clear();
                    ws.active_conflict_panes = (
                        gpui::SharedString::default(),
                        gpui::SharedString::default(),
                        gpui::SharedString::default(),
                    );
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
                                .on_click(cx.listener(|this, _, _, cx| {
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

            let active_count = active_files.len();
            let stash_ref_list = stash_ref.clone();
            let file_list = div()
                .id("stash-layer-files")
                .w(px(210.0))
                .h_full()
                .bg(palette.sidebar_bg.gpui())
                .border_r_1()
                .border_color(palette.border.gpui())
                .p(px(6.0))
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(if active_count == 0 {
                    div()
                        .text_xs()
                        .text_color(palette.subtle.gpui())
                        .child(if is_tr {
                            "Bu katmanda dosya yok."
                        } else {
                            "No files in this layer."
                        })
                        .into_any_element()
                } else {
                    let stash_vlist = build_virtual_list(
                        "stash-layer-files-vlist",
                        active_count,
                        &self.stash_files_list_state,
                        cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                            let palette = active_palette();
                            let mut items = Vec::with_capacity(range.len());
                            let Some(preview) = this.selected_stash_preview.as_ref() else {
                                return items;
                            };
                            let files = match active_layer {
                                StashLayerKind::Staged => &preview.staged_files,
                                StashLayerKind::Unstaged => &preview.unstaged_files,
                                StashLayerKind::Untracked => &preview.untracked_files,
                            };
                            for idx in range {
                                let Some(f) = files.get(idx) else {
                                    continue;
                                };
                                let sref = stash_ref_list.clone();
                                let fpath = f.path.clone();
                                let is_sel =
                                    this.selected_stash_file.as_deref() == Some(f.path.as_str());
                                items.push(
                                    div().w_full().h(px(24.0)).pb(px(2.0)).child(
                                        div()
                                            .id(("stash-f-row", idx))
                                            .w_full()
                                            .h_full()
                                            .px(px(6.0))
                                            .rounded(px(4.0))
                                            .bg(if is_sel {
                                                palette.select_soft.gpui()
                                            } else {
                                                gpui::rgba(0x0000_0000)
                                            })
                                            .hover(|s| s.bg(palette.hover.gpui()))
                                            .flex()
                                            .items_center()
                                            .text_xs()
                                            .font_family(crate::theme::active_code_font())
                                            .text_color(palette.text.gpui())
                                            .truncate()
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.load_stash_layer_diff_for_file(
                                                        &sref,
                                                        active_layer,
                                                        &fpath,
                                                        cx,
                                                    );
                                                }),
                                            )
                                            .child(f.path.clone()),
                                    ),
                                );
                            }
                            items
                        }),
                    );
                    self.wrap_virtual_list_scrollbar(
                        "stash-layer-files-scrollbar",
                        &self.stash_files_list_state,
                        stash_vlist,
                        24.0,
                        cx,
                    )
                    .into_any_element()
                });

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
                            let diff_arc = self.active_stash_diff.clone();
                            self.render_readonly_diff_pane(diff_arc, cx)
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

            let shelf_id_list = shelf.id.clone();
            let shelf_file_count = shelf.files.len();
            let shelf_vlist = build_virtual_list(
                "shelf-file-vlist",
                shelf_file_count,
                &self.shelf_files_list_state,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let palette = active_palette();
                    let mut items = Vec::with_capacity(range.len());
                    let Some(active_shelf) = this.shelves.iter().find(|s| s.id == shelf_id_list)
                    else {
                        return items;
                    };
                    for idx in range {
                        let Some(f) = active_shelf.files.get(idx) else {
                            continue;
                        };
                        let sid = active_shelf.id.clone();
                        let fpath = f.path.clone();
                        let fpath_chk = f.path.clone();
                        let is_sel = this.selected_stash_file.as_deref() == Some(f.path.as_str());
                        let is_checked = this.selected_shelf_files.contains(&f.path);
                        items.push(
                            div().w_full().h(px(24.0)).pb(px(2.0)).child(
                                div()
                                    .id(("shelf-f-row", idx))
                                    .w_full()
                                    .h_full()
                                    .px(px(6.0))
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
                                    .on_click(cx.listener(move |this, _, _, cx| {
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
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    if !this
                                                        .selected_shelf_files
                                                        .remove(&fpath_chk)
                                                    {
                                                        this.selected_shelf_files
                                                            .insert(fpath_chk.clone());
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
                            ),
                        );
                    }
                    items
                }),
            );
            let file_list = div()
                .id("shelf-file-list")
                .w(px(210.0))
                .h_full()
                .bg(palette.sidebar_bg.gpui())
                .border_r_1()
                .border_color(palette.border.gpui())
                .p(px(6.0))
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(self.wrap_virtual_list_scrollbar(
                    "shelf-file-scrollbar",
                    &self.shelf_files_list_state,
                    shelf_vlist,
                    24.0,
                    cx,
                ));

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
                            let diff_arc = self.active_stash_diff.clone();
                            self.render_readonly_diff_pane(diff_arc, cx)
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
            if self.file_blame_lines.is_empty() {
                div()
                    .id("blame-scroll")
                    .flex_1()
                    .min_h_0()
                    .p(px(12.0))
                    .text_xs()
                    .text_color(palette.subtle.gpui())
                    .child(if is_tr {
                        "Bu dosya için blame verisi yok."
                    } else {
                        "No blame data available for this file."
                    })
                    .into_any_element()
            } else {
                let blame_vlist = build_virtual_list(
                    "blame-vlist",
                    self.file_blame_lines.len(),
                    &self.blame_list_state,
                    cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                        let palette = active_palette();
                        let mut items = Vec::with_capacity(range.len());
                        for idx in range {
                            let Some(line) = this.file_blame_lines.get(idx) else {
                                continue;
                            };
                            let color_idx = line
                                .sha
                                .bytes()
                                .fold(0_usize, |acc, b| acc.wrapping_add(b as usize))
                                % palette.graph_lanes.len();
                            let lane_color = palette.graph_lanes[color_idx].gpui();
                            let rel = if line.is_group_start {
                                format_relative_timestamp(line.author_time, now, "", locale)
                            } else {
                                String::new()
                            };
                            let sha = line.sha.clone();
                            items.push(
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
                                    .child(
                                        div()
                                            .w(px(3.0))
                                            .h_full()
                                            .bg(lane_color)
                                            .flex_shrink_0(),
                                    )
                                    .child(
                                        div()
                                            .id(("blame-jump", idx))
                                            .w(px(196.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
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
                                                    .child(rel),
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
                        items
                    }),
                );
                div()
                    .id("blame-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(self.wrap_virtual_list_scrollbar(
                        "blame-scrollbar",
                        &self.blame_list_state,
                        blame_vlist,
                        20.0,
                        cx,
                    ))
                    .into_any_element()
            }
        } else if self.file_history_commits.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.0))
                .text_xs()
                .text_color(palette.subtle.gpui())
                .child(if is_tr {
                    "Bu dosya için commit geçmişi bulunamadı."
                } else {
                    "No commit history found for this file."
                })
                .into_any_element()
        } else {
            let fhist_vlist = build_virtual_list(
                "file-history-vlist",
                self.file_history_commits.len(),
                &self.file_history_list_state,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let palette = active_palette();
                    let mut items = Vec::with_capacity(range.len());
                    for idx in range {
                        let Some(commit) = this.file_history_commits.get(idx) else {
                            continue;
                        };
                        let sha = commit.sha.clone();
                        let rel = format_relative_timestamp(
                            commit.author_timestamp,
                            now,
                            &commit.author_date_iso,
                            locale,
                        );
                        items.push(
                            div().w_full().h(px(30.0)).pb(px(3.0)).child(
                                div()
                                    .id(("fhist-row", idx))
                                    .w_full()
                                    .h_full()
                                    .px(px(8.0))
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
                                    .on_click(cx.listener(move |this, _, _, cx| {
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
                            ),
                        );
                    }
                    items
                }),
            );
            div()
                .id("file-history-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .p(px(6.0))
                .flex()
                .overflow_hidden()
                .child(self.wrap_virtual_list_scrollbar(
                    "file-history-scrollbar",
                    &self.file_history_list_state,
                    fhist_vlist,
                    30.0,
                    cx,
                ))
                .into_any_element()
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
        self.select_center_tab(CenterTab::Log, cx);
        if let Some(pos) = self.history.commits.iter().position(|c| c.sha == sha) {
            self.select_commit_row(pos, sha, cx);
            self.history
                .log_list_state
                .select_centered(pos, self.history.commits.len());
        } else {
            let short = &sha[..sha.len().min(7)];
            let target = sha.to_string();
            self.history
                .search_input
                .update(cx, |f, cx| f.set_text(target, cx));
            self.reload_commit_history(false, cx);
            let is_tr = active_locale() == Locale::Tr;
            self.status_bar.update(cx, |bar, cx| {
                bar.push_notice(
                    crate::components::status_bar::NoticeLevel::Info,
                    if is_tr {
                        format!("Commit {short} yüklü pencere dışında — geçmiş filtresiyle açılıyor…")
                    } else {
                        format!("Commit {short} is outside the loaded window — loading via history filter…")
                    },
                    cx,
                );
            });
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
            .overflow_hidden();

        if let Some(ref summary) = self.compare_summary {
            let cmp_file_count = summary.files.len();
            let cmp_commit_count = summary.commits_between.len();
            let show_commits = self.compare_show_commits;
            left_files = left_files
                .child(
                    div()
                        .flex_shrink_0()
                        .pb(px(4.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(palette.muted.gpui())
                                .child(if is_tr {
                                    format!(
                                        "{cmp_file_count} dosya · +{} -{} · {cmp_commit_count} commit",
                                        summary.total_additions, summary.total_deletions
                                    )
                                } else {
                                    format!(
                                        "{cmp_file_count} files · +{} -{} · {cmp_commit_count} commits",
                                        summary.total_additions, summary.total_deletions
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .child(Self::action_chip(
                                    "cmp-tab-files",
                                    if is_tr { "Dosyalar" } else { "Files" },
                                    !show_commits,
                                    false,
                                    cx.listener(|this, _, _, cx| {
                                        this.compare_show_commits = false;
                                        cx.notify();
                                    }),
                                ))
                                .child(Self::action_chip(
                                    "cmp-tab-commits",
                                    if is_tr { "Commit'ler" } else { "Commits" },
                                    show_commits,
                                    false,
                                    cx.listener(|this, _, _, cx| {
                                        this.compare_show_commits = true;
                                        cx.notify();
                                    }),
                                )),
                        ),
                )
                .child(if show_commits {
                    if summary.commits_between.is_empty() {
                        div()
                            .p(px(8.0))
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(if is_tr {
                                "Bu iki revizyon arasında commit yok."
                            } else {
                                "No commits between these revisions."
                            })
                            .into_any_element()
                    } else {
                        let mut commit_col = div()
                            .id("cmp-commits-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(2.0));
                        for (c_idx, commit) in summary.commits_between.iter().enumerate() {
                            let sha = commit.sha.clone();
                            commit_col = commit_col.child(
                                div()
                                    .id(("cmp-commit-row", c_idx))
                                    .w_full()
                                    .px(px(6.0))
                                    .py(px(4.0))
                                    .rounded(px(4.0))
                                    .bg(palette.card.gpui())
                                    .border_1()
                                    .border_color(palette.border.gpui())
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                            this.jump_to_commit_sha(&sha, cx);
                                        }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_family(crate::theme::active_code_font())
                                                    .text_size(px(10.5))
                                                    .text_color(palette.primary.gpui())
                                                    .child(commit.short_sha.clone()),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .child(commit.summary.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(palette.subtle.gpui())
                                            .truncate()
                                            .child(commit.author.clone()),
                                    ),
                            );
                        }
                        commit_col.into_any_element()
                    }
                } else {
                    let cmp_vlist = build_virtual_list(
                        "cmp-files-vlist",
                        cmp_file_count,
                        &self.compare_files_list_state,
                        cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                            let palette = active_palette();
                            let mut items = Vec::with_capacity(range.len());
                            let Some(summary) = this.compare_summary.as_ref() else {
                                return items;
                            };
                            for idx in range {
                                let Some(f) = summary.files.get(idx) else {
                                    continue;
                                };
                                let fp = f.path.clone();
                                let is_sel =
                                    this.compare_selected_file.as_deref() == Some(f.path.as_str());
                                items.push(
                                    div().w_full().h(px(24.0)).pb(px(2.0)).child(
                                        div()
                                            .id(("cmp-file-row", idx))
                                            .w_full()
                                            .h_full()
                                            .px(px(6.0))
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
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.select_compare_file(&fp, cx);
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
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
                                                    .child(format!(
                                                        "+{} -{}",
                                                        f.additions, f.deletions
                                                    )),
                                            ),
                                    ),
                                );
                            }
                            items
                        }),
                    );
                    self.wrap_virtual_list_scrollbar(
                        "cmp-files-scrollbar",
                        &self.compare_files_list_state,
                        cmp_vlist,
                        24.0,
                        cx,
                    )
                    .into_any_element()
                });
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
                        let diff_arc = self.compare_file_diff.clone();
                        self.render_readonly_diff_pane(diff_arc, cx)
                    }),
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

        if self.remotes.is_empty() {
            remotes_card = remotes_card.child(
                div()
                    .p(px(8.0))
                    .rounded(px(5.0))
                    .bg(palette.chrome.gpui())
                    .text_xs()
                    .text_color(palette.subtle.gpui())
                    .child(if is_tr {
                        "Yapılandırılmış uzak sunucu (remote) yok. Eklemek için '+ Remote Ekle'ye tıklayın."
                    } else {
                        "No remotes configured yet. Click '+ Add Remote' to connect a remote repository."
                    }),
            );
        }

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
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let style = if primary {
            crate::components::modal::ModalButtonStyle::Primary
        } else if danger {
            crate::components::modal::ModalButtonStyle::Danger
        } else {
            crate::components::modal::ModalButtonStyle::Secondary
        };
        crate::components::modal::action_chip(id, label.to_string(), style, handler)
    }
}
