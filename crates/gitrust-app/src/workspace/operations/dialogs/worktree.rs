//! Worktree, repository group, nested discovery, container import, project entry, and batch fetch modals.

#[cfg(feature = "gui")]
use std::path::Path;

#[cfg(feature = "gui")]
use gpui::{
    AnyElement, Context, InteractiveElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    DiscoveredRepo, WorktreeSyncOutcome, WorktreeSyncStrategy, create_worktree,
    execute_sync_with_main_worktree,
};

#[cfg(feature = "gui")]
use crate::components::overlays::{ActiveOverlay, CommandId};
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::CenterTab;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_worktree_and_repo_modal(
        overlay: &ActiveOverlay,
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let palette = active_palette();
        match overlay {
            ActiveOverlay::RemoveWorktreeDialog {
                path,
                branch,
                dirty_count,
                force,
                delete_branch,
            } => {
                let dirty_count = *dirty_count;
                let force = *force;
                let delete_branch = *delete_branch;
                let can_delete_branch = !branch.starts_with("HEAD") && branch != "(bare)";
                let card = Self::dialog_card(460.0)
                    .child(Self::dialog_title(if is_tr {
                        "Worktree’yi kaldır"
                    } else {
                        "Remove linked worktree"
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(path.clone()),
                    )
                    .when(dirty_count > 0, |el| {
                        el.child(div().text_sm().text_color(palette.warning.gpui()).child(
                            if is_tr {
                                format!("{dirty_count} dosyada commit edilmemiş değişiklik var.")
                            } else {
                                format!("{dirty_count} file(s) have uncommitted changes.")
                            },
                        ))
                    })
                    .child(Self::action_chip(
                        "worktree-force",
                        if is_tr {
                            "Değişiklikleri silerek kaldır"
                        } else {
                            "Force removal (discard changes)"
                        },
                        force,
                        force,
                        cx.listener(|ws, _, _, cx| {
                            if let Some(ActiveOverlay::RemoveWorktreeDialog { force, .. }) =
                                &mut ws.overlay
                            {
                                *force = !*force;
                                cx.notify();
                            }
                        }),
                    ))
                    .when(can_delete_branch, |el| {
                        el.child(Self::action_chip(
                            "worktree-delete-branch",
                            if is_tr {
                                "Yerel branch’i de sil"
                            } else {
                                "Also delete local branch"
                            },
                            delete_branch,
                            false,
                            cx.listener(|ws, _, _, cx| {
                                if let Some(ActiveOverlay::RemoveWorktreeDialog {
                                    delete_branch,
                                    ..
                                }) = &mut ws.overlay
                                {
                                    *delete_branch = !*delete_branch;
                                    cx.notify();
                                }
                            }),
                        ))
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .when(dirty_count == 0 || force, |el| {
                                let path_submit = path.clone();
                                let branch_submit = branch.clone();
                                el.child(Self::dialog_primary_btn(
                                    "remove-worktree-submit",
                                    if is_tr { "Kaldır" } else { "Remove" },
                                    cx.listener(move |ws, _, window, cx| {
                                        ws.clear_overlay();
                                        ws.execute_command(
                                            CommandId::ExecuteRemoveWorktree {
                                                path: path_submit.clone(),
                                                delete_branch: (delete_branch && can_delete_branch)
                                                    .then(|| branch_submit.clone()),
                                                force,
                                            },
                                            window,
                                            cx,
                                        );
                                    }),
                                ))
                            }),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }
            ActiveOverlay::ContainerImportDialog {
                containers,
                selected,
                target_group,
            } => {
                let entries: Vec<_> = containers
                    .iter()
                    .flat_map(|(name, report)| {
                        report.discovered.iter().map(move |repo| {
                            (
                                name.clone(),
                                repo.display_name.clone(),
                                repo.relative_path.display().to_string(),
                            )
                        })
                    })
                    .collect();
                let count = entries.len();
                let any_selected = selected.iter().any(|&value| value);
                let truncated = containers.iter().any(|(_, report)| report.truncated);
                let list = gpui::uniform_list(
                    "container-import-list",
                    count,
                    cx.processor(move |ws, range: std::ops::Range<usize>, _, cx| {
                        let Some(ActiveOverlay::ContainerImportDialog { selected, .. }) =
                            &ws.overlay
                        else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|index| entries.get(index).map(|entry| (index, entry)))
                            .map(|(index, (folder, name, path))| {
                                let checked = selected.get(index).copied().unwrap_or(false);
                                div()
                                    .id(("container-entry", index))
                                    .w_full()
                                    .h(px(26.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .px(px(5.0))
                                    .cursor_pointer()
                                    .hover(|el| el.bg(palette.hover.gpui()))
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .child(if checked { "☑" } else { "☐" })
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .child(format!("{name} · {folder}/{path}")),
                                    )
                                    .on_click(cx.listener(move |ws, _, _, cx| {
                                        if let Some(ActiveOverlay::ContainerImportDialog {
                                            selected,
                                            ..
                                        }) = &mut ws.overlay
                                            && let Some(value) = selected.get_mut(index)
                                        {
                                            *value = !*value;
                                            cx.notify();
                                        }
                                    }))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .h(px((count.min(9) as f32 * 26.0).max(26.0)));
                let selected_label = format!(
                    "{} / {count}",
                    selected.iter().filter(|&&value| value).count()
                );
                let card = Self::dialog_card(510.0).child(Self::dialog_title(if is_tr { "Klasörde depolar bulundu" } else { "Repositories found in folder" }))
                    .child(div().text_xs().text_color(palette.muted.gpui()).child(if target_group.is_some() {
                        if is_tr { "Seçili depolar hedef gruba eklenir." } else { "Selected repositories will be added to the target group." }
                    } else if is_tr { "Her klasör için bir depo grubu oluşturulur." } else { "A repository group will be created for each folder." }))
                    .when(truncated, |el| el.child(div().text_xs().text_color(palette.warning.gpui()).child(if is_tr { "Tarama sınırına ulaşıldı." } else { "The directory scan limit was reached." })))
                    .child(list).child(div().flex().justify_end().items_center().gap(px(6.0))
                        .child(div().text_xs().text_color(palette.muted.gpui()).child(selected_label))
                        .child(Self::dialog_cancel_btn(is_tr, cx))
                        .when(any_selected, |el| el.child(Self::dialog_primary_btn("container-import-confirm", if is_tr { "İçe aktar" } else { "Import" }, cx.listener(move |ws, _, _, cx| {
                            let Some(ActiveOverlay::ContainerImportDialog { containers, selected, target_group }) = ws.take_overlay() else { return; };
                            let registry = ws.registry.clone();
                            ws.spawn_repo_write("Importing repositories…", move || {
                                let mut choices = selected.into_iter();
                                let mut count = 0;
                                for (name, report) in containers {
                                    let entries = report.discovered.into_iter().filter(|_| choices.next().unwrap_or(false)).collect();
                                    let group = target_group.map_or_else(|| gitrust_core::registry::BatchGroup::Named(name), gitrust_core::registry::BatchGroup::Existing);
                                    count += registry.register_batch(entries, Some(group), None)?.len();
                                }
                                Ok::<_, gitrust_core::CoreError>(count)
                            }, |ws, outcome, cx| match outcome {
                                Ok(count) => { ws.reload_registered_repos(None, cx); ws.push_ok_notice(format!("Imported {count} repositories"), cx); }
                                Err(err) => { ws.reload_registered_repos(None, cx); ws.report_core_error(&err, cx); }
                            }, cx);
                        })))));
                Some(Self::dialog_backdrop(card, cx))
            }
            ActiveOverlay::ProjectEntryDialog {
                path,
                action,
                name_input,
            } => {
                use gitrust_core::project_files::ProjectEntryAction;
                let name_input = name_input.clone();
                let title = match action {
                    ProjectEntryAction::CreateFile => {
                        if is_tr {
                            "Yeni dosya"
                        } else {
                            "New file"
                        }
                    }
                    ProjectEntryAction::CreateDirectory => {
                        if is_tr {
                            "Yeni klasör"
                        } else {
                            "New folder"
                        }
                    }
                    ProjectEntryAction::Rename { .. } => {
                        if is_tr {
                            "Yeniden adlandır"
                        } else {
                            "Rename"
                        }
                    }
                    ProjectEntryAction::Delete => return None,
                };
                let card = Self::dialog_card(380.0)
                    .child(Self::dialog_title(title))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(if path.is_empty() {
                                "/".to_string()
                            } else {
                                path.clone()
                            }),
                    )
                    .child(name_input)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .child(Self::dialog_primary_btn(
                                "project-entry-submit",
                                if is_tr { "Uygula" } else { "Apply" },
                                cx.listener(|ws, _, window, cx| {
                                    ws.execute_command(CommandId::SubmitProjectEntry, window, cx);
                                }),
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }
            ActiveOverlay::GroupDialog {
                rename_id,
                name_input,
            } => {
                let rename_id = *rename_id;
                let name_input = name_input.clone();
                let title = match (rename_id.is_some(), is_tr) {
                    (true, true) => "Depo Grubunu Yeniden Adlandır",
                    (true, false) => "Rename Repository Group",
                    (false, true) => "Yeni Depo Grubu Oluştur",
                    (false, false) => "Create Repository Group",
                };
                let name_input_submit = name_input.clone();
                let card = Self::dialog_card(400.0)
                    .child(Self::dialog_title(title))
                    .child(name_input)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .child(Self::dialog_primary_btn(
                                "op-group-submit",
                                if is_tr { "Kaydet" } else { "Save" },
                                cx.listener(move |this, _, _, cx| {
                                    let name = name_input_submit.read(cx).text().trim().to_string();
                                    if name.is_empty() {
                                        return;
                                    }
                                    let res = if let Some(gid) = rename_id {
                                        this.registry.rename_group(gid, name)
                                    } else {
                                        this.registry.create_group(name).map(|_| ())
                                    };
                                    this.clear_overlay();
                                    match res {
                                        Ok(()) => {
                                            this.reload_repo_groups(cx);
                                            this.push_ok_notice("Group saved", cx);
                                        }
                                        Err(e) => this.report_core_error(&e, cx),
                                    }
                                }),
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::NestedReposConfirmDialog {
                parent_name,
                discovered,
                selected,
                truncated,
                ..
            } => {
                let truncated = *truncated;
                let mut rows = div()
                    .id("op-nested-list")
                    .max_h(px(240.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(3.0));
                for (idx, repo) in discovered.iter().enumerate() {
                    let is_checked = selected.get(idx).copied().unwrap_or(true);
                    rows = rows.child(
                        div()
                            .id(("op-nested-row", idx))
                            .px(px(7.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(if is_checked {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(ActiveOverlay::NestedReposConfirmDialog {
                                        selected,
                                        ..
                                    }) = &mut this.overlay
                                        && let Some(slot) = selected.get_mut(idx)
                                    {
                                        *slot = !*slot;
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .font_family(crate::theme::active_code_font())
                                            .text_xs()
                                            .text_color(if is_checked {
                                                palette.primary.gpui()
                                            } else {
                                                palette.subtle.gpui()
                                            })
                                            .child(if is_checked { "[✓]" } else { "[ ]" }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.text.gpui())
                                            .child(repo.display_name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(crate::theme::active_code_font())
                                    .text_color(palette.subtle.gpui())
                                    .truncate()
                                    .child(repo.relative_path.display().to_string()),
                            ),
                    );
                }

                let discovered_count = discovered.len();

                let card = Self::dialog_card(500.0)
                    .child(Self::dialog_title(if is_tr {
                        "İç İçe Alt Depolar Bulundu"
                    } else {
                        "Nested Repositories Discovered"
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(if truncated {
                                format!(
                                    "{parent_name} — {discovered_count} repo(s) found (directory budget reached)"
                                )
                            } else {
                                format!(
                                    "{parent_name} — {discovered_count} nested repo(s) found"
                                )
                            }),
                    )
                    .child(rows)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .child(Self::dialog_secondary_btn(
                                "op-nested-as-group",
                                if is_tr {
                                    "Ayrı Grup Olarak Ekle"
                                } else {
                                    "Add as Separate Group"
                                },
                                cx.listener(|this, _, _, cx| {
                                    let Some(ActiveOverlay::NestedReposConfirmDialog {
                                        parent_name,
                                        discovered,
                                        selected,
                                        ..
                                    }) = this.take_overlay()
                                    else {
                                        return;
                                    };
                                    let chosen: Vec<DiscoveredRepo> = discovered
                                        .into_iter()
                                        .zip(selected)
                                        .filter_map(|(r, keep)| keep.then_some(r))
                                        .collect();
                                    let group = gitrust_core::registry::BatchGroup::Named(format!(
                                        "{parent_name} · Sub"
                                    ));
                                    match this.registry.register_batch(chosen, Some(group), None) {
                                        Ok(_) => this.reload_registered_repos(None, cx),
                                        Err(err) => this.report_core_error(&err, cx),
                                    }
                                }),
                            ))
                            .child(Self::dialog_primary_btn(
                                "op-nested-as-tree",
                                if is_tr {
                                    "Alt Ağaç Olarak Bağla"
                                } else {
                                    "Attach as Nested Tree"
                                },
                                cx.listener(|this, _, _, cx| {
                                    let Some(ActiveOverlay::NestedReposConfirmDialog {
                                        parent_worktree_id,
                                        discovered,
                                        selected,
                                        ..
                                    }) = this.take_overlay()
                                    else {
                                        return;
                                    };
                                    let chosen: Vec<DiscoveredRepo> = discovered
                                        .into_iter()
                                        .zip(selected)
                                        .filter_map(|(repo, keep)| keep.then_some(repo))
                                        .collect();
                                    match this.registry.register_batch(
                                        chosen,
                                        None,
                                        Some(parent_worktree_id),
                                    ) {
                                        Ok(_) => this.reload_registered_repos(None, cx),
                                        Err(err) => this.report_core_error(&err, cx),
                                    }
                                }),
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::BatchFetchDialog {
                title,
                running,
                results,
            } => {
                let running = *running;
                let mut rows = div()
                    .id("op-batch-fetch-rows")
                    .max_h(px(280.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(3.0));
                if running {
                    rows = rows.child(
                        div()
                            .p(px(10.0))
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(if is_tr {
                                format!("Fetch sürüyor · {} tamamlandı", results.len())
                            } else {
                                format!("Fetching · {} completed", results.len())
                            }),
                    );
                }
                {
                    for (idx, item) in results.iter().enumerate() {
                        let is_ok = item
                            .outcome
                            .as_ref()
                            .is_ok_and(|sum| sum.warnings.is_empty());
                        let detail = match &item.outcome {
                            Ok(sum) if !sum.warnings.is_empty() => sum.warnings.join(" · "),
                            Ok(sum) => format!(
                                "OK ({} updated, {} new, {} pruned)",
                                sum.updated_branches + sum.updated_tags,
                                sum.new_branches + sum.new_tags,
                                sum.pruned_branches + sum.pruned_tags
                            ),
                            Err(e) => e.clone(),
                        };
                        rows = rows.child(
                            div()
                                .id(("op-bf-row", idx))
                                .px(px(7.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(if is_ok {
                                    palette.border.gpui()
                                } else {
                                    palette.danger.gpui()
                                })
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.text.gpui())
                                                .child(item.display_name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .font_family(crate::theme::active_code_font())
                                                .text_color(if is_ok {
                                                    palette.success.gpui()
                                                } else {
                                                    palette.danger.gpui()
                                                })
                                                .truncate()
                                                .child(detail),
                                        ),
                                )
                                .when(!running && !is_ok, |el| {
                                    el.child(Self::dialog_secondary_btn(
                                        ("op-bf-retry", idx),
                                        if is_tr { "Tekrar Dene" } else { "Retry" },
                                        cx.listener(move |this, _, _, cx| {
                                            this.retry_single_batch_fetch(idx, cx);
                                        }),
                                    ))
                                }),
                        );
                    }
                }
                let card = Self::dialog_card(520.0)
                    .child(Self::dialog_title(title))
                    .child(rows)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .pt(px(4.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx)),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::CreateWorktreeDialog {
                create_new_branch,
                path_input,
                branch_input,
                base_input,
            } => {
                let create_new_branch = *create_new_branch;
                let path_input = path_input.clone();
                let branch_input = branch_input.clone();
                let base_input = base_input.clone();
                let path_browse = path_input.clone();
                let path_submit = path_input.clone();
                let branch_submit = branch_input.clone();
                let base_submit = base_input.clone();
                let card = Self::dialog_card(480.0)
                    .child(Self::dialog_title(if is_tr {
                        "Yeni Git Worktree Oluştur"
                    } else {
                        "Create Linked Git Worktree"
                    }))
                    .child(Self::dialog_field_label(if is_tr {
                        "Hedef Klasör Yolu"
                    } else {
                        "Target Folder Path"
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_1().min_w_0().child(path_input))
                            .child(Self::dialog_secondary_btn(
                                "op-wt-browse-path",
                                if is_tr { "Gözat…" } else { "Browse…" },
                                cx.listener(move |_this, _, _, cx| {
                                    Self::pick_native_directory_into(
                                        "Select Worktree Folder",
                                        path_browse.clone(),
                                        None,
                                        cx,
                                    );
                                }),
                            )),
                    )
                    .child(Self::dialog_field_label(if is_tr {
                        "Branch Adı"
                    } else {
                        "Branch Name"
                    }))
                    .child(branch_input)
                    .child(
                        div()
                            .id("op-wt-new-branch-toggle")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(ActiveOverlay::CreateWorktreeDialog {
                                        create_new_branch,
                                        ..
                                    }) = &mut this.overlay
                                    {
                                        *create_new_branch = !*create_new_branch;
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(if create_new_branch { "[✓]" } else { "[ ]" })
                            .child(if is_tr {
                                "Yeni branch oluştur (-b)"
                            } else {
                                "Create new branch (-b)"
                            }),
                    )
                    .when(create_new_branch, |el| {
                        el.child(Self::dialog_field_label(if is_tr {
                            "Başlangıç Noktası (isteğe bağlı, varsayılan HEAD)"
                        } else {
                            "Start Point (optional, default HEAD)"
                        }))
                        .child(base_input)
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .child(Self::dialog_cancel_btn(is_tr, cx))
                            .child(Self::dialog_primary_btn(
                                "op-wt-create-submit",
                                if is_tr { "Oluştur" } else { "Create Worktree" },
                                cx.listener(move |this, _, _, cx| {
                                    let Some(main_root) = this.active_main_repo_path() else {
                                        return;
                                    };
                                    let path = path_submit.read(cx).text().trim().to_string();
                                    let branch = branch_submit.read(cx).text().trim().to_string();
                                    let sp = base_submit.read(cx).text().trim().to_string();
                                    let expected_main = main_root.clone();
                                    let ok_msg = format!("Created worktree ({branch})");
                                    this.clear_overlay();
                                    this.spawn_repo_write(
                                        format!("Creating worktree ({branch})..."),
                                        move || {
                                            create_worktree(
                                                &main_root,
                                                Path::new(&path),
                                                &branch,
                                                create_new_branch,
                                                (!sp.is_empty()).then_some(sp.as_str()),
                                            )
                                            .map(|_| ())
                                        },
                                        move |ws, res, cx| match res {
                                            Ok(()) => {
                                                ws.push_ok_notice(ok_msg, cx);
                                                if ws.active_main_repo_path().as_deref()
                                                    == Some(expected_main.as_path())
                                                {
                                                    ws.refresh_active_repo(cx);
                                                }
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

            ActiveOverlay::WorktreeSyncDialog {
                plan,
                selected_strategy,
                use_remote_main,
            } => {
                let selected_strategy = *selected_strategy;
                let use_remote_main = *use_remote_main;
                let target_ref = if use_remote_main {
                    plan.remote_main_ref
                        .clone()
                        .unwrap_or_else(|| plan.main_branch.clone())
                } else {
                    plan.main_branch.clone()
                };
                let wt_path = plan.worktree_path.clone();
                let mut card = Self::dialog_card(480.0)
                    .child(Self::dialog_title(if is_tr {
                        "Ana Worktree ile Senkronize Et"
                    } else {
                        "Sync with Main Worktree"
                    }))
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .bg(palette.chrome.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_xs()
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.text.gpui())
                            .child(format!(
                                "{}  ←  {}   (↓{} behind · ↑{} ahead · {} dirty)",
                                plan.worktree_branch,
                                target_ref,
                                plan.behind_main,
                                plan.ahead_of_main,
                                plan.dirty_count
                            )),
                    );

                if let Some(ref rem) = plan.remote_main_ref {
                    card = card.child(
                        div()
                            .id("op-wt-sync-remote-toggle")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_xs()
                            .text_color(palette.remote.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(ActiveOverlay::WorktreeSyncDialog {
                                        use_remote_main,
                                        ..
                                    }) = &mut this.overlay
                                    {
                                        *use_remote_main = !*use_remote_main;
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(if use_remote_main { "[✓]" } else { "[ ]" })
                            .child(format!(
                                "Base on {rem} (+{} ahead of local {})",
                                plan.remote_main_ahead_of_local_main, plan.main_branch
                            )),
                    );
                }

                let (incoming, conflicts) = if use_remote_main {
                    (
                        &plan.remote_incoming_commits,
                        plan.remote_merge_conflict_preview,
                    )
                } else {
                    (&plan.incoming_commits, plan.merge_conflict_preview)
                };
                if !incoming.is_empty() {
                    card = card.child(
                        div()
                            .id("worktree-incoming-commits")
                            .max_h(px(90.0))
                            .overflow_y_scroll()
                            .p(px(5.0))
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .flex()
                            .flex_col()
                            .children(incoming.iter().map(|commit| {
                                div()
                                    .truncate()
                                    .child(format!("{} · {}", commit.short_sha, commit.summary))
                            })),
                    );
                }
                if conflicts == Some(true) {
                    card = card.child(div().text_xs().text_color(palette.warning.gpui()).child(
                        if is_tr {
                            "Commit önizlemesi merge çakışması gösteriyor."
                        } else {
                            "The commit preview predicts merge conflicts."
                        },
                    ));
                }

                for (strat, label, desc) in [
                    (
                        WorktreeSyncStrategy::FastForward,
                        "Fast-Forward (--ff-only)",
                        "Clean linear advance when no local commits diverge.",
                    ),
                    (
                        WorktreeSyncStrategy::RebaseAutostash,
                        "Rebase (--autostash)",
                        "Replay worktree commits cleanly on top of target branch.",
                    ),
                    (
                        WorktreeSyncStrategy::Merge,
                        "Merge",
                        "Preserve branch history with a merge commit.",
                    ),
                ] {
                    let active = selected_strategy == strat;
                    let is_rec = plan.recommended == strat;
                    card = card.child(
                        div()
                            .id(("op-wt-sync-strat", strat as usize))
                            .p(px(6.0))
                            .rounded(px(5.0))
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
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(ActiveOverlay::WorktreeSyncDialog {
                                        selected_strategy,
                                        ..
                                    }) = &mut this.overlay
                                    {
                                        *selected_strategy = strat;
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.text.gpui())
                                    .child(label)
                                    .when(is_rec, |el| {
                                        el.child(
                                            div()
                                                .px(px(4.0))
                                                .rounded(px(3.0))
                                                .bg(palette.primary.gpui())
                                                .text_size(px(10.0))
                                                .text_color(palette.primary_text.gpui())
                                                .child(if is_tr {
                                                    "Önerilen"
                                                } else {
                                                    "Recommended"
                                                }),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(palette.subtle.gpui())
                                    .child(desc),
                            ),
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
                            "op-wt-sync-run",
                            if is_tr { "Senkronize Et" } else { "Sync Now" },
                            cx.listener(move |this, _, _, cx| {
                                this.clear_overlay();
                                let expected_main = this.active_main_repo_path();
                                let wt_for_bg = wt_path.clone();
                                let wt_for_cb = wt_path.clone();
                                let target_for_bg = target_ref.clone();
                                this.spawn_repo_write(
                                    format!("Syncing worktree with {target_ref}..."),
                                    move || {
                                        execute_sync_with_main_worktree(
                                            &wt_for_bg,
                                            &target_for_bg,
                                            selected_strategy,
                                        )
                                    },
                                    move |ws, res, cx| match res {
                                        Ok(WorktreeSyncOutcome::UpToDate) => {
                                            ws.push_ok_notice("Worktree is already up to date", cx);
                                        }
                                        Ok(WorktreeSyncOutcome::Synced { target_ref, .. }) => {
                                            ws.push_ok_notice(
                                                format!("Synced worktree with {target_ref}"),
                                                cx,
                                            );
                                            if ws.active_main_repo_path() == expected_main {
                                                ws.refresh_active_repo(cx);
                                            }
                                        }
                                        Ok(WorktreeSyncOutcome::Conflicts {
                                            conflicted_files,
                                            ..
                                        }) => {
                                            ws.push_warn_notice(
                                                format!(
                                                    "Sync paused with {} conflict(s) — opening 3-Way Resolver",
                                                    conflicted_files.len()
                                                ),
                                                cx,
                                            );
                                            if ws.active_main_repo_path() == expected_main {
                                                let name = wt_for_cb.file_name().map_or_else(
                                                    || "worktree".to_string(),
                                                    |s| s.to_string_lossy().into_owned(),
                                                );
                                                ws.worktrees.active_override =
                                                    Some((name, wt_for_cb));
                                                ws.center_tab = CenterTab::Conflicts;
                                                ws.refresh_active_repo(cx);
                                            }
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
