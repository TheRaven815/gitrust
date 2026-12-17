//! Cherry-pick/Revert, Reset, Stash, Patch Shelf, and Remote management modal dialogs.

#[cfg(feature = "gui")]
use gpui::{
    AnyElement, Context, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled,
    div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    AdvancedOpOutcome, CherryPickOptions, ResetMode, add_remote, branch_from_stash,
    execute_cherry_pick, execute_reset, execute_revert, rename_remote, save_stash, set_remote_urls,
    shelve_selected_files,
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
    pub(super) fn render_git_op_modal(
        &self,
        overlay: &ActiveOverlay,
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let palette = active_palette();
        match overlay {
            ActiveOverlay::CherryPickDialog {
                shas,
                append_origin_x,
                mainline_parent,
                is_revert,
            } => {
                let append_origin_x = *append_origin_x;
                let mainline_parent = *mainline_parent;
                let is_revert = *is_revert;
                let title = if is_revert {
                    format!("Revert {} Commit(s)", shas.len())
                } else {
                    format!("Cherry-Pick {} Commit(s)", shas.len())
                };
                let mut card = Self::dialog_card(440.0)
                    .child(Self::dialog_title(&title))
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .bg(palette.chrome.gpui())
                            .font_family(crate::theme::active_code_font())
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(
                                shas.iter()
                                    .take(6)
                                    .map(|s| s.chars().take(7).collect::<String>())
                                    .collect::<Vec<_>>()
                                    .join(", "),
                            ),
                    );

                if !is_revert {
                    card = card.child(
                        div()
                            .id("op-cp-x-toggle")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(ActiveOverlay::CherryPickDialog {
                                    append_origin_x,
                                    ..
                                }) = &mut this.overlay
                                {
                                    *append_origin_x = !*append_origin_x;
                                    cx.notify();
                                }
                            }))
                            .child(if append_origin_x { "[✓]" } else { "[ ]" })
                            .child("Append origin reference (-x)"),
                    );
                }

                // Merge mainline parent selector (-m 1 / -m 2 / none)
                let mut mp_row = div().flex().items_center().gap(px(4.0)).child(
                    div()
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .child("Merge parent (-m):"),
                );
                for (opt, lbl) in [(None, "Auto"), (Some(1), "-m 1"), (Some(2), "-m 2")] {
                    let active = mainline_parent == opt;
                    mp_row = mp_row.child(
                        div()
                            .id(("op-cp-mp", opt.unwrap_or(0) as usize))
                            .px(px(6.0))
                            .py(px(2.0))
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
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ActiveOverlay::CherryPickDialog {
                                    mainline_parent,
                                    ..
                                }) = &mut this.overlay
                                {
                                    *mainline_parent = opt;
                                    cx.notify();
                                }
                            }))
                            .child(lbl),
                    );
                }
                card = card.child(mp_row).child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(6.0))
                        .pt(px(4.0))
                        .child(Self::dialog_cancel_btn(is_tr, cx))
                        .child(Self::dialog_primary_btn(
                            "op-cp-exec",
                            if is_revert { "Revert" } else { "Cherry-Pick" },
                            cx.listener(|this, _, _, cx| {
                                let Some(repo_path) = this.active_real_repo_path() else {
                                    return;
                                };
                                let Some(ActiveOverlay::CherryPickDialog {
                                    shas: shas_bg,
                                    append_origin_x,
                                    mainline_parent,
                                    is_revert,
                                }) = this.take_overlay()
                                else {
                                    return;
                                };
                                this.spawn_repo_write(
                                    if is_revert {
                                        "Reverting commit(s)..."
                                    } else {
                                        "Cherry-picking commit(s)..."
                                    },
                                    move || {
                                        if is_revert {
                                            execute_revert(&repo_path, &shas_bg, mainline_parent)
                                        } else {
                                            execute_cherry_pick(
                                                &repo_path,
                                                &shas_bg,
                                                CherryPickOptions {
                                                    append_origin_x,
                                                    mainline_parent,
                                                },
                                            )
                                        }
                                    },
                                    |ws, res, cx| match res {
                                        Ok(AdvancedOpOutcome::Completed { summary }) => {
                                            ws.push_ok_notice(summary, cx);
                                            ws.refresh_active_repo(cx);
                                        }
                                        Ok(AdvancedOpOutcome::Conflicts { conflicted_files }) => {
                                            ws.finish_conflict_warning(
                                                format!(
                                                    "Conflicts in {} file(s) — opening 3-Way Resolver",
                                                    conflicted_files.len()
                                                ),
                                                cx,
                                            );
                                        }
                                        Ok(AdvancedOpOutcome::UpToDate) => {}
                                        Err(err) => ws.report_core_error(&err, cx),
                                    },
                                    cx,
                                );
                            }),
                        )),
                );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::ResetDialog { preview, mode } => {
                let mode = *mode;
                let target_sha = preview.target_sha.clone();
                let short: String = target_sha.chars().take(7).collect();
                let mut mode_row = div().flex().gap(px(4.0));
                for (m, lbl) in [
                    (ResetMode::Soft, "Soft"),
                    (ResetMode::Mixed, "Mixed"),
                    (ResetMode::Keep, "Keep"),
                    (ResetMode::Hard, "Hard"),
                ] {
                    let active = mode == m;
                    let border = if active && m.is_destructive() {
                        palette.danger.gpui()
                    } else if active {
                        palette.active_border.gpui()
                    } else {
                        palette.border.gpui()
                    };
                    mode_row = mode_row.child(
                        div()
                            .id(("op-reset-mode", m as usize))
                            .flex_1()
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .bg(if active {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(border)
                            .flex()
                            .justify_center()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if m.is_destructive() {
                                palette.danger.gpui()
                            } else {
                                palette.text.gpui()
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ActiveOverlay::ResetDialog { mode, .. }) =
                                    &mut this.overlay
                                {
                                    *mode = m;
                                    cx.notify();
                                }
                            }))
                            .child(lbl),
                    );
                }

                let mut files_box = div()
                    .id("op-reset-files")
                    .max_h(px(130.0))
                    .overflow_y_scroll()
                    .p(px(6.0))
                    .rounded(px(5.0))
                    .bg(palette.chrome.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(2.0));
                for f in preview.affected_files.iter().take(30) {
                    files_box = files_box.child(
                        div()
                            .text_size(px(11.0))
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.muted.gpui())
                            .child(f.clone()),
                    );
                }
                if preview.affected_files.is_empty() {
                    files_box = files_box.child(
                        div()
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child("No commit diff files affected."),
                    );
                }

                let card = Self::dialog_card(480.0)
                    .child(Self::dialog_title(&format!("Reset HEAD → {short}")))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(format!(
                                "{} ({} commit(s) moved · {} dirty file(s))",
                                preview.target_summary,
                                preview.commits_moved,
                                preview.dirty_working_files.len()
                            )),
                    )
                    .child(mode_row)
                    .when(mode.is_destructive(), |el| {
                        el.child(
                            div()
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(5.0))
                                .bg(palette.diff.del_line_bg.gpui())
                                .border_1()
                                .border_color(palette.danger.gpui())
                                .text_xs()
                                .text_color(palette.danger.gpui())
                                .child(if is_tr {
                                    "DİKKAT: Hard / Keep reset kaydedilmemiş çalışma ağacı değişikliklerini kalıcı olarak silebilir!"
                                } else {
                                    "WARNING: Hard / Keep reset will permanently discard uncommitted working tree edits!"
                                }),
                        )
                    })
                    .child(files_box)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .child(Self::dialog_primary_btn(
                                "op-reset-exec",
                                &format!("Reset {}", mode.flag()),
                                cx.listener(move |this, _, _, cx| {
                                    let Some(repo_path) = this.active_real_repo_path() else {
                                        return;
                                    };
                                    let target = target_sha.clone();
                                    let ok_msg = format!("Reset {} to {short}", mode.flag());
                                    this.clear_overlay();
                                    this.spawn_repo_write(
                                        format!("Resetting {}...", mode.flag()),
                                        move || execute_reset(&repo_path, &target, mode),
                                        move |ws, res, cx| ws.finish_simple_op(res, &ok_msg, cx),
                                        cx,
                                    );
                                }),
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::SaveStashDialog {
                include_untracked,
                keep_index,
                message_input,
            } => {
                let include_untracked = *include_untracked;
                let keep_index = *keep_index;
                let message_input = message_input.clone();
                let msg_submit = message_input.clone();
                let card = Self::dialog_card(420.0)
                    .child(Self::dialog_title(if is_tr {
                        "Değişiklikleri Stash Olarak Kaydet"
                    } else {
                        "Save Working Tree to Stash"
                    }))
                    .child(message_input)
                    .child(
                        div()
                            .id("op-stash-u")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_xs()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(ActiveOverlay::SaveStashDialog {
                                    include_untracked,
                                    ..
                                }) = &mut this.overlay
                                {
                                    *include_untracked = !*include_untracked;
                                    cx.notify();
                                }
                            }))
                            .child(if include_untracked { "[✓]" } else { "[ ]" })
                            .child(if is_tr {
                                "Untracked dosyaları dahil et (-u)"
                            } else {
                                "Include untracked files (-u)"
                            }),
                    )
                    .child(
                        div()
                            .id("op-stash-ki")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_xs()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(ActiveOverlay::SaveStashDialog { keep_index, .. }) =
                                    &mut this.overlay
                                {
                                    *keep_index = !*keep_index;
                                    cx.notify();
                                }
                            }))
                            .child(if keep_index { "[✓]" } else { "[ ]" })
                            .child(if is_tr {
                                "Staged (indeks) alanını koru (--keep-index)"
                            } else {
                                "Keep staged changes (--keep-index)"
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .child(Self::dialog_primary_btn(
                                "op-stash-save-btn",
                                if is_tr { "Stash Kaydet" } else { "Save Stash" },
                                cx.listener(move |this, _, _, cx| {
                                    let Some(repo_path) = this.active_real_repo_path() else {
                                        return;
                                    };
                                    let msg = msg_submit.read(cx).text().trim().to_string();
                                    this.clear_overlay();
                                    this.spawn_repo_write(
                                        "Saving stash...",
                                        move || {
                                            save_stash(
                                                &repo_path,
                                                (!msg.is_empty()).then_some(msg.as_str()),
                                                include_untracked,
                                                keep_index,
                                            )
                                        },
                                        |ws, res, cx| {
                                            ws.finish_simple_op(res, "Saved changes to stash", cx);
                                        },
                                        cx,
                                    );
                                }),
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::StashBranchDialog {
                stash_ref,
                branch_input,
            } => {
                let branch_input = branch_input.clone();
                let branch_submit = branch_input.clone();
                let card = Self::dialog_card(420.0)
                    .child(Self::dialog_title(&format!("Branch from {stash_ref}")))
                    .child(Self::dialog_field_label(if is_tr {
                        "Yeni Branch Adı (Orijinal tabandan oluşturulur)"
                    } else {
                        "New Branch Name (Created from original stash base)"
                    }))
                    .child(branch_input)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .child(Self::dialog_primary_btn(
                                "op-stash-branch-exec",
                                if is_tr {
                                    "Branch Oluştur"
                                } else {
                                    "Create Branch"
                                },
                                {
                                    let stash_ref_submit = stash_ref.clone();
                                    cx.listener(move |this, _, _, cx| {
                                        let Some(repo_path) = this.active_real_repo_path() else {
                                            return;
                                        };
                                        let br = branch_submit.read(cx).text().trim().to_string();
                                        let st = stash_ref_submit.clone();
                                        let ok_msg = format!("Created branch '{br}' from {st}");
                                        this.clear_overlay();
                                        this.spawn_repo_write(
                                            format!("Creating branch '{br}' from {st}..."),
                                            move || branch_from_stash(&repo_path, &st, &br),
                                            move |ws, res, cx| {
                                                ws.finish_simple_op(res, &ok_msg, cx);
                                            },
                                            cx,
                                        );
                                    })
                                },
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::ShelveFilesDialog {
                revert_working_tree,
                name_input,
            } => {
                let revert_working_tree = *revert_working_tree;
                let name_input = name_input.clone();
                let name_submit = name_input.clone();
                let selected_paths: Vec<String> = self
                    .changes
                    .working_files
                    .iter()
                    .filter(|f| self.changes.unified_selection.is_selected(&f.path))
                    .map(|f| f.path.clone())
                    .collect();
                let effective_paths = if selected_paths.is_empty() {
                    self.changes
                        .working_files
                        .iter()
                        .map(|f| f.path.clone())
                        .collect()
                } else {
                    selected_paths
                };
                let count = effective_paths.len();
                let card = Self::dialog_card(440.0)
                    .child(Self::dialog_title(if is_tr {
                        "Bağımsız Patch Shelf'e Rafa Kaldır"
                    } else {
                        "Shelve Files to Independent Patch Shelf"
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(format!(
                                "{count} file(s) will be stored in <git-common-dir>/gitrust-shelf/ (refs/stash untouched)."
                            )),
                    )
                    .child(name_input)
                    .child(
                        div()
                            .id("op-shelf-revert-toggle")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_xs()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(ActiveOverlay::ShelveFilesDialog {
                                        revert_working_tree,
                                        ..
                                    }) = &mut this.overlay
                                    {
                                        *revert_working_tree = !*revert_working_tree;
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(if revert_working_tree { "[✓]" } else { "[ ]" })
                            .child(if is_tr {
                                "Rafa kaldırdıktan sonra çalışma ağacını temizle"
                            } else {
                                "Revert shelved files in working tree afterwards"
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .child(Self::dialog_primary_btn(
                                "op-shelf-exec",
                                if is_tr { "Rafa Kaldır" } else { "Shelve Files" },
                                cx.listener(move |this, _, _, cx| {
                                    let Some(repo_path) = this.active_real_repo_path() else {
                                        return;
                                    };
                                    let title = name_submit.read(cx).text().trim().to_string();
                                    let paths_bg = effective_paths.clone();
                                    this.clear_overlay();
                                    this.spawn_repo_write(
                                        "Shelving files...",
                                        move || {
                                            shelve_selected_files(
                                                &repo_path,
                                                &title,
                                                &paths_bg,
                                                revert_working_tree,
                                            )
                                            .map(|_| ())
                                        },
                                        |ws, res, cx| {
                                            ws.finish_simple_op(
                                                res,
                                                "Files shelved to Patch Shelf",
                                                cx,
                                            );
                                        },
                                        cx,
                                    );
                                }),
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::RemoteDialog {
                editing_name,
                name_input,
                fetch_url_input,
                push_url_input,
            } => {
                let name_input = name_input.clone();
                let fetch_url_input = fetch_url_input.clone();
                let push_url_input = push_url_input.clone();
                let is_edit = editing_name.is_some();
                let name_submit = name_input.clone();
                let fetch_submit = fetch_url_input.clone();
                let push_submit = push_url_input.clone();
                let card = Self::dialog_card(460.0)
                    .child(Self::dialog_title(match (is_edit, is_tr) {
                        (true, true) => "Remote Düzenle",
                        (true, false) => "Edit Remote",
                        (false, true) => "Yeni Remote Ekle",
                        (false, false) => "Add Remote",
                    }))
                    .child(Self::dialog_field_label("Name"))
                    .child(name_input)
                    .child(Self::dialog_field_label("Fetch URL"))
                    .child(fetch_url_input)
                    .child(Self::dialog_field_label("Push URL (optional)"))
                    .child(push_url_input)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .child(Self::dialog_primary_btn(
                                "op-remote-save",
                                if is_tr { "Kaydet" } else { "Save Remote" },
                                {
                                    let editing_submit = editing_name.clone();
                                    cx.listener(move |this, _, _, cx| {
                                        let Some(repo_path) = this.active_real_repo_path() else {
                                            return;
                                        };
                                        let name = name_submit.read(cx).text().trim().to_string();
                                        let fetch = fetch_submit.read(cx).text().trim().to_string();
                                        let push = push_submit.read(cx).text().trim().to_string();
                                        let editing = editing_submit.clone();
                                        let repo_for_check = repo_path.clone();
                                        let ok_msg = format!("Saved remote '{name}'");
                                        this.clear_overlay();
                                        this.spawn_repo_write(
                                            format!("Saving remote '{name}'..."),
                                            move || {
                                                let push_opt =
                                                    (!push.is_empty()).then_some(push.as_str());
                                                if let Some(ref old_name) = editing {
                                                    let r1 = if old_name == &name {
                                                        Ok(())
                                                    } else {
                                                        rename_remote(&repo_path, old_name, &name)
                                                    };
                                                    r1.and_then(|()| {
                                                        set_remote_urls(
                                                            &repo_path, &name, &fetch, push_opt,
                                                        )
                                                    })
                                                } else {
                                                    add_remote(&repo_path, &name, &fetch, push_opt)
                                                }
                                            },
                                            move |ws, res, cx| match res {
                                                Ok(()) => {
                                                    ws.push_ok_notice(ok_msg, cx);
                                                    if ws.active_real_repo_path().as_deref()
                                                        == Some(repo_for_check.as_path())
                                                    {
                                                        ws.can_publish_to_github = false;
                                                        ws.refresh_active_repo(cx);
                                                        ws.refresh_github_context(cx);
                                                    }
                                                }
                                                Err(err) => ws.report_core_error(&err, cx),
                                            },
                                            cx,
                                        );
                                    })
                                },
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            _ => None,
        }
    }
}
