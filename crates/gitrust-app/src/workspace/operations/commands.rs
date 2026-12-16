//! Domain-grouped advanced Git command dispatchers for `CockpitWorkspace`.

#[cfg(feature = "gui")]
use std::path::{Path, PathBuf};

#[cfg(feature = "gui")]
use gpui::{Context, Window};

#[cfg(feature = "gui")]
use gitrust_core::{
    AdvancedOpOutcome, BatchFetchTarget, Locale, MergeMode, OpRecoveryOutcome, ResetMode,
    abort_in_progress_op, active_locale, continue_in_progress_op, delete_shelf, drop_stash,
    lfs_fetch, lfs_prune, lfs_pull, lock_worktree, plan_sync_with_main_worktree, preview_merge,
    preview_reset, prune_worktrees, remove_remote, remove_worktree, restore_shelf,
    skip_in_progress_op, submodule_init, submodule_sync, submodule_update_recursive,
    unlock_worktree,
};

#[cfg(feature = "gui")]
use crate::components::overlays::{
    ActiveOverlay, CommandId, ConfirmDialogSpec, ConfirmSeverity, PendingDirtyAction,
};
#[cfg(feature = "gui")]
use crate::components::status_bar::NoticeLevel;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::{ActivityRailTab, CenterTab};
#[cfg(feature = "gui")]
use crate::workspace::state::AsyncRequestSeqs;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    /// Dispatches advanced Git operation commands across domain-specific handlers.
    pub(crate) fn handle_advanced_command(
        &mut self,
        cmd: CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let locale = active_locale();
        let cmd = match self.handle_project_and_group_command(cmd, locale, window, cx) {
            Ok(()) => return true,
            Err(unhandled) => unhandled,
        };
        let cmd = match self.handle_worktree_and_op_command(cmd, locale, window, cx) {
            Ok(()) => return true,
            Err(unhandled) => unhandled,
        };
        let cmd = match self.handle_stash_and_history_command(cmd, locale, window, cx) {
            Ok(()) => return true,
            Err(unhandled) => unhandled,
        };
        self.handle_repo_mgmt_command(cmd, locale, window, cx)
    }

    #[allow(clippy::too_many_lines)]
    fn handle_project_and_group_command(
        &mut self,
        cmd: CommandId,
        locale: Locale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), CommandId> {
        match cmd {
            CommandId::PreviewRegistryRemoval(target) => {
                match self.registry.preview_removal(target) {
                    Ok(impact) => {
                        let tr = locale == Locale::Tr;
                        let names = impact
                            .worktrees
                            .iter()
                            .take(8)
                            .map(|(_, _, name)| name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        self.overlay = Some(ActiveOverlay::ConfirmDialog(ConfirmDialogSpec {
                            severity: ConfirmSeverity::Warning,
                            title: if tr {
                                "Kayıtları kaldır"
                            } else {
                                "Remove registry entries"
                            }
                            .into(),
                            message: if tr {
                                format!("{} depo kaydı kaldırılacak.", impact.worktrees.len())
                            } else {
                                format!(
                                    "{} repository entries will be unregistered.",
                                    impact.worktrees.len()
                                )
                            },
                            target_summary: (!names.is_empty()).then_some(names),
                            safety_note: Some(
                                if tr {
                                    "Diskteki depolar korunur."
                                } else {
                                    "Repositories on disk are kept."
                                }
                                .into(),
                            ),
                            confirm_label: if tr { "Kaldır" } else { "Remove" }.into(),
                            on_confirm: CommandId::ApplyRegistryRemoval(impact),
                        }));
                    }
                    Err(err) => self.report_core_error(&err, cx),
                }
            }
            CommandId::ApplyRegistryRemoval(impact) => {
                if self.editor.dirty
                    && self
                        .active_repo()
                        .and_then(|repo| repo.worktree_id)
                        .is_some_and(|id| {
                            impact.worktrees.iter().any(|(target, _, _)| *target == id)
                        })
                {
                    self.push_warn_notice(
                        "Save or discard editor changes before unregistering the active repository",
                        cx,
                    );
                } else {
                    let removed_active = self
                        .active_repo()
                        .and_then(|repo| repo.worktree_id)
                        .is_some_and(|id| {
                            impact.worktrees.iter().any(|(target, _, _)| *target == id)
                        });
                    match self.registry.apply_removal(impact) {
                        Ok(_) => {
                            if removed_active {
                                self.editor.file_path = None;
                                self.editor.tabs.clear();
                                self.editor.tab_buffers.clear();
                                self.editor.dirty = false;
                                self.worktrees.active_override = None;
                            }
                            self.reload_registered_repos_then(
                                None,
                                move |ws, cx| {
                                    if removed_active && !ws.repos.is_empty() {
                                        ws.reload_project_files(cx);
                                    }
                                },
                                cx,
                            );
                        }
                        Err(err) => self.report_core_error(&err, cx),
                    }
                }
            }
            CommandId::DetachNestedRepo { parent, child } => {
                match self.registry.detach_nested_repo(parent, child) {
                    Ok(()) => self.reload_repo_groups(cx),
                    Err(err) => self.report_core_error(&err, cx),
                }
            }
            CommandId::WorktreePathAction { path, action } => {
                let result = match action {
                    0 => gitrust_core::platform::reveal_in_file_manager(Path::new(&path)),
                    1 => gitrust_core::platform::open_in_terminal(
                        Path::new(&path),
                        &self.prefs_store.snapshot().external_terminal,
                    ),
                    _ => {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(path));
                        Ok(())
                    }
                };
                if let Err(err) = result {
                    self.report_core_error(&err, cx);
                }
            }
            CommandId::RepoBoardPathAction { index, action } => {
                if let Some(repo) = self.repos.get(index) {
                    let path = Path::new(&repo.path);
                    let result = match action {
                        0 => gitrust_core::platform::reveal_in_file_manager(path),
                        1 => gitrust_core::platform::open_in_terminal(
                            path,
                            &self.prefs_store.snapshot().external_terminal,
                        ),
                        _ => {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                repo.path.clone(),
                            ));
                            Ok(())
                        }
                    };
                    if let Err(err) = result {
                        self.report_core_error(&err, cx);
                    }
                }
            }
            CommandId::RevertProjectHunk(index) => self.revert_active_editor_hunk(index, cx),
            CommandId::PreviewProjectHunk(index) => self.preview_editor_hunk(index, cx),
            CommandId::CopyProjectLocation(location) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(location));
            }
            CommandId::ApplyProjectEntry { path, action } => {
                self.apply_project_entry_action(path, action, cx);
            }
            CommandId::OpenProjectEntryDialog { path, action } => {
                use gitrust_core::project_files::ProjectEntryAction;
                if matches!(action, ProjectEntryAction::Delete) {
                    self.overlay = Some(ActiveOverlay::ConfirmDialog(ConfirmDialogSpec {
                        severity: ConfirmSeverity::Danger,
                        title: if locale == Locale::Tr {
                            "Proje öğesini sil"
                        } else {
                            "Delete project entry"
                        }
                        .into(),
                        message: if locale == Locale::Tr {
                            "Klasör yalnızca boşsa silinir."
                        } else {
                            "Folders can only be deleted when empty."
                        }
                        .into(),
                        target_summary: Some(path.clone()),
                        safety_note: None,
                        confirm_label: if locale == Locale::Tr {
                            "Sil"
                        } else {
                            "Delete"
                        }
                        .into(),
                        on_confirm: CommandId::ApplyProjectEntry { path, action },
                    }));
                } else {
                    let name = if matches!(action, ProjectEntryAction::Rename { .. }) {
                        path.rsplit('/').next().unwrap_or_default()
                    } else {
                        ""
                    };
                    let name_input = Self::new_modal_input(
                        if locale == Locale::Tr { "Ad" } else { "Name" },
                        name,
                        false,
                        cx,
                    );
                    name_input.update(cx, |field, cx| {
                        field.focus(window, cx);
                        cx.notify();
                    });
                    self.overlay = Some(ActiveOverlay::ProjectEntryDialog {
                        path,
                        action,
                        name_input,
                    });
                }
            }
            CommandId::SubmitProjectEntry => {
                use gitrust_core::project_files::ProjectEntryAction;
                let Some(ActiveOverlay::ProjectEntryDialog {
                    path,
                    action,
                    name_input,
                }) = self.overlay.clone()
                else {
                    return Ok(());
                };
                let name = name_input.read(cx).text().trim().to_owned();
                if name.is_empty()
                    || name.contains(['/', '\\'])
                    || matches!(name.as_str(), "." | "..")
                {
                    self.push_warn_notice("Enter a single file or folder name", cx);
                    return Ok(());
                }
                let (path, action) = match action {
                    ProjectEntryAction::Rename { .. } => {
                        let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
                        let destination = if parent.is_empty() {
                            name
                        } else {
                            format!("{parent}/{name}")
                        };
                        (path, ProjectEntryAction::Rename { destination })
                    }
                    _ => (
                        if path.is_empty() {
                            name
                        } else {
                            format!("{path}/{name}")
                        },
                        action,
                    ),
                };
                self.clear_overlay();
                self.apply_project_entry_action(path, action, cx);
            }
            // ---------------- Groups, Nested Discovery & Batch Fetch ----------------
            CommandId::OpenCreateGroupDialog => {
                let name_input = Self::new_modal_input(
                    if locale == Locale::Tr {
                        "Grup adı (örn. Backend, Mikroservisler)..."
                    } else {
                        "Group name (e.g. Backend, Microservices)..."
                    },
                    "",
                    false,
                    cx,
                );
                name_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                self.overlay = Some(ActiveOverlay::GroupDialog {
                    rename_id: None,
                    name_input,
                });
            }
            CommandId::OpenRenameGroupDialog {
                group_id,
                current_name,
            } => {
                let name_input = Self::new_modal_input("Group name...", current_name, false, cx);
                name_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                self.overlay = Some(ActiveOverlay::GroupDialog {
                    rename_id: Some(group_id),
                    name_input,
                });
            }
            CommandId::DeleteGroup(group_id) => {
                let is_tr = active_locale() == Locale::Tr;
                let group_name = self
                    .repo_groups
                    .iter()
                    .find(|g| g.id == group_id)
                    .map_or_else(|| format!("#{group_id}"), |g| g.name.clone());
                let member_count = self
                    .group_memberships
                    .get(&group_id)
                    .map_or(0, Vec::len);
                self.overlay = Some(ActiveOverlay::ConfirmDialog(ConfirmDialogSpec {
                    severity: ConfirmSeverity::Warning,
                    title: if is_tr {
                        "Depo Grubunu Sil".to_string()
                    } else {
                        "Delete Repository Group".to_string()
                    },
                    message: if is_tr {
                        format!(
                            "\"{group_name}\" grubu silinecek ({member_count} depo gruptan çıkarılacak)."
                        )
                    } else {
                        format!(
                            "Delete group \"{group_name}\" ({member_count} repository(ies) will be ungrouped)."
                        )
                    },
                    target_summary: Some(group_name),
                    safety_note: Some(
                        if is_tr {
                            "Depolar diskten veya listeden silinmez; yalnızca grupsuz alana taşınır."
                        } else {
                            "Repositories are not deleted from disk or removed; they only move to ungrouped."
                        }
                        .to_string(),
                    ),
                    confirm_label: if is_tr {
                        "Grubu Sil".to_string()
                    } else {
                        "Delete Group".to_string()
                    },
                    on_confirm: CommandId::ExecuteDeleteGroup(group_id),
                }));
            }
            CommandId::ExecuteDeleteGroup(group_id) => {
                match self.registry.delete_group(group_id) {
                    Ok(()) => {
                        self.reload_repo_groups(cx);
                        let msg = if active_locale() == Locale::Tr {
                            "Depo grubu silindi"
                        } else {
                            "Repository group deleted"
                        };
                        self.push_ok_notice(msg, cx);
                    }
                    Err(err) => self.report_core_error(&err, cx),
                }
            }
            CommandId::ToggleGroupCollapsed(group_id) => {
                if let Some(g) = self.repo_groups.iter().find(|g| g.id == group_id) {
                    let next = !g.collapsed;
                    let _ = self.registry.set_group_collapsed(group_id, next);
                    self.reload_repo_groups(cx);
                }
            }
            CommandId::AddRepoToGroup {
                group_id,
                worktree_id,
            } => {
                let _ = self.registry.add_worktree_to_group(group_id, worktree_id);
                self.reload_repo_groups(cx);
            }
            CommandId::RemoveRepoFromGroup {
                group_id,
                worktree_id,
            } => {
                let _ = self
                    .registry
                    .remove_worktree_from_group(group_id, worktree_id);
                self.reload_repo_groups(cx);
            }
            CommandId::MoveRepoInGroup {
                group_id,
                worktree_id,
                delta,
            } => {
                if let Some(list) = self.group_memberships.get(&group_id).cloned()
                    && let Some(pos) = list.iter().position(|id| *id == worktree_id)
                {
                    let target = if delta < 0 {
                        pos.saturating_sub(1)
                    } else {
                        (pos + 1).min(list.len().saturating_sub(1))
                    };
                    if target != pos {
                        let mut next = list;
                        next.swap(pos, target);
                        let _ = self.registry.reorder_group_worktrees(group_id, next);
                        self.reload_repo_groups(cx);
                    }
                }
            }
            CommandId::MoveGroupOrder { group_id, delta } => {
                let ids: Vec<i64> = self.repo_groups.iter().map(|g| g.id).collect();
                if let Some(pos) = ids.iter().position(|id| *id == group_id) {
                    let target = if delta < 0 {
                        pos.saturating_sub(1)
                    } else {
                        (pos + 1).min(ids.len().saturating_sub(1))
                    };
                    if target != pos {
                        let mut next = ids;
                        next.swap(pos, target);
                        let _ = self.registry.reorder_groups(next);
                        self.reload_repo_groups(cx);
                    }
                }
            }
            CommandId::ScanNestedReposActive => {
                self.start_async_nested_scan(cx);
            }
            CommandId::BatchFetchGroup(group_id) => {
                let title = self
                    .repo_groups
                    .iter()
                    .find(|g| g.id == group_id)
                    .map_or_else(
                        || "Group Fetch".to_string(),
                        |g| format!("Fetch · {}", g.name),
                    );
                let member_ids = self
                    .group_memberships
                    .get(&group_id)
                    .cloned()
                    .unwrap_or_default();
                let targets: Vec<BatchFetchTarget> = member_ids
                    .into_iter()
                    .filter_map(|wt_id| {
                        self.repos
                            .iter()
                            .find(|r| r.worktree_id == Some(wt_id))
                            .map(|r| BatchFetchTarget {
                                worktree_id: r.worktree_id,
                                display_name: r.name.clone(),
                                path: PathBuf::from(&r.path),
                            })
                    })
                    .collect();
                self.start_batch_fetch(title, targets, cx);
            }
            CommandId::BatchFetchParentAndNested(parent_id) => {
                let mut targets = Vec::new();
                if let Some(parent) = self.repos.iter().find(|r| r.worktree_id == Some(parent_id)) {
                    targets.push(BatchFetchTarget {
                        worktree_id: parent.worktree_id,
                        display_name: parent.name.clone(),
                        path: PathBuf::from(&parent.path),
                    });
                }
                if let Some(children) = self.nested_repos.get(&parent_id) {
                    for ch in children {
                        if let Some(repo) = self
                            .repos
                            .iter()
                            .find(|r| r.worktree_id == Some(ch.child_worktree_id))
                        {
                            targets.push(BatchFetchTarget {
                                worktree_id: repo.worktree_id,
                                display_name: repo.name.clone(),
                                path: PathBuf::from(&repo.path),
                            });
                        }
                    }
                }
                self.start_batch_fetch("Fetch Parent + Nested".to_string(), targets, cx);
            }
            CommandId::BatchFetchAllRepos => {
                let targets: Vec<BatchFetchTarget> = self
                    .repos
                    .iter()
                    .map(|r| BatchFetchTarget {
                        worktree_id: r.worktree_id,
                        display_name: r.name.clone(),
                        path: PathBuf::from(&r.path),
                    })
                    .collect();
                let title = if locale == Locale::Tr {
                    "Toplu Fetch (Tüm Depolar)".to_string()
                } else {
                    "Batch Fetch (All Repositories)".to_string()
                };
                self.start_batch_fetch(title, targets, cx);
            }
            other => return Err(other),
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn handle_worktree_and_op_command(
        &mut self,
        cmd: CommandId,
        locale: Locale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), CommandId> {
        match cmd {
            // ---------------- Worktrees ----------------
            CommandId::OpenCreateWorktreeDialog => {
                let default_path = self.active_repo().map_or_else(String::new, |r| {
                    let p = PathBuf::from(&r.path);
                    let parent = p.parent().unwrap_or(&p);
                    parent
                        .join(format!("{}-wt", r.name))
                        .to_string_lossy()
                        .into_owned()
                });
                let path_input =
                    Self::new_modal_input("Target folder path...", default_path, false, cx);
                path_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                let branch_input =
                    Self::new_modal_input("Branch name (e.g. feature/my-wt)...", "", false, cx);
                let base_input =
                    Self::new_modal_input("Start point (optional, default HEAD)...", "", false, cx);
                self.overlay = Some(ActiveOverlay::CreateWorktreeDialog {
                    create_new_branch: true,
                    path_input,
                    branch_input,
                    base_input,
                });
            }
            CommandId::SwitchToWorktreeContext { name, path } => {
                if self.guard_unsaved_editor(
                    PendingDirtyAction::SwitchWorktree {
                        name: name.clone(),
                        path: path.clone(),
                    },
                    cx,
                ) {
                    return Ok(());
                }
                self.switch_to_worktree_context_unchecked(&name, path, cx);
            }
            CommandId::ReturnToMainWorktree => {
                self.exit_linked_worktree(cx);
            }
            CommandId::ToggleLockWorktree {
                path,
                currently_locked,
            } => {
                if let Some(main_root) = self.active_main_repo_path() {
                    let wt = PathBuf::from(&path);
                    let expected_main = main_root.clone();
                    let label = if currently_locked {
                        "Unlocking worktree..."
                    } else {
                        "Locking worktree..."
                    };
                    let ok_msg = if currently_locked {
                        "Worktree unlocked"
                    } else {
                        "Worktree locked"
                    };
                    self.spawn_repo_write(
                        label,
                        move || {
                            if currently_locked {
                                unlock_worktree(&main_root, &wt)
                            } else {
                                lock_worktree(&main_root, &wt, Some("Locked in GitRust"))
                            }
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
                }
            }
            CommandId::PruneWorktrees => {
                if let Some(main_root) = self.active_main_repo_path() {
                    let expected_main = main_root.clone();
                    self.spawn_repo_write(
                        "Pruning stale worktrees...",
                        move || prune_worktrees(&main_root),
                        move |ws, res, cx| match res {
                            Ok(()) => {
                                ws.push_ok_notice("Stale worktrees pruned", cx);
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
                }
            }
            CommandId::RemoveWorktreeConfirm { path, branch } => {
                let dirty_count = self
                    .worktrees
                    .detailed
                    .iter()
                    .find(|worktree| worktree.path == Path::new(&path))
                    .map_or(0, |worktree| worktree.dirty_count);
                self.overlay = Some(ActiveOverlay::RemoveWorktreeDialog {
                    path,
                    branch,
                    dirty_count,
                    force: false,
                    delete_branch: false,
                });
            }
            CommandId::ExecuteRemoveWorktree {
                path,
                delete_branch,
                force,
            } => {
                if let Some(main_root) = self.active_main_repo_path() {
                    let active = self
                        .worktrees
                        .active_override
                        .as_ref()
                        .is_some_and(|(_, p)| p == Path::new(&path));
                    if active && self.editor.dirty {
                        self.push_warn_notice(
                            "Save or discard editor changes before removing this worktree",
                            cx,
                        );
                        return Ok(());
                    }
                    self.spawn_repo_write(
                        "Removing worktree…",
                        move || {
                            remove_worktree(
                                &main_root,
                                Path::new(&path),
                                force,
                                delete_branch.as_deref(),
                            )
                        },
                        move |ws, result, cx| {
                            if result.is_ok() && active {
                                ws.exit_linked_worktree_unchecked(cx);
                            }
                            ws.finish_simple_op(result, "Worktree removed", cx);
                        },
                        cx,
                    );
                }
            }
            CommandId::OpenWorktreeSyncDialog(wt_path) => {
                if let Some(main_root) = self.active_main_repo_path() {
                    cx.spawn(async move |this, cx| {
                        let expected = main_root.clone();
                        let result = cx
                            .background_executor()
                            .spawn(async move {
                                plan_sync_with_main_worktree(Path::new(&wt_path), &main_root)
                            })
                            .await;
                        let _ = this.update(cx, |ws, cx| {
                            if ws.active_main_repo_path().as_ref() != Some(&expected) {
                                return;
                            }
                            match result {
                                Ok(plan) => {
                                    let selected_strategy = plan.recommended;
                                    let use_remote_main = plan.remote_main_ahead_of_local_main > 0
                                        && plan.remote_main_ref.is_some();
                                    ws.overlay = Some(ActiveOverlay::WorktreeSyncDialog {
                                        plan,
                                        selected_strategy,
                                        use_remote_main,
                                    });
                                    cx.notify();
                                }
                                Err(err) => ws.report_core_error(&err, cx),
                            }
                        });
                    })
                    .detach();
                }
            }

            // ---------------- Conflict Resolver & Recovery ----------------
            CommandId::OpenConflictResolver(path_opt) => {
                self.rail_tab = ActivityRailTab::Git;
                self.center_tab = CenterTab::Conflicts;
                let target = path_opt.or_else(|| {
                    self.in_progress_op
                        .as_ref()
                        .and_then(|op| op.conflicted_files.first().cloned())
                });
                if let Some(p) = target {
                    self.load_conflict_file(&p, cx);
                }
            }
            CommandId::ContinueInProgressOp => {
                if let (Some(repo_path), Some(op)) =
                    (self.active_real_repo_path(), self.in_progress_op.clone())
                {
                    let kind = op.kind;
                    self.spawn_repo_write(
                        "Continuing operation...",
                        move || continue_in_progress_op(&repo_path, kind),
                        |ws, res, cx| match res {
                            Ok(OpRecoveryOutcome::Completed) => {
                                ws.push_ok_notice("Operation completed cleanly", cx);
                                ws.refresh_active_repo(cx);
                            }
                            Ok(OpRecoveryOutcome::StillConflicted(next)) => {
                                ws.in_progress_op = Some(next.clone());
                                if let Some(first) = next.conflicted_files.first() {
                                    ws.load_conflict_file(first, cx);
                                }
                                ws.center_tab = CenterTab::Conflicts;
                                ws.push_warn_notice(
                                    format!(
                                        "{} conflicted file(s) remaining",
                                        next.conflicted_files.len()
                                    ),
                                    cx,
                                );
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            CommandId::SkipInProgressOp => {
                if let (Some(repo_path), Some(op)) =
                    (self.active_real_repo_path(), self.in_progress_op.clone())
                {
                    let kind = op.kind;
                    self.spawn_repo_write(
                        "Skipping commit...",
                        move || skip_in_progress_op(&repo_path, kind),
                        |ws, res, cx| match res {
                            Ok(OpRecoveryOutcome::Completed) => {
                                ws.push_ok_notice("Skipped commit; operation completed", cx);
                                ws.refresh_active_repo(cx);
                            }
                            Ok(OpRecoveryOutcome::StillConflicted(next)) => {
                                ws.in_progress_op = Some(next);
                                ws.center_tab = CenterTab::Conflicts;
                                ws.refresh_active_repo(cx);
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            CommandId::AbortInProgressOpConfirm => {
                if let Some(ref op) = self.in_progress_op {
                    let op_name = if locale == Locale::Tr {
                        op.kind.label_tr()
                    } else {
                        op.kind.label_en()
                    };
                    self.overlay = Some(ActiveOverlay::ConfirmDialog(ConfirmDialogSpec {
                        severity: ConfirmSeverity::Danger,
                        title: if locale == Locale::Tr {
                            format!("{op_name} İşlemini İptal Et (Abort)")
                        } else {
                            format!("Abort {op_name}")
                        },
                        message: if locale == Locale::Tr {
                            "Devam eden işlem iptal edilecek ve çalışma ağacı önceki durumuna döndürülecek."
                                .to_string()
                        } else {
                            "The in-progress operation will be aborted and the repository restored to its previous state."
                                .to_string()
                        },
                        target_summary: Some(format!(
                            "git {} --abort",
                            op.kind.label_en().to_ascii_lowercase()
                        )),
                        safety_note: None,
                        confirm_label: if locale == Locale::Tr {
                            "İptal Et (Abort)".to_string()
                        } else {
                            "Abort Operation".to_string()
                        },
                        on_confirm: CommandId::ExecuteAbortInProgressOp,
                    }));
                }
            }
            CommandId::ExecuteAbortInProgressOp => {
                if let (Some(repo_path), Some(op)) =
                    (self.active_real_repo_path(), self.in_progress_op.clone())
                {
                    let kind = op.kind;
                    self.spawn_repo_write(
                        "Aborting operation...",
                        move || abort_in_progress_op(&repo_path, kind),
                        |ws, res, cx| ws.finish_simple_op(res, "Operation aborted", cx),
                        cx,
                    );
                }
            }

            // ---------------- Merge, Interactive Rebase, Cherry-Pick, Revert, Reset ----------------
            CommandId::OpenMergeDialog(source_opt) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    let source = source_opt.unwrap_or_else(|| {
                        self.branches
                            .iter()
                            .find(|b| {
                                b.kind == crate::workspace::model::RefKind::Local
                                    || b.kind == crate::workspace::model::RefKind::Remote
                            })
                            .map_or_else(|| "main".to_string(), |b| b.name.clone())
                    });
                    let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.op_preview);
                    let repo_for_check = repo_path.clone();
                    cx.spawn(async move |this, cx| {
                        let res = cx
                            .background_executor()
                            .spawn(async move { preview_merge(&repo_path, &source) })
                            .await;
                        let _ = this.update(cx, |ws, cx| {
                            if ws.async_seqs.op_preview != seq
                                || ws.active_real_repo_path().as_deref()
                                    != Some(repo_for_check.as_path())
                            {
                                return;
                            }
                            match res {
                                Ok(preview) => {
                                    let message_input = Self::new_modal_input(
                                        "Custom merge commit message (optional)...",
                                        "",
                                        false,
                                        cx,
                                    );
                                    let default_mode = if preview.can_fast_forward {
                                        MergeMode::Default
                                    } else {
                                        MergeMode::NoFf
                                    };
                                    ws.overlay = Some(ActiveOverlay::MergeDialog {
                                        preview,
                                        mode: default_mode,
                                        message_input,
                                    });
                                    cx.notify();
                                }
                                Err(err) => ws.report_core_error(&err, cx),
                            }
                        });
                    })
                    .detach();
                }
            }
            CommandId::OpenStandardRebaseDialog(onto_ref) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.op_preview);
                    let repo_for_check = repo_path.clone();
                    cx.spawn(async move |this, cx| {
                        let res = cx
                            .background_executor()
                            .spawn(
                                async move { gitrust_core::preview_rebase(&repo_path, &onto_ref) },
                            )
                            .await;
                        let _ = this.update(cx, |ws, cx| {
                            if ws.async_seqs.op_preview != seq
                                || ws.active_real_repo_path().as_deref()
                                    != Some(repo_for_check.as_path())
                            {
                                return;
                            }
                            match res {
                                Ok(preview) => {
                                    let autostash = preview.dirty_working_files > 0;
                                    ws.overlay =
                                        Some(ActiveOverlay::RebaseDialog { preview, autostash });
                                    cx.notify();
                                }
                                Err(err) => ws.report_core_error(&err, cx),
                            }
                        });
                    })
                    .detach();
                }
            }
            CommandId::CheckoutAndRebaseOntoCurrent(branch) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    let onto = self
                        .active_repo()
                        .map(|r| r.active_branch.clone())
                        .filter(|b| !b.trim().is_empty() && b != "HEAD")
                        .unwrap_or_else(|| "HEAD".to_string());
                    let autostash = !self.changes.working_files.is_empty();
                    let branch_label = branch.clone();
                    let onto_label = onto.clone();
                    self.spawn_repo_write(
                        format!("Checking out & rebasing {branch}..."),
                        move || {
                            gitrust_core::checkout_and_rebase(
                                &repo_path, &branch, &onto, autostash,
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
                                        "`{branch_label}` is already up to date with `{onto_label}`"
                                    ),
                                    cx,
                                );
                                ws.refresh_active_repo(cx);
                            }
                            Ok(AdvancedOpOutcome::Conflicts { conflicted_files }) => {
                                ws.finish_conflict_warning(
                                    format!(
                                        "Rebase paused with {} conflict(s) — open Conflict Resolver",
                                        conflicted_files.len()
                                    ),
                                    cx,
                                );
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            CommandId::OpenInteractiveRebaseDialog(base_ref) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    let looks_like_sha = (7..=40).contains(&base_ref.len())
                        && base_ref.bytes().all(|b| b.is_ascii_hexdigit());
                    let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.op_preview);
                    let repo_for_check = repo_path.clone();
                    cx.spawn(async move |this, cx| {
                        let res = cx
                            .background_executor()
                            .spawn(async move {
                                gitrust_core::load_interactive_rebase_plan(
                                    &repo_path,
                                    &base_ref,
                                    looks_like_sha,
                                )
                            })
                            .await;
                        let _ = this.update(cx, |ws, cx| {
                            if ws.async_seqs.op_preview != seq
                                || ws.active_real_repo_path().as_deref()
                                    != Some(repo_for_check.as_path())
                            {
                                return;
                            }
                            match res {
                                Ok(plan) if plan.entries.is_empty() => {
                                    ws.push_warn_notice(
                                        "No commits between selected base and HEAD to rebase",
                                        cx,
                                    );
                                }
                                Ok(plan) => {
                                    let message_input = Self::new_modal_input(
                                        "New commit message for Reword / Squash...",
                                        "",
                                        true,
                                        cx,
                                    );
                                    ws.overlay = Some(ActiveOverlay::InteractiveRebaseDialog {
                                        base_ref: plan.base_ref,
                                        entries: plan.entries,
                                        editing_msg_idx: None,
                                        message_input,
                                    });
                                    cx.notify();
                                }
                                Err(err) => ws.report_core_error(&err, cx),
                            }
                        });
                    })
                    .detach();
                }
            }
            CommandId::OpenCherryPickDialog(shas) => {
                if !shas.is_empty() {
                    let batch_has_merge = shas.len() > 1
                        && shas.iter().any(|sha| {
                            self.history
                                .commits
                                .iter()
                                .find(|c| c.sha == *sha)
                                .is_some_and(|c| c.parents.len() > 1)
                        });
                    if batch_has_merge {
                        let msg = if gitrust_core::active_locale() == gitrust_core::Locale::Tr {
                            "Toplu cherry-pick bir merge commit içeriyor — merge commit'leri tekil olarak mainline (-m) seçerek cherry-pick yapın."
                        } else {
                            "Batch cherry-pick includes a merge commit — cherry-pick merge commits individually with a mainline parent (-m)."
                        };
                        self.push_warn_notice(msg, cx);
                    } else {
                        self.overlay = Some(ActiveOverlay::CherryPickDialog {
                            shas,
                            append_origin_x: true,
                            mainline_parent: None,
                            is_revert: false,
                        });
                    }
                }
            }
            other => return Err(other),
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn handle_stash_and_history_command(
        &mut self,
        cmd: CommandId,
        locale: Locale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), CommandId> {
        match cmd {
            CommandId::OpenRevertDialog(shas) => {
                if !shas.is_empty() {
                    self.overlay = Some(ActiveOverlay::CherryPickDialog {
                        shas,
                        append_origin_x: false,
                        mainline_parent: None,
                        is_revert: true,
                    });
                }
            }
            CommandId::OpenResetDialog(target_sha) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.op_preview);
                    let repo_for_check = repo_path.clone();
                    cx.spawn(async move |this, cx| {
                        let res = cx
                            .background_executor()
                            .spawn(async move { preview_reset(&repo_path, &target_sha) })
                            .await;
                        let _ = this.update(cx, |ws, cx| {
                            if ws.async_seqs.op_preview != seq
                                || ws.active_real_repo_path().as_deref()
                                    != Some(repo_for_check.as_path())
                            {
                                return;
                            }
                            match res {
                                Ok(preview) => {
                                    ws.overlay = Some(ActiveOverlay::ResetDialog {
                                        preview,
                                        mode: ResetMode::Mixed,
                                    });
                                    cx.notify();
                                }
                                Err(err) => ws.report_core_error(&err, cx),
                            }
                        });
                    })
                    .detach();
                }
            }

            // ---------------- Stash & Independent Patch Shelf ----------------
            CommandId::OpenSaveStashDialog => {
                let message_input =
                    Self::new_modal_input("Stash message (optional)...", "", false, cx);
                message_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                self.overlay = Some(ActiveOverlay::SaveStashDialog {
                    include_untracked: true,
                    keep_index: false,
                    message_input,
                });
            }
            CommandId::SelectStashRef(stash_ref) => {
                self.select_stash_for_preview(&stash_ref, cx);
            }
            CommandId::ApplyStash(stash_ref) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    let target = self
                        .detailed_stashes
                        .iter()
                        .find(|s| s.reference == stash_ref || s.oid == stash_ref)
                        .map_or_else(|| stash_ref.clone(), |s| s.oid.clone());
                    let restore_index = self.stash_restore_index;
                    let short: String = target.chars().take(7).collect();
                    let msg = if restore_index {
                        format!("Applied stash {short} (with --index)")
                    } else {
                        format!("Applied stash {short}")
                    };
                    self.spawn_repo_write(
                        format!("Applying stash {short}..."),
                        move || {
                            gitrust_core::apply_stash_with_options(
                                &repo_path,
                                &target,
                                restore_index,
                            )
                        },
                        move |ws, res, cx| ws.finish_simple_op(res, &msg, cx),
                        cx,
                    );
                }
            }
            CommandId::PopStash(stash_ref) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    let target = self
                        .detailed_stashes
                        .iter()
                        .find(|s| s.reference == stash_ref || s.oid == stash_ref)
                        .map_or_else(|| stash_ref.clone(), |s| s.oid.clone());
                    let restore_index = self.stash_restore_index;
                    let short: String = target.chars().take(7).collect();
                    let msg = if restore_index {
                        format!("Popped stash {short} (with --index)")
                    } else {
                        format!("Popped stash {short}")
                    };
                    self.spawn_repo_write(
                        format!("Popping stash {short}..."),
                        move || {
                            gitrust_core::pop_stash_with_options(&repo_path, &target, restore_index)
                        },
                        move |ws, res, cx| ws.finish_simple_op(res, &msg, cx),
                        cx,
                    );
                }
            }
            CommandId::DropStashConfirm(stash_ref) => {
                let pinned = self
                    .detailed_stashes
                    .iter()
                    .find(|s| s.reference == stash_ref || s.oid == stash_ref)
                    .map_or_else(|| stash_ref.clone(), |s| s.oid.clone());
                self.overlay = Some(ActiveOverlay::ConfirmDialog(ConfirmDialogSpec {
                    severity: ConfirmSeverity::Danger,
                    title: if locale == Locale::Tr {
                        "Stash Kaydını Sil".to_string()
                    } else {
                        "Drop Stash".to_string()
                    },
                    message: format!("Permanently delete {stash_ref}?"),
                    target_summary: Some(stash_ref),
                    safety_note: None,
                    confirm_label: if locale == Locale::Tr {
                        "Sil (Drop)".to_string()
                    } else {
                        "Drop Stash".to_string()
                    },
                    on_confirm: CommandId::ExecuteDropStash(pinned),
                }));
            }
            CommandId::ExecuteDropStash(stash_ref) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    let msg = format!("Dropped {stash_ref}");
                    self.spawn_repo_write(
                        format!("Dropping {stash_ref}..."),
                        move || drop_stash(&repo_path, &stash_ref),
                        move |ws, res, cx| {
                            if res.is_ok() {
                                ws.selected_stash_preview = None;
                                ws.active_stash_diff = None;
                            }
                            ws.finish_simple_op(res, &msg, cx);
                        },
                        cx,
                    );
                }
            }
            CommandId::OpenStashBranchDialog(stash_ref) => {
                let branch_input =
                    Self::new_modal_input("New branch name (e.g. recover/wip)...", "", false, cx);
                branch_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                self.overlay = Some(ActiveOverlay::StashBranchDialog {
                    stash_ref,
                    branch_input,
                });
            }
            CommandId::OpenShelveFilesDialog => {
                let name_input = Self::new_modal_input(
                    "Shelf bundle title (e.g. WIP experiment)...",
                    "",
                    false,
                    cx,
                );
                name_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                self.overlay = Some(ActiveOverlay::ShelveFilesDialog {
                    revert_working_tree: true,
                    name_input,
                });
            }
            CommandId::SelectShelfId(shelf_id) => {
                self.select_shelf_for_preview(&shelf_id, cx);
            }
            CommandId::RestoreShelf { shelf_id, keep } => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    self.spawn_repo_write(
                        "Restoring shelf...",
                        move || restore_shelf(&repo_path, &shelf_id, keep),
                        move |ws, res, cx| {
                            if res.is_ok() && !keep {
                                ws.selected_shelf_id = None;
                                ws.selected_shelf_files.clear();
                                ws.active_stash_diff = None;
                            }
                            ws.finish_simple_op(
                                res,
                                if keep {
                                    "Shelf restored (kept in shelf)"
                                } else {
                                    "Shelf restored and removed"
                                },
                                cx,
                            );
                        },
                        cx,
                    );
                }
            }
            CommandId::RestoreSelectedShelfFiles {
                shelf_id,
                paths,
                keep,
            } => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    self.run_repo_mutation(
                        "Unshelving selected files",
                        move || {
                            let n = gitrust_core::restore_shelf_files(
                                &repo_path, &shelf_id, &paths, keep,
                            )?;
                            Ok(format!("Unshelved {n} selected file(s) (shelf kept)"))
                        },
                        cx,
                    );
                }
            }
            CommandId::DeleteShelfConfirm(shelf_id) => {
                self.overlay = Some(ActiveOverlay::ConfirmDialog(ConfirmDialogSpec {
                    severity: ConfirmSeverity::Danger,
                    title: if locale == Locale::Tr {
                        "Shelf Paketini Sil".to_string()
                    } else {
                        "Delete Patch Shelf".to_string()
                    },
                    message: format!("Permanently delete shelf '{shelf_id}'?"),
                    target_summary: Some(shelf_id.clone()),
                    safety_note: None,
                    confirm_label: if locale == Locale::Tr {
                        "Sil".to_string()
                    } else {
                        "Delete".to_string()
                    },
                    on_confirm: CommandId::ExecuteDeleteShelf(shelf_id),
                }));
            }
            CommandId::ExecuteDeleteShelf(shelf_id) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    self.spawn_repo_write(
                        "Deleting Patch Shelf...",
                        move || delete_shelf(&repo_path, &shelf_id),
                        |ws, res, cx| {
                            if res.is_ok() {
                                ws.selected_shelf_id = None;
                                ws.active_stash_diff = None;
                            }
                            ws.finish_simple_op(res, "Patch Shelf deleted", cx);
                        },
                        cx,
                    );
                }
            }

            // ---------------- File History, Blame, Compare & Multi-Commit ----------------
            CommandId::ViewFileBlame(path) => {
                self.open_file_history_or_blame(&path, true, cx);
            }
            CommandId::OpenCompareTab { left, right } => {
                self.rail_tab = ActivityRailTab::Git;
                self.center_tab = CenterTab::Compare;
                self.compare_left_input
                    .update(cx, |f, cx| f.set_text(left.clone(), cx));
                self.compare_right_input
                    .update(cx, |f, cx| f.set_text(right.clone(), cx));
                self.run_revision_compare(cx);
            }
            CommandId::SelectAllCommits => {
                self.history.selected_commit_indices.clear();
                for i in 0..self.history.commits.len().min(60) {
                    self.history.selected_commit_indices.insert(i);
                }
                self.refresh_multi_commit_summary(cx);
            }

            // ---------------- Surgical File-Level Commit Operations (P1.6) ----------------
            CommandId::OpenExtractCommitFileDialog { commit_sha, path } => {
                let default_msg = format!("extract({path}): split changes");
                let message_input = Self::new_modal_input(
                    "New commit message for extracted changes...",
                    default_msg,
                    false,
                    cx,
                );
                message_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                self.overlay = Some(ActiveOverlay::ExtractCommitFileDialog {
                    commit_sha,
                    path,
                    message_input,
                });
                cx.notify();
            }
            CommandId::DropCommitFile { commit_sha, path } => {
                let is_tr = active_locale() == Locale::Tr;
                let short: String = commit_sha.chars().take(7).collect();
                self.overlay = Some(ActiveOverlay::ConfirmDialog(ConfirmDialogSpec {
                    severity: ConfirmSeverity::Danger,
                    title: if is_tr {
                        "Commit'ten Dosya Değişikliğini Düşür".to_string()
                    } else {
                        "Drop File Changes from Commit".to_string()
                    },
                    message: if is_tr {
                        format!(
                            "`{path}` dosyasındaki değişiklikler `{short}` commit'inden çıkarılacak ve sonraki commit'ler rebase ile yeniden yazılacaktır."
                        )
                    } else {
                        format!(
                            "Changes to `{path}` will be removed from commit `{short}` and descendant commits will be rewritten via rebase."
                        )
                    },
                    target_summary: Some(format!("{short} · {path}")),
                    safety_note: Some(if is_tr {
                        "Uyarı: Bu işlem Git geçmişini yeniden yazar. Paylaşılan dallarda dikkatli kullanın."
                            .to_string()
                    } else {
                        "Warning: This rewrites Git history. Avoid rewriting commits already pushed to shared branches."
                            .to_string()
                    }),
                    confirm_label: if is_tr {
                        "Değişikliği Düşür".to_string()
                    } else {
                        "Drop Changes".to_string()
                    },
                    on_confirm: CommandId::ExecuteDropCommitFile { commit_sha, path },
                }));
                cx.notify();
            }
            CommandId::ExecuteDropCommitFile { commit_sha, path } => {
                if let Some(repo) = self.active_real_repo_path() {
                    let path_label = path.clone();
                    self.spawn_repo_write(
                        "Dropping commit file changes...",
                        move || {
                            gitrust_core::drop_commit_files_from_commit(
                                &repo,
                                &commit_sha,
                                std::slice::from_ref(&path),
                            )
                        },
                        move |ws, res, cx| match res {
                            Ok(gitrust_core::DropCommitFilesOutcome::Dropped { new_head_oid }) => {
                                let short: String = new_head_oid.chars().take(7).collect();
                                ws.push_ok_notice(
                                    format!("Dropped `{path_label}` (HEAD -> {short})"),
                                    cx,
                                );
                                ws.refresh_active_repo(cx);
                            }
                            Ok(gitrust_core::DropCommitFilesOutcome::RebaseConflict {
                                details,
                            }) => {
                                ws.finish_conflict_warning(
                                    format!(
                                        "Rebase paused with conflicts while dropping `{path_label}`: {details}"
                                    ),
                                    cx,
                                );
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            CommandId::CherryPickCommitFile {
                commit_sha,
                path,
                parent_sha,
            } => {
                if let Some(repo) = self.active_real_repo_path() {
                    self.spawn_repo_write(
                        "Cherry-picking commit file...",
                        move || {
                            gitrust_core::apply_commit_file_changes(
                                &repo,
                                &commit_sha,
                                &[path],
                                false,
                                parent_sha.as_deref(),
                            )
                        },
                        |ws, res, cx| match res {
                            Ok(outcome) if outcome.had_conflicts => {
                                ws.finish_conflict_warning(outcome.summary, cx);
                            }
                            Ok(outcome) => {
                                ws.push_ok_notice(outcome.summary, cx);
                                ws.refresh_active_repo(cx);
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            CommandId::RevertCommitFile {
                commit_sha,
                path,
                parent_sha,
            } => {
                if let Some(repo) = self.active_real_repo_path() {
                    self.spawn_repo_write(
                        "Reverting commit file...",
                        move || {
                            gitrust_core::apply_commit_file_changes(
                                &repo,
                                &commit_sha,
                                &[path],
                                true,
                                parent_sha.as_deref(),
                            )
                        },
                        |ws, res, cx| match res {
                            Ok(outcome) if outcome.had_conflicts => {
                                ws.finish_conflict_warning(outcome.summary, cx);
                            }
                            Ok(outcome) => {
                                ws.push_ok_notice(outcome.summary, cx);
                                ws.refresh_active_repo(cx);
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            CommandId::GetFileFromRevision { commit_sha, path } => {
                let is_tr = active_locale() == Locale::Tr;
                let short: String = commit_sha.chars().take(7).collect();
                let is_dirty = self.changes.status_entries.iter().any(|e| e.path == path);
                self.overlay = Some(ActiveOverlay::ConfirmDialog(ConfirmDialogSpec {
                    severity: ConfirmSeverity::Danger,
                    title: if is_tr {
                        "Revizyondaki Dosyayı Çalışma Ağacına Yaz".to_string()
                    } else {
                        "Overwrite File from Revision".to_string()
                    },
                    message: if is_tr {
                        if is_dirty {
                            format!(
                                "`{path}` dosyasında kaydedilmemiş yerel değişiklikler var! `{short}` revizyonundaki sürümle değiştirilecek (veya o revizyonda yoksa silinecek) ve yerel düzenlemeleriniz kalıcı olarak kaybolacaktır."
                            )
                        } else {
                            format!(
                                "Çalışma ağacındaki `{path}` dosyası `{short}` revizyonundaki sürümle değiştirilecektir (dosya o revizyonda yoksa çalışma ağacından silinir)."
                            )
                        }
                    } else if is_dirty {
                        format!(
                            "`{path}` currently has uncommitted local edits! Replacing it from revision `{short}` (or removing it if absent in that revision) will permanently overwrite your local changes."
                        )
                    } else {
                        format!(
                            "The working-tree copy of `{path}` will be overwritten with its contents at revision `{short}` (or removed if it did not exist in that revision)."
                        )
                    },
                    target_summary: Some(format!("{short} → {path}")),
                    safety_note: Some(if is_tr {
                        "İpucu: Yerel değişiklikleri kaybetmemek için öncesinde Stash alabilirsiniz."
                            .to_string()
                    } else {
                        "Tip: Create a Stash first if you may need the current working-tree version."
                            .to_string()
                    }),
                    confirm_label: if is_tr {
                        "Üzerine Yaz".to_string()
                    } else {
                        "Overwrite File".to_string()
                    },
                    on_confirm: CommandId::ExecuteGetFileFromRevision { commit_sha, path },
                }));
                cx.notify();
            }
            CommandId::ExecuteGetFileFromRevision { commit_sha, path } => {
                if let Some(repo) = self.active_real_repo_path() {
                    self.run_repo_mutation(
                        "Get file from revision",
                        move || {
                            gitrust_core::checkout_file_from_revision(&repo, &commit_sha, &path)
                        },
                        cx,
                    );
                }
            }
            CommandId::CompareRevisionFileWithLocal {
                commit_sha,
                path,
                before_commit,
            } => {
                if let Some(repo) = self.active_real_repo_path() {
                    let opts = self.diff_options;
                    let dark_mode = crate::theme::active_palette().resolved.is_dark();
                    self.diff_load_seq = self.diff_load_seq.wrapping_add(1);
                    let load_seq = self.diff_load_seq;
                    let repo_for_check = repo.clone();
                    cx.spawn(async move |this, cx| {
                        let res = cx
                            .background_executor()
                            .spawn(async move {
                                let diff = gitrust_core::compare_revision_file_with_local(
                                    &repo,
                                    &commit_sha,
                                    &path,
                                    before_commit,
                                    opts,
                                )?;
                                let hl = (!diff.is_binary).then(|| {
                                    gitrust_core::highlight_computed_diff(
                                        &diff,
                                        dark_mode,
                                        gitrust_core::SyntaxHighlightConfig::default(),
                                    )
                                });
                                Ok::<_, gitrust_core::CoreError>((diff, hl))
                            })
                            .await;
                        let _ = this.update(cx, |ws, cx| {
                            if ws.diff_load_seq != load_seq
                                || ws.active_real_repo_path().as_deref()
                                    != Some(repo_for_check.as_path())
                            {
                                return;
                            }
                            match res {
                                Ok((diff, hl)) => {
                                    ws.center_tab = CenterTab::CommitDiff;
                                    ws.active_commit_diff = Some(diff);
                                    ws.active_diff_highlight = hl;
                                    ws.diff_list_state.selected_index = Some(0);
                                    ws.diff_scroll_x = 0.0;
                                    cx.notify();
                                }
                                Err(err) => {
                                    ws.active_commit_diff = None;
                                    ws.active_diff_highlight = None;
                                    ws.report_core_error(&err, cx);
                                }
                            }
                        });
                    })
                    .detach();
                }
            }
            CommandId::CopyPatchFromCommitFile {
                commit_sha,
                path,
                parent_sha,
            } => {
                if let Some(repo) = self.active_real_repo_path() {
                    cx.spawn(async move |this, cx| {
                        let res = cx
                            .background_executor()
                            .spawn(async move {
                                gitrust_core::create_patch_from_commit_files(
                                    &repo,
                                    &commit_sha,
                                    &[path],
                                    parent_sha.as_deref(),
                                )
                            })
                            .await;
                        let _ = this.update(cx, |ws, cx| match res {
                            Ok(patch) => {
                                let bytes = patch.len();
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(patch));
                                ws.status_bar.update(cx, |bar, cx| {
                                    bar.push_notice(
                                        NoticeLevel::Success,
                                        format!("Copied patch ({bytes} bytes) to clipboard"),
                                        cx,
                                    );
                                });
                            }
                            Err(err) => {
                                ws.report_core_error(&err, cx);
                            }
                        });
                    })
                    .detach();
                }
            }
            CommandId::OpenRepositoryFileVersion { commit_sha, path } => {
                if !self.guard_unsaved_editor(
                    PendingDirtyAction::OpenRevision {
                        commit_sha: commit_sha.clone(),
                        path: path.clone(),
                    },
                    cx,
                ) {
                    self.open_editor_revision(commit_sha, path, cx);
                }
            }
            other => return Err(other),
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn handle_repo_mgmt_command(
        &mut self,
        cmd: CommandId,
        locale: Locale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match cmd {
            // ---------------- Remotes, LFS & Submodules ----------------
            CommandId::OpenRepoManageTab => {
                self.rail_tab = ActivityRailTab::Git;
                self.center_tab = CenterTab::RepoManage;
                self.refresh_active_repo(cx);
            }
            CommandId::OpenAddRemoteDialog => {
                let name_input =
                    Self::new_modal_input("Remote name (e.g. upstream)...", "", false, cx);
                name_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                let fetch_url_input =
                    Self::new_modal_input("Fetch URL (https:// or git@...)...", "", false, cx);
                let push_url_input = Self::new_modal_input(
                    "Push URL (optional, defaults to fetch URL)...",
                    "",
                    false,
                    cx,
                );
                self.overlay = Some(ActiveOverlay::RemoteDialog {
                    editing_name: None,
                    name_input,
                    fetch_url_input,
                    push_url_input,
                });
            }
            CommandId::OpenEditRemoteDialog {
                name,
                fetch_url,
                push_url,
            } => {
                let name_input = Self::new_modal_input("Remote name...", name.clone(), false, cx);
                name_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                let fetch_url_input = Self::new_modal_input("Fetch URL...", fetch_url, false, cx);
                let push_url_input = Self::new_modal_input("Push URL...", push_url, false, cx);
                self.overlay = Some(ActiveOverlay::RemoteDialog {
                    editing_name: Some(name),
                    name_input,
                    fetch_url_input,
                    push_url_input,
                });
            }
            CommandId::RemoveRemoteConfirm(name) => {
                self.overlay = Some(ActiveOverlay::ConfirmDialog(ConfirmDialogSpec {
                    severity: ConfirmSeverity::Danger,
                    title: if locale == Locale::Tr {
                        "Remote Sil".to_string()
                    } else {
                        "Remove Remote".to_string()
                    },
                    message: format!("Remove remote '{name}' from this repository?"),
                    target_summary: Some(format!("git remote remove {name}")),
                    safety_note: None,
                    confirm_label: if locale == Locale::Tr {
                        "Sil".to_string()
                    } else {
                        "Remove".to_string()
                    },
                    on_confirm: CommandId::ExecuteRemoveRemote(name),
                }));
            }
            CommandId::ExecuteRemoveRemote(name) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    let repo_for_check = repo_path.clone();
                    let ok_msg = format!("Removed remote '{name}'");
                    self.spawn_repo_write(
                        format!("Removing remote '{name}'..."),
                        move || remove_remote(&repo_path, &name),
                        move |ws, res, cx| match res {
                            Ok(()) => {
                                ws.push_ok_notice(ok_msg, cx);
                                if ws.active_real_repo_path().as_deref()
                                    == Some(repo_for_check.as_path())
                                {
                                    ws.refresh_active_repo(cx);
                                }
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            CommandId::RunLfsPull => self.run_repo_mgmt_async("git lfs pull", lfs_pull, cx),
            CommandId::RunLfsFetch => self.run_repo_mgmt_async("git lfs fetch", lfs_fetch, cx),
            CommandId::RunLfsPrune => self.run_repo_mgmt_async("git lfs prune", lfs_prune, cx),
            CommandId::RunSubmoduleInit => {
                self.run_repo_mgmt_async("git submodule init", submodule_init, cx);
            }
            CommandId::RunSubmoduleUpdate => {
                self.run_repo_mgmt_async(
                    "git submodule update --init --recursive",
                    submodule_update_recursive,
                    cx,
                );
            }
            CommandId::RunSubmoduleSync => {
                self.run_repo_mgmt_async("git submodule sync", submodule_sync, cx);
            }
            _ => return false,
        }
        true
    }
}
