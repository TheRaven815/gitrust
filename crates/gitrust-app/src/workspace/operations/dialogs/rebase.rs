//! Rebase, Merge, and Visual Interactive Rebase modal dialogs.

#[cfg(feature = "gui")]
use gpui::{
    AnyElement, Context, InteractiveElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    AdvancedOpOutcome, MergeMode, RebaseAction, execute_interactive_rebase, execute_merge,
};

#[cfg(feature = "gui")]
use crate::components::overlays::ActiveOverlay;
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_rebase_and_merge_modal(
        overlay: &ActiveOverlay,
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let palette = active_palette();
        match overlay {
            ActiveOverlay::RebaseDialog { preview, autostash } => {
                let autostash = *autostash;
                let onto = preview.onto_ref.clone();
                let mut commits_box = div()
                    .id("op-rebase-commits")
                    .max_h(px(140.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .p(px(6.0))
                    .rounded(px(5.0))
                    .bg(palette.chrome.gpui())
                    .border_1()
                    .border_color(palette.border.gpui());
                if preview.commits_to_replay.is_empty() {
                    commits_box =
                        commits_box.child(div().text_xs().text_color(palette.subtle.gpui()).child(
                            if preview.already_up_to_date {
                                "Already up to date."
                            } else {
                                "No local commits to replay (fast-forward)."
                            },
                        ));
                } else {
                    for c in preview.commits_to_replay.iter().take(25) {
                        commits_box = commits_box.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_xs()
                                .child(
                                    div()
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.primary.gpui())
                                        .child(c.short_sha.clone()),
                                )
                                .child(
                                    div()
                                        .text_color(palette.text.gpui())
                                        .truncate()
                                        .child(c.summary.clone()),
                                ),
                        );
                    }
                }

                let card = Self::dialog_card(480.0)
                    .child(Self::dialog_title(&format!(
                        "Rebase {} onto {}",
                        preview.target_branch, preview.onto_ref
                    )))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(format!(
                                "{} commit(s) to replay · {} local modified file(s)",
                                preview.commits_to_replay.len(),
                                preview.dirty_working_files
                            )),
                    )
                    .child(commits_box)
                    .child(
                        div()
                            .id("op-rebase-autostash")
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .bg(if autostash {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(if autostash {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(ActiveOverlay::RebaseDialog { autostash, .. }) =
                                        &mut this.overlay
                                    {
                                        *autostash = !*autostash;
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(format!(
                                "[{}] --autostash (stash & re-apply local changes)",
                                if autostash { "x" } else { " " }
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .child(Self::action_chip(
                                "op-rebase-cancel",
                                "Cancel",
                                false,
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.close_overlay(cx);
                                }),
                            ))
                            .child(Self::action_chip(
                                "op-rebase-run",
                                "Rebase",
                                true,
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    this.clear_overlay();
                                    if let Some(repo) = this.active_real_repo_path() {
                                        let target_onto = onto.clone();
                                        let onto_label = target_onto.clone();
                                        this.spawn_repo_write(
                                            format!("Rebasing onto {target_onto}..."),
                                            move || {
                                                gitrust_core::execute_rebase(
                                                    &repo,
                                                    &target_onto,
                                                    autostash,
                                                )
                                            },
                                            move |ws, res, cx| match res {
                                                Ok(AdvancedOpOutcome::Completed { summary }) => {
                                                    ws.push_ok_notice(summary, cx);
                                                    ws.refresh_active_repo(cx);
                                                }
                                                Ok(AdvancedOpOutcome::UpToDate) => {
                                                    ws.push_ok_notice(
                                                        format!(
                                                            "Already up to date with `{onto_label}`"
                                                        ),
                                                        cx,
                                                    );
                                                }
                                                Ok(AdvancedOpOutcome::Conflicts {
                                                    conflicted_files,
                                                }) => {
                                                    ws.finish_conflict_warning(
                                                        format!(
                                                            "Rebase paused with {} conflict(s)",
                                                            conflicted_files.len()
                                                        ),
                                                        cx,
                                                    );
                                                }
                                                Err(err) => {
                                                    ws.report_core_error(&err, cx);
                                                }
                                            },
                                            cx,
                                        );
                                    }
                                }),
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::MergeDialog {
                preview,
                mode,
                message_input,
            } => {
                let mode = *mode;
                let message_input = message_input.clone();
                let msg_submit = message_input.clone();
                let source = preview.source_ref.clone();
                let mut commits_box = div()
                    .id("op-merge-commits")
                    .max_h(px(140.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .p(px(6.0))
                    .rounded(px(5.0))
                    .bg(palette.chrome.gpui())
                    .border_1()
                    .border_color(palette.border.gpui());
                if preview.commits_to_merge.is_empty() {
                    commits_box = commits_box.child(
                        div()
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child("Already up to date."),
                    );
                } else {
                    for c in preview.commits_to_merge.iter().take(20) {
                        commits_box = commits_box.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_xs()
                                .child(
                                    div()
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.primary.gpui())
                                        .child(c.short_sha.clone()),
                                )
                                .child(
                                    div()
                                        .text_color(palette.text.gpui())
                                        .truncate()
                                        .child(c.summary.clone()),
                                ),
                        );
                    }
                }

                let mut mode_row = div().flex().flex_wrap().gap(px(4.0));
                for (m, lbl) in [
                    (MergeMode::Default, "Default"),
                    (MergeMode::NoFf, "--no-ff"),
                    (MergeMode::FfOnly, "--ff-only"),
                    (MergeMode::Squash, "--squash"),
                ] {
                    let active = mode == m;
                    mode_row = mode_row.child(
                        div()
                            .id(("op-merge-mode", m as usize))
                            .px(px(8.0))
                            .py(px(3.0))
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
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(ActiveOverlay::MergeDialog { mode, .. }) =
                                        &mut this.overlay
                                    {
                                        *mode = m;
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(lbl),
                    );
                }

                let card = Self::dialog_card(480.0)
                    .child(Self::dialog_title(&format!(
                        "Merge {} → {}",
                        preview.source_ref, preview.target_branch
                    )))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(format!(
                                "{} commit(s) to merge · {}",
                                preview.commits_to_merge.len(),
                                if preview.can_fast_forward {
                                    "Fast-forward available"
                                } else {
                                    "3-way merge required"
                                }
                            )),
                    )
                    .child(mode_row)
                    .child(commits_box)
                    .child(message_input)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .child(Self::dialog_primary_btn(
                                "op-merge-exec",
                                if is_tr { "Birleştir (Merge)" } else { "Merge" },
                                cx.listener(move |this, _, _, cx| {
                                    let Some(repo_path) = this.active_real_repo_path() else {
                                        return;
                                    };
                                    let msg = msg_submit.read(cx).text().trim().to_string();
                                    let src = source.clone();
                                    this.clear_overlay();
                                    this.spawn_repo_write(
                                        format!("Merging {src}..."),
                                        move || {
                                            execute_merge(
                                                &repo_path,
                                                &src,
                                                mode,
                                                (!msg.is_empty()).then_some(msg.as_str()),
                                            )
                                        },
                                        |ws, res, cx| match res {
                                            Ok(AdvancedOpOutcome::Completed { summary }) => {
                                                ws.push_ok_notice(summary, cx);
                                                ws.refresh_active_repo(cx);
                                            }
                                            Ok(AdvancedOpOutcome::UpToDate) => {
                                                ws.push_ok_notice("Already up to date", cx);
                                            }
                                            Ok(AdvancedOpOutcome::Conflicts {
                                                conflicted_files,
                                            }) => {
                                                ws.finish_conflict_warning(
                                                    format!(
                                                        "Merge conflicts in {} file(s)",
                                                        conflicted_files.len()
                                                    ),
                                                    cx,
                                                );
                                            }
                                            Err(e) => ws.report_core_error(&e, cx),
                                        },
                                        cx,
                                    );
                                }),
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::InteractiveRebaseDialog {
                base_ref,
                entries,
                editing_msg_idx,
                message_input,
            } => {
                let editing_msg_idx = *editing_msg_idx;
                let message_input = message_input.clone();
                let mut rows = div()
                    .id("op-rebase-rows")
                    .max_h(px(260.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(3.0));
                let total = entries.len();
                for (idx, entry) in entries.iter().enumerate() {
                    let action_color = match entry.action {
                        RebaseAction::Pick => palette.primary.gpui(),
                        RebaseAction::Reword => palette.remote.gpui(),
                        RebaseAction::Squash | RebaseAction::Fixup => palette.warning.gpui(),
                        RebaseAction::Drop => palette.danger.gpui(),
                    };
                    rows = rows.child(
                        div()
                            .id(("op-rb-row", idx))
                            .px(px(6.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(if editing_msg_idx == Some(idx) {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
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
                                            .id(("op-rb-act", idx))
                                            .w(px(58.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(palette.chrome.gpui())
                                            .border_1()
                                            .border_color(action_color)
                                            .flex()
                                            .justify_center()
                                            .text_size(px(10.5))
                                            .font_family(crate::theme::active_code_font())
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(action_color)
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(
                                                        ActiveOverlay::InteractiveRebaseDialog {
                                                            entries,
                                                            editing_msg_idx,
                                                            message_input,
                                                            ..
                                                        },
                                                    ) = &mut this.overlay
                                                    {
                                                        if let Some(prev_idx) = *editing_msg_idx {
                                                            let pending = message_input
                                                                .read(cx)
                                                                .text()
                                                                .to_string();
                                                            flush_rebase_editing_message(
                                                                entries,
                                                                Some(prev_idx),
                                                                &pending,
                                                            );
                                                        }
                                                        if let Some(row) = entries.get_mut(idx) {
                                                            row.action = row.action.next_cycle();
                                                            if matches!(
                                                                row.action,
                                                                RebaseAction::Reword
                                                                    | RebaseAction::Squash
                                                            ) {
                                                                *editing_msg_idx = Some(idx);
                                                                let seed = row
                                                                    .new_message
                                                                    .clone()
                                                                    .unwrap_or_else(|| {
                                                                        row.summary.clone()
                                                                    });
                                                                let input_clone =
                                                                    message_input.clone();
                                                                input_clone.update(cx, |f, cx| {
                                                                    f.set_text(seed, cx);
                                                                });
                                                            } else if *editing_msg_idx == Some(idx)
                                                            {
                                                                *editing_msg_idx = None;
                                                            }
                                                            cx.notify();
                                                        }
                                                    }
                                                }),
                                            )
                                            .child(entry.action.label()),
                                    )
                                    .child(
                                        div()
                                            .font_family(crate::theme::active_code_font())
                                            .text_xs()
                                            .text_color(palette.subtle.gpui())
                                            .child(entry.short_sha.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(if entry.action == RebaseAction::Drop {
                                                palette.subtle.gpui()
                                            } else {
                                                palette.text.gpui()
                                            })
                                            .truncate()
                                            .child(
                                                entry
                                                    .new_message
                                                    .as_deref()
                                                    .unwrap_or(&entry.summary)
                                                    .to_string(),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .flex_shrink_0()
                                    .child(Self::dialog_tiny_icon_btn(
                                        ("op-rb-up", idx),
                                        "↑",
                                        idx > 0,
                                        cx.listener(move |this, _, _, cx| {
                                            if idx > 0
                                                && let Some(
                                                    ActiveOverlay::InteractiveRebaseDialog {
                                                        entries,
                                                        editing_msg_idx,
                                                        ..
                                                    },
                                                ) = &mut this.overlay
                                            {
                                                swap_rebase_entries(
                                                    entries,
                                                    editing_msg_idx,
                                                    idx,
                                                    idx - 1,
                                                );
                                                cx.notify();
                                            }
                                        }),
                                    ))
                                    .child(Self::dialog_tiny_icon_btn(
                                        ("op-rb-dn", idx),
                                        "↓",
                                        idx + 1 < total,
                                        cx.listener(move |this, _, _, cx| {
                                            if let Some(ActiveOverlay::InteractiveRebaseDialog {
                                                entries,
                                                editing_msg_idx,
                                                ..
                                            }) = &mut this.overlay
                                                && idx + 1 < entries.len()
                                            {
                                                swap_rebase_entries(
                                                    entries,
                                                    editing_msg_idx,
                                                    idx,
                                                    idx + 1,
                                                );
                                                cx.notify();
                                            }
                                        }),
                                    )),
                            ),
                    );
                }

                let mut card = Self::dialog_card(580.0)
                    .child(Self::dialog_title(&format!(
                        "{} (base: {})",
                        if is_tr {
                            "Görsel İnteraktif Rebase"
                        } else {
                            "Visual Interactive Rebase"
                        },
                        base_ref.chars().take(12).collect::<String>()
                    )))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(if is_tr {
                                "İşlemi değiştirmek için Pick/Reword/Squash/Fixup/Drop rozetine tıklayın, ↑/↓ ile sıralayın."
                            } else {
                                "Click action pill to cycle Pick/Reword/Squash/Fixup/Drop; reorder with ↑/↓."
                            }),
                    )
                    .child(rows);

                if editing_msg_idx.is_some() {
                    let msg_input_save = message_input.clone();
                    card = card.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(Self::dialog_field_label(if is_tr {
                                "Reword / Squash Mesajı"
                            } else {
                                "Reword / Squash Commit Message"
                            }))
                            .child(message_input)
                            .child(div().flex().justify_end().child(Self::dialog_secondary_btn(
                                "op-rb-apply-msg",
                                if is_tr {
                                    "Mesajı Satıra Uygula"
                                } else {
                                    "Save Message to Row"
                                },
                                cx.listener(move |this, _, _, cx| {
                                    let txt = msg_input_save.read(cx).text().to_string();
                                    if let Some(ActiveOverlay::InteractiveRebaseDialog {
                                        entries,
                                        editing_msg_idx,
                                        ..
                                    }) = &mut this.overlay
                                    {
                                        flush_rebase_editing_message(
                                            entries,
                                            *editing_msg_idx,
                                            &txt,
                                        );
                                        *editing_msg_idx = None;
                                        cx.notify();
                                    }
                                }),
                            ))),
                    );
                }

                card = card.child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(6.0))
                        .pt(px(4.0))
                        .child(Self::dialog_cancel_btn(is_tr, cx))
                        .child(Self::dialog_primary_btn(
                            "op-rb-exec",
                            if is_tr {
                                "Rebase Başlat"
                            } else {
                                "Start Interactive Rebase"
                            },
                            cx.listener(move |this, _, _, cx| {
                                let Some(repo_path) = this.active_real_repo_path() else {
                                    return;
                                };
                                let Some(ActiveOverlay::InteractiveRebaseDialog {
                                    base_ref: base,
                                    entries: mut plan_entries,
                                    editing_msg_idx,
                                    message_input,
                                }) = this.take_overlay()
                                else {
                                    return;
                                };
                                if let Some(edit_idx) = editing_msg_idx {
                                    let pending = message_input.read(cx).text().to_string();
                                    flush_rebase_editing_message(
                                        &mut plan_entries,
                                        Some(edit_idx),
                                        &pending,
                                    );
                                }
                                this.spawn_repo_write(
                                    "Running interactive rebase...",
                                    move || {
                                        execute_interactive_rebase(&repo_path, &base, &plan_entries)
                                    },
                                    |ws, res, cx| match res {
                                        Ok(AdvancedOpOutcome::Completed { summary }) => {
                                            ws.push_ok_notice(summary, cx);
                                            ws.refresh_active_repo(cx);
                                        }
                                        Ok(AdvancedOpOutcome::UpToDate) => {
                                            ws.push_ok_notice("Nothing to rebase", cx);
                                        }
                                        Ok(AdvancedOpOutcome::Conflicts { conflicted_files }) => {
                                            ws.finish_conflict_warning(
                                                format!(
                                                    "Rebase paused with {} conflict(s)",
                                                    conflicted_files.len()
                                                ),
                                                cx,
                                            );
                                        }
                                        Err(err) => ws.report_core_error(&err, cx),
                                    },
                                    cx,
                                );
                            }),
                        )),
                );
                Some(Self::dialog_backdrop(card, cx))
            }
            _ => None,
        }
    }
}

/// Swaps two interactive rebase rows while keeping `editing_msg_idx` attached to the same commit.
#[cfg(any(feature = "gui", test))]
fn swap_rebase_entries(
    entries: &mut [gitrust_core::RebasePlanEntry],
    editing_msg_idx: &mut Option<usize>,
    a: usize,
    b: usize,
) {
    if a >= entries.len() || b >= entries.len() || a == b {
        return;
    }
    entries.swap(a, b);
    if let Some(edit_i) = editing_msg_idx.as_mut() {
        if *edit_i == a {
            *edit_i = b;
        } else if *edit_i == b {
            *edit_i = a;
        }
    }
}

/// Writes the active rebase message editor text back into the currently edited row.
#[cfg(any(feature = "gui", test))]
fn flush_rebase_editing_message(
    entries: &mut [gitrust_core::RebasePlanEntry],
    editing_msg_idx: Option<usize>,
    raw_text: &str,
) {
    if let Some(edit_i) = editing_msg_idx
        && let Some(row) = entries.get_mut(edit_i)
    {
        let txt = raw_text.trim();
        row.new_message = (!txt.is_empty()).then(|| txt.to_string());
    }
}

#[cfg(test)]
mod tests {
    use gitrust_core::{RebaseAction, RebasePlanEntry};

    use super::{flush_rebase_editing_message, swap_rebase_entries};

    fn sample_entry(sha: &str, summary: &str) -> RebasePlanEntry {
        RebasePlanEntry {
            sha: sha.to_string(),
            short_sha: sha.chars().take(7).collect(),
            summary: summary.to_string(),
            author: "Dev".to_string(),
            action: RebaseAction::Pick,
            new_message: None,
        }
    }

    #[test]
    fn swap_rebase_entries_tracks_editing_index_in_both_directions() {
        let mut entries = vec![
            sample_entry("1111111", "first"),
            sample_entry("2222222", "second"),
            sample_entry("3333333", "third"),
        ];
        let mut editing = Some(1);

        // Moving the edited row up shifts editing index from 1 -> 0.
        swap_rebase_entries(&mut entries, &mut editing, 1, 0);
        assert_eq!(editing, Some(0));
        assert_eq!(entries[0].sha, "2222222");

        // Moving row 1 up into row 0 pushes the edited row from 0 -> 1.
        swap_rebase_entries(&mut entries, &mut editing, 1, 0);
        assert_eq!(editing, Some(1));
        assert_eq!(entries[1].sha, "2222222");

        // Swapping unrelated rows leaves editing index untouched.
        let mut editing_first = Some(0);
        swap_rebase_entries(&mut entries, &mut editing_first, 1, 2);
        assert_eq!(editing_first, Some(0));
    }

    #[test]
    fn flush_rebase_editing_message_persists_or_clears_trimmed_text() {
        let mut entries = vec![
            sample_entry("1111111", "first"),
            sample_entry("2222222", "second"),
        ];
        entries[1].action = RebaseAction::Reword;

        flush_rebase_editing_message(&mut entries, Some(1), "  updated subject \n");
        assert_eq!(entries[1].new_message.as_deref(), Some("updated subject"));

        flush_rebase_editing_message(&mut entries, Some(1), "   ");
        assert_eq!(entries[1].new_message, None);

        // Out-of-bounds or None editing index must be a safe no-op.
        flush_rebase_editing_message(&mut entries, Some(99), "ignored");
        flush_rebase_editing_message(&mut entries, None, "ignored");
        assert_eq!(entries[0].new_message, None);
        assert_eq!(entries[1].new_message, None);
    }

    #[test]
    fn swap_rebase_entries_ignores_out_of_bounds_and_preserves_none_editing_index() {
        let mut entries = vec![
            sample_entry("1111111", "first"),
            sample_entry("2222222", "second"),
        ];
        let mut editing = None;
        swap_rebase_entries(&mut entries, &mut editing, 0, 1);
        assert_eq!(editing, None);
        assert_eq!(entries[0].sha, "2222222");
        assert_eq!(entries[1].sha, "1111111");

        // Out-of-bounds indices must not panic or mutate entries/editing.
        let mut edit_some = Some(0);
        swap_rebase_entries(&mut entries, &mut edit_some, 0, 99);
        assert_eq!(edit_some, Some(0));
        assert_eq!(entries[0].sha, "2222222");
    }
}
