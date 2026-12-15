//! Advanced Git command handlers, async workers, and compact modal dialogs for:
//! - Multi-repo groups, nested repo discovery confirmation, error-isolated batch fetch
//! - Worktree create, lock/unlock, prune, remove, context switch, Sync with Main Worktree
//! - In-progress operation recovery (`Continue` / `Skip` / `Abort`) & 3-way conflict handoff
//! - Merge dialog, Visual Interactive Rebase modal, Cherry-Pick/Revert, Reset with preview
//! - Stash save/branch/apply/pop/drop & Independent Patch Shelf
//! - Multi-commit selection, File History, Blame, Revision Compare
//! - Remotes (separate fetch/push URLs), Git LFS, and Git Submodules

#[cfg(feature = "gui")]
use std::path::{Path, PathBuf};
#[cfg(feature = "gui")]
use std::sync::Arc;

#[cfg(feature = "gui")]
use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    AdvancedOpOutcome, BatchFetchTarget, CherryPickOptions, CompareTarget, DetailedStashEntry,
    DetailedWorktreeInfo, DiscoveredRepo, InProgressOpState, LfsStatus, Locale, MergeMode,
    NestedScanLimits, OpRecoveryOutcome, RebaseAction, RemoteInfo, ResetMode, ShelfEntry,
    StashLayerKind, SubmoduleInfo, WorktreeSyncOutcome, WorktreeSyncStrategy, abort_in_progress_op,
    active_locale, add_remote, batch_fetch_repos, branch_from_stash, compare_revisions,
    continue_in_progress_op, create_worktree, delete_shelf, detect_in_progress_op,
    discover_nested_repos_pruned, drop_stash, execute_cherry_pick, execute_interactive_rebase,
    execute_merge, execute_reset, execute_revert, execute_sync_with_main_worktree,
    inspect_lfs_status, inspect_stash_layers, lfs_fetch, lfs_prune, lfs_pull, list_remotes,
    list_shelves, list_stashes_detailed, list_submodules, load_compare_file_diff, load_file_blame,
    load_file_gutter_diff, load_file_history, load_multi_commit_file_diff,
    load_multi_commit_summary, load_shelf_file_diff, load_stash_layer_file_diff,
    load_three_way_conflict, lock_worktree, plan_sync_with_main_worktree, preview_merge,
    preview_reset, prune_worktrees, read_project_file, remove_remote, remove_worktree,
    rename_remote, restore_shelf, save_stash, set_remote_urls, shelve_selected_files,
    skip_in_progress_op, submodule_init, submodule_sync, submodule_update_recursive,
    unlock_worktree, write_project_file,
};

#[cfg(feature = "gui")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarkdownMode {
    Source,
    Split,
    Preview,
}

#[cfg(feature = "gui")]
use crate::components::overlays::{
    ActiveOverlay, CommandId, ConfirmDialogSpec, ConfirmSeverity, PendingDirtyAction,
};
#[cfg(feature = "gui")]
use crate::components::status_bar::NoticeLevel;
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::{ActivityRailTab, CenterTab};
#[cfg(feature = "gui")]
use crate::workspace::state::AsyncRequestSeqs;

/// Background extended repository snapshot loaded asynchronously alongside `refresh_active_repo`.
#[cfg(feature = "gui")]
#[derive(Debug, Default)]
pub(crate) struct RepoExtraSnapshot {
    pub in_progress_op: Option<InProgressOpState>,
    pub detailed_worktrees: Vec<DetailedWorktreeInfo>,
    pub detailed_stashes: Vec<DetailedStashEntry>,
    pub shelves: Vec<ShelfEntry>,
    pub remotes: Vec<RemoteInfo>,
    pub lfs_status: LfsStatus,
    pub submodules: Vec<SubmoduleInfo>,
}

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    /// Reloads SQLite repo groups, memberships, and nested repo edges into workspace state.
    pub(crate) fn reload_repo_groups(&mut self, cx: &mut Context<Self>) {
        let Ok(board) = self.registry.board() else {
            return;
        };
        self.repo_groups = board.groups;
        self.sidebar.repo_board.collapsed = board.collapsed_nested.into_iter().collect();
        self.sidebar.repo_board.ungrouped_order = board.ungrouped_order;
        self.group_memberships.clear();
        for (gid, wt_id) in board.memberships {
            self.group_memberships.entry(gid).or_default().push(wt_id);
        }
        self.nested_repos.clear();
        for rec in board.nested {
            self.nested_repos
                .entry(rec.parent_worktree_id)
                .or_default()
                .push(rec);
        }
        self.invalidate_repository_board();
        cx.notify();
    }

    /// Collects extended repository state (in-progress op, detailed worktrees, detailed stashes,
    /// shelves, remotes, LFS, submodules) on a background worker thread.
    pub(crate) fn collect_repo_snapshot(
        repo_path: &Path,
        cancel: &gitrust_core::CancellationToken,
    ) -> RepoExtraSnapshot {
        if cancel.is_cancelled() {
            return RepoExtraSnapshot::default();
        }
        let mut detailed_worktrees =
            gitrust_core::worktree_ops::list_worktrees_porcelain_z(repo_path).unwrap_or_default();
        gitrust_core::worktree_ops::read_worktree_metrics(&mut detailed_worktrees, Some(cancel));
        if cancel.is_cancelled() {
            return RepoExtraSnapshot::default();
        }
        RepoExtraSnapshot {
            in_progress_op: detect_in_progress_op(repo_path).ok().flatten(),
            detailed_worktrees,
            detailed_stashes: list_stashes_detailed(repo_path).unwrap_or_default(),
            shelves: list_shelves(repo_path).unwrap_or_default(),
            remotes: list_remotes(repo_path).unwrap_or_default(),
            lfs_status: inspect_lfs_status(repo_path),
            submodules: list_submodules(repo_path).unwrap_or_default(),
        }
    }

    /// Applies an asynchronously collected [`RepoExtraSnapshot`] onto workspace state.
    pub(crate) fn apply_repo_snapshot(&mut self, snap: RepoExtraSnapshot, cx: &mut Context<Self>) {
        self.in_progress_op = snap.in_progress_op;
        self.worktrees.detailed = snap.detailed_worktrees;
        self.detailed_stashes = snap.detailed_stashes;
        self.shelves = snap.shelves;
        self.remotes = snap.remotes;
        self.lfs_status = snap.lfs_status;
        self.submodules = snap.submodules;

        if let Some(ref op) = self.in_progress_op
            && self.active_conflict_path.is_none()
            && let Some(first) = op.conflicted_files.first().cloned()
        {
            self.load_conflict_file(&first, cx);
        } else if self.in_progress_op.is_none() {
            self.active_conflict_path = None;
            self.active_conflict = None;
        }
    }

    /// Dispatches advanced Git operation commands. Returns `true` when handled.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn handle_advanced_command(
        &mut self,
        cmd: CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let locale = active_locale();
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
                    Err(err) => self.push_error_notice(err.to_string(), cx),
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
                                self.worktrees.active_override = None;
                                self.reload_project_files(cx);
                            }
                            self.reload_registered_repos(None, cx);
                            self.reload_repo_groups(cx);
                        }
                        Err(err) => self.push_error_notice(err.to_string(), cx),
                    }
                }
            }
            CommandId::DetachNestedRepo { parent, child } => {
                match self.registry.detach_nested_repo(parent, child) {
                    Ok(()) => self.reload_repo_groups(cx),
                    Err(err) => self.push_error_notice(err.to_string(), cx),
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
                    self.push_error_notice(err.to_string(), cx);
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
                        self.push_error_notice(err.to_string(), cx);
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
                    return true;
                };
                let name = name_input.read(cx).text().trim().to_owned();
                if name.is_empty()
                    || name.contains(['/', '\\'])
                    || matches!(name.as_str(), "." | "..")
                {
                    self.push_warn_notice("Enter a single file or folder name", cx);
                    return true;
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
                self.overlay = None;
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
                let _ = self.registry.delete_group(group_id);
                self.reload_repo_groups(cx);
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
                    return true;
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
                            Err(err) => ws.push_error_notice(err.to_string(), cx),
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
                            Err(err) => ws.push_error_notice(err.to_string(), cx),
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
                        return true;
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
                                Err(err) => ws.push_error_notice(err.to_string(), cx),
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
                            Err(err) => ws.push_error_notice(err.to_string(), cx),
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
                            Err(err) => ws.push_error_notice(err.to_string(), cx),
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
                                Err(err) => ws.push_error_notice(err.to_string(), cx),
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
                                Err(err) => ws.push_error_notice(err.to_string(), cx),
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
                    self.run_repo_mutation(
                        "Checkout & rebase",
                        move || match gitrust_core::checkout_and_rebase(
                            &repo_path, &branch, &onto, autostash,
                        )? {
                            AdvancedOpOutcome::Completed { summary } => Ok(summary),
                            AdvancedOpOutcome::UpToDate => {
                                Ok(format!("`{branch}` is already up to date with `{onto}`"))
                            }
                            AdvancedOpOutcome::Conflicts { conflicted_files } => Ok(format!(
                                "Rebase paused with {} conflict(s) — open Conflict Resolver",
                                conflicted_files.len()
                            )),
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
                                Err(err) => ws.push_error_notice(err.to_string(), cx),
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
                                Err(err) => ws.push_error_notice(err.to_string(), cx),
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
                    self.run_repo_mutation(
                        "Drop commit file changes",
                        move || match gitrust_core::drop_commit_files_from_commit(
                            &repo,
                            &commit_sha,
                            std::slice::from_ref(&path),
                        )? {
                            gitrust_core::DropCommitFilesOutcome::Dropped { new_head_oid } => {
                                let short: String = new_head_oid.chars().take(7).collect();
                                Ok(format!("Dropped `{path}` (HEAD -> {short})"))
                            }
                            gitrust_core::DropCommitFilesOutcome::RebaseConflict { details } => {
                                Ok(format!(
                                    "Rebase paused with conflicts while dropping `{path}`: {details}"
                                ))
                            }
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
                    self.run_repo_mutation(
                        "Cherry-pick commit file",
                        move || {
                            let res = gitrust_core::apply_commit_file_changes(
                                &repo,
                                &commit_sha,
                                &[path],
                                false,
                                parent_sha.as_deref(),
                            )?;
                            Ok(res.summary)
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
                    self.run_repo_mutation(
                        "Revert commit file",
                        move || {
                            let res = gitrust_core::apply_commit_file_changes(
                                &repo,
                                &commit_sha,
                                &[path],
                                true,
                                parent_sha.as_deref(),
                            )?;
                            Ok(res.summary)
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
                                    ws.push_error_notice(err.to_string(), cx);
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
                                ws.push_error_notice(err.to_string(), cx);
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
                            Err(err) => ws.push_error_notice(err.to_string(), cx),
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

    // -----------------------------------------------------------------------
    // Async Helpers & State Loaders
    // -----------------------------------------------------------------------

    pub(crate) fn active_main_repo_path(&self) -> Option<PathBuf> {
        let repo = self.active_repo()?;
        if !repo.is_real_repo || repo.is_missing {
            return None;
        }
        let p = PathBuf::from(&repo.path);
        (gitrust_core::wsl::is_wsl_repository_path(&p) || p.exists()).then_some(p)
    }

    pub(crate) fn push_ok_notice(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let text = msg.into();
        self.status_bar.update(cx, |bar, cx| {
            bar.push_notice(NoticeLevel::Success, text, cx);
        });
        cx.notify();
    }

    pub(crate) fn push_warn_notice(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let text = msg.into();
        self.status_bar.update(cx, |bar, cx| {
            bar.push_notice(NoticeLevel::Warning, text, cx);
        });
        cx.notify();
    }

    pub(crate) fn push_error_notice(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let text = msg.into();
        self.status_bar
            .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Error, text, cx));
        cx.notify();
    }

    fn finish_simple_op(
        &mut self,
        res: gitrust_core::CoreResult<()>,
        ok_msg: &str,
        cx: &mut Context<Self>,
    ) {
        match res {
            Ok(()) => {
                self.push_ok_notice(ok_msg, cx);
                self.refresh_active_repo(cx);
            }
            Err(err) => self.push_error_notice(err.to_string(), cx),
        }
    }

    pub(crate) fn run_repo_mutation<F>(
        &mut self,
        label: &'static str,
        op: F,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce() -> gitrust_core::CoreResult<String> + Send + 'static,
    {
        let expected_repo = self.active_real_repo_path();
        self.spawn_repo_write(
            format!("Running {label}..."),
            op,
            move |ws, res, cx| match res {
                Ok(msg) => {
                    ws.push_ok_notice(msg, cx);
                    if ws.active_real_repo_path() == expected_repo {
                        ws.refresh_active_repo(cx);
                    }
                }
                Err(err) => ws.push_error_notice(err.to_string(), cx),
            },
            cx,
        );
    }

    fn run_repo_mgmt_async(
        &mut self,
        label: &'static str,
        op: fn(&Path) -> gitrust_core::CoreResult<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let repo_for_check = repo_path.clone();
        self.spawn_repo_write(
            format!("Running {label}..."),
            move || op(&repo_path),
            move |ws, res, cx| match res {
                Ok(_) => {
                    ws.push_ok_notice(format!("Completed: {label}"), cx);
                    if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                        ws.refresh_active_repo(cx);
                    }
                }
                Err(err) => ws.push_error_notice(err.to_string(), cx),
            },
            cx,
        );
    }

    /// Asynchronously scans the active repository for nested sub-repositories with pruning.
    pub(crate) fn start_async_nested_scan(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.active_repo().cloned() else {
            return;
        };
        let Some(parent_id) = repo.worktree_id else {
            return;
        };
        let parent_name = repo.name.clone();
        let root = PathBuf::from(&repo.path);
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.nested_scan);
        let root_for_check = root.clone();
        self.status_bar.update(cx, |bar, cx| {
            bar.push_notice(
                NoticeLevel::Info,
                format!("Scanning nested repos inside {parent_name}..."),
                cx,
            );
        });
        cx.spawn(async move |this, cx| {
            let scan = cx
                .background_executor()
                .spawn(
                    async move { discover_nested_repos_pruned(&root, NestedScanLimits::default()) },
                )
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.nested_scan != seq
                    || ws.active_main_repo_path().as_deref() != Some(root_for_check.as_path())
                {
                    return;
                }
                match scan {
                    Ok(report) if report.discovered.is_empty() => {
                        ws.push_ok_notice(
                            format!(
                                "No nested repositories found ({} dirs scanned)",
                                report.dirs_visited
                            ),
                            cx,
                        );
                    }
                    Ok(report) => {
                        let count = report.discovered.len();
                        ws.overlay = Some(ActiveOverlay::NestedReposConfirmDialog {
                            parent_worktree_id: parent_id,
                            parent_name,
                            discovered: report.discovered,
                            selected: vec![true; count],
                            truncated: report.truncated,
                        });
                        cx.notify();
                    }
                    Err(err) => ws.push_error_notice(err.to_string(), cx),
                }
            });
        })
        .detach();
    }

    fn start_batch_fetch(
        &mut self,
        title: String,
        targets: Vec<BatchFetchTarget>,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            self.push_warn_notice("No repositories in target set", cx);
            return;
        }
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.batch_fetch);
        self.overlay = Some(ActiveOverlay::BatchFetchDialog {
            title: title.clone(),
            running: true,
            results: Vec::new(),
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (sender, receiver) = std::sync::mpsc::channel();
            let task = cx.background_executor().spawn(async move {
                gitrust_core::repo_ops::batch_fetch_repos_with_progress(
                    &targets,
                    4,
                    None,
                    |_, item| {
                        let _ = sender.send(item.clone());
                    },
                )
            });
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(75))
                    .await;
                let mut additions = Vec::new();
                let done = loop {
                    match receiver.try_recv() {
                        Ok(item) => additions.push(item),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break false,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => break true,
                    }
                };
                if !additions.is_empty() {
                    let _ = this.update(cx, |ws, cx| {
                        if ws.async_seqs.batch_fetch != seq {
                            return;
                        }
                        if let Some(ActiveOverlay::BatchFetchDialog {
                            running: true,
                            results,
                            ..
                        }) = &mut ws.overlay
                        {
                            results.extend(additions);
                            cx.notify();
                        }
                    });
                }
                if done {
                    break;
                }
            }
            let results = task.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.batch_fetch != seq {
                    return;
                }
                let ok_cnt = results
                    .iter()
                    .filter(|r| {
                        r.outcome
                            .as_ref()
                            .is_ok_and(|summary| summary.warnings.is_empty())
                    })
                    .count();
                let err_cnt = results.len().saturating_sub(ok_cnt);
                if matches!(
                    ws.overlay,
                    Some(ActiveOverlay::BatchFetchDialog { running: true, .. })
                ) {
                    ws.overlay = Some(ActiveOverlay::BatchFetchDialog {
                        title,
                        running: false,
                        results,
                    });
                }
                ws.status_bar.update(cx, |bar, cx| {
                    bar.push_notice(
                        if err_cnt == 0 {
                            NoticeLevel::Success
                        } else {
                            NoticeLevel::Warning
                        },
                        format!("Batch Fetch: {ok_cnt} ok, {err_cnt} failed"),
                        cx,
                    );
                });
                ws.refresh_active_repo(cx);
            });
        })
        .detach();
    }

    pub(crate) fn retry_single_batch_fetch(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(ActiveOverlay::BatchFetchDialog { results, .. }) = self.overlay.clone() else {
            return;
        };
        let Some(item) = results.get(idx).cloned() else {
            return;
        };
        let seq = self.async_seqs.batch_fetch;
        let expected_path = item.path.clone();
        let target = BatchFetchTarget {
            worktree_id: item.worktree_id,
            display_name: item.display_name,
            path: item.path,
        };
        cx.spawn(async move |this, cx| {
            let mut single = cx
                .background_executor()
                .spawn(async move { batch_fetch_repos(&[target], 1, None) })
                .await;
            if let Some(updated) = single.pop() {
                let _ = this.update(cx, |ws, cx| {
                    if ws.async_seqs.batch_fetch != seq {
                        return;
                    }
                    if let Some(ActiveOverlay::BatchFetchDialog { results, .. }) = &mut ws.overlay
                        && let Some(slot) = results.get_mut(idx)
                        && slot.path == expected_path
                    {
                        *slot = updated;
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn load_conflict_file(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let op_kind = self.in_progress_op.as_ref().map(|op| op.kind);
        let rel_owned = rel_path.to_string();
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.conflict_load);
        self.active_conflict_path = Some(rel_owned.clone());
        let repo_for_check = repo_path.clone();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { load_three_way_conflict(&repo_path, &rel_owned, op_kind) })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.conflict_load != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                match res {
                    Ok(conflict) => {
                        let initial_text = conflict
                            .working_content
                            .clone()
                            .or_else(|| conflict.ours_content.clone())
                            .or_else(|| conflict.theirs_content.clone())
                            .unwrap_or_default();
                        ws.conflict_editor_input
                            .update(cx, |f, cx| f.set_text(initial_text, cx));
                        ws.active_conflict = Some(conflict);
                        cx.notify();
                    }
                    Err(err) => {
                        ws.active_conflict = None;
                        ws.push_error_notice(err.to_string(), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn select_stash_for_preview(&mut self, stash_ref: &str, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let stash_ref_owned = stash_ref.to_string();
        let diff_options = self.diff_options;
        let preview_seq = AsyncRequestSeqs::bump(&mut self.async_seqs.stash_preview);
        let diff_seq = AsyncRequestSeqs::bump(&mut self.async_seqs.stash_diff);
        let repo_for_check = repo_path.clone();
        self.selected_shelf_id = None;
        self.center_tab = CenterTab::StashDiff;
        self.rail_tab = ActivityRailTab::Git;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let preview = inspect_stash_layers(&repo_path, &stash_ref_owned)?;
                    let first_layer = if !preview.unstaged_files.is_empty() {
                        StashLayerKind::Unstaged
                    } else if !preview.staged_files.is_empty() {
                        StashLayerKind::Staged
                    } else {
                        StashLayerKind::Untracked
                    };
                    let first_file = match first_layer {
                        StashLayerKind::Staged => {
                            preview.staged_files.first().map(|f| f.path.clone())
                        }
                        StashLayerKind::Unstaged => {
                            preview.unstaged_files.first().map(|f| f.path.clone())
                        }
                        StashLayerKind::Untracked => {
                            preview.untracked_files.first().map(|f| f.path.clone())
                        }
                    };
                    let first_diff = first_file.as_deref().map(|path| {
                        load_stash_layer_file_diff(
                            &repo_path,
                            &stash_ref_owned,
                            first_layer,
                            path,
                            &diff_options,
                        )
                    });
                    Ok::<_, gitrust_core::CoreError>((preview, first_layer, first_file, first_diff))
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.stash_preview != preview_seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                match res {
                    Ok((preview, first_layer, first_file, first_diff)) => {
                        ws.selected_stash_layer = first_layer;
                        ws.selected_stash_preview = Some(preview);
                        if ws.async_seqs.stash_diff == diff_seq {
                            ws.selected_stash_file = first_file;
                            match first_diff {
                                Some(Ok(diff)) => ws.active_stash_diff = Some(Arc::new(diff)),
                                Some(Err(err)) => {
                                    ws.active_stash_diff = None;
                                    ws.push_error_notice(err.to_string(), cx);
                                }
                                None => ws.active_stash_diff = None,
                            }
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        ws.selected_stash_preview = None;
                        ws.selected_stash_file = None;
                        ws.active_stash_diff = None;
                        ws.push_error_notice(err.to_string(), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn load_stash_layer_diff_for_file(
        &mut self,
        stash_ref: &str,
        layer: StashLayerKind,
        file_path: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let stash_ref_owned = stash_ref.to_string();
        let file_owned = file_path.to_string();
        let diff_options = self.diff_options;
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.stash_diff);
        let repo_for_check = repo_path.clone();
        self.selected_stash_layer = layer;
        self.selected_stash_file = Some(file_owned.clone());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    load_stash_layer_file_diff(
                        &repo_path,
                        &stash_ref_owned,
                        layer,
                        &file_owned,
                        &diff_options,
                    )
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.stash_diff != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                match res {
                    Ok(diff) => {
                        ws.active_stash_diff = Some(Arc::new(diff));
                        cx.notify();
                    }
                    Err(err) => {
                        ws.active_stash_diff = None;
                        ws.push_error_notice(err.to_string(), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn select_shelf_for_preview(&mut self, shelf_id: &str, cx: &mut Context<Self>) {
        if self.active_real_repo_path().is_none() {
            return;
        }
        AsyncRequestSeqs::bump(&mut self.async_seqs.stash_preview);
        self.selected_stash_preview = None;
        self.selected_shelf_id = Some(shelf_id.to_string());
        self.selected_shelf_files.clear();
        self.center_tab = CenterTab::StashDiff;
        self.rail_tab = ActivityRailTab::Git;
        let first_file = self
            .shelves
            .iter()
            .find(|s| s.id == shelf_id)
            .and_then(|s| s.files.first())
            .map(|f| f.path.clone());
        if let Some(path) = first_file {
            self.load_shelf_diff_for_file(shelf_id, &path, cx);
        } else {
            AsyncRequestSeqs::bump(&mut self.async_seqs.stash_diff);
            self.active_stash_diff = None;
            cx.notify();
        }
    }

    pub(crate) fn load_shelf_diff_for_file(
        &mut self,
        shelf_id: &str,
        file_path: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let shelf_owned = shelf_id.to_string();
        let file_owned = file_path.to_string();
        let diff_options = self.diff_options;
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.stash_diff);
        let repo_for_check = repo_path.clone();
        self.selected_stash_file = Some(file_owned.clone());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    load_shelf_file_diff(&repo_path, &shelf_owned, &file_owned, &diff_options)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.stash_diff != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                match res {
                    Ok(diff) => {
                        ws.active_stash_diff = Some(Arc::new(diff));
                        cx.notify();
                    }
                    Err(err) => {
                        ws.active_stash_diff = None;
                        ws.push_error_notice(err.to_string(), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn refresh_multi_commit_summary(&mut self, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.multi_commit);
        if self.history.selected_commit_indices.len() < 2 {
            self.history.multi_commit_summary = None;
            cx.notify();
            return;
        }
        let shas: Vec<String> = self
            .history
            .selected_commit_indices
            .iter()
            .filter_map(|&idx| self.history.commits.get(idx).map(|c| c.sha.clone()))
            .collect();
        let repo_for_check = repo_path.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { load_multi_commit_summary(&repo_path, &shas) })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.multi_commit != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                if let Ok(summary) = res {
                    ws.history.multi_commit_summary = Some(summary);
                } else {
                    ws.history.multi_commit_summary = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_multi_commit_file_diff(&mut self, file_path: &str, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let shas: Vec<String> = self
            .history
            .selected_commit_indices
            .iter()
            .filter_map(|&idx| self.history.commits.get(idx).map(|c| c.sha.clone()))
            .collect();
        if shas.is_empty() {
            return;
        }
        let file_owned = file_path.to_string();
        let diff_options = self.diff_options;
        let dark_mode = crate::theme::active_palette().resolved.is_dark();
        self.diff_load_seq = self.diff_load_seq.wrapping_add(1);
        let load_seq = self.diff_load_seq;
        let repo_for_check = repo_path.clone();
        self.center_tab = CenterTab::CommitDiff;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let diff =
                        load_multi_commit_file_diff(&repo_path, &shas, &file_owned, &diff_options)?;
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
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                match res {
                    Ok((diff, hl)) => {
                        ws.active_commit_diff = Some(diff);
                        ws.active_diff_highlight = hl;
                        ws.diff_list_state.selected_index = Some(0);
                        ws.diff_scroll_x = 0.0;
                        ws.center_tab = CenterTab::CommitDiff;
                        cx.notify();
                    }
                    Err(err) => {
                        ws.active_commit_diff = None;
                        ws.active_diff_highlight = None;
                        ws.push_error_notice(err.to_string(), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_file_history_or_blame(
        &mut self,
        file_path: &str,
        show_blame: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.file_history);
        let repo_for_check = repo_path.clone();
        self.rail_tab = ActivityRailTab::Git;
        self.center_tab = CenterTab::FileHistory;
        self.file_history_path = Some(file_path.to_string());
        self.file_history_show_blame = show_blame;
        let path_owned = file_path.to_string();
        cx.spawn(async move |this, cx| {
            let (hist, blame) = cx
                .background_executor()
                .spawn(async move {
                    let hist = load_file_history(&repo_path, &path_owned, 120).unwrap_or_default();
                    let blame = load_file_blame(&repo_path, &path_owned, None).unwrap_or_default();
                    (hist, blame)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.file_history != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                ws.file_history_commits = hist;
                ws.file_blame_lines = blame;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn run_revision_compare(&mut self, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let left_raw = self.compare_left_input.read(cx).text().trim().to_string();
        let right_raw = self.compare_right_input.read(cx).text().trim().to_string();
        let left = if left_raw.eq_ignore_ascii_case("WORKING") || left_raw.is_empty() {
            CompareTarget::Ref("HEAD~1".to_string())
        } else {
            CompareTarget::Ref(left_raw)
        };
        let right = if right_raw.eq_ignore_ascii_case("WORKING")
            || right_raw.eq_ignore_ascii_case("Working Tree")
            || right_raw.is_empty()
        {
            CompareTarget::WorkingTree
        } else {
            CompareTarget::Ref(right_raw)
        };
        let opts = self.diff_options;
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.compare);
        let file_seq = AsyncRequestSeqs::bump(&mut self.async_seqs.compare_file_diff);
        let repo_for_check = repo_path.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let summary = compare_revisions(&repo_path, &left, &right)?;
                    let first_diff = summary.files.first().and_then(|f| {
                        load_compare_file_diff(&repo_path, &left, &right, &f.path, &opts).ok()
                    });
                    Ok::<_, gitrust_core::CoreError>((summary, first_diff))
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.compare != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                match res {
                    Ok((summary, first_diff)) => {
                        ws.compare_selected_file = summary.files.first().map(|f| f.path.clone());
                        ws.compare_summary = Some(summary);
                        if ws.async_seqs.compare_file_diff == file_seq {
                            ws.compare_file_diff = first_diff.map(Arc::new);
                        }
                        cx.notify();
                    }
                    Err(err) => ws.push_error_notice(err.to_string(), cx),
                }
            });
        })
        .detach();
    }

    pub(crate) fn select_compare_file(&mut self, file_path: &str, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let Some(ref summary) = self.compare_summary else {
            return;
        };
        let left = summary.left.clone();
        let right = summary.right.clone();
        let file_owned = file_path.to_string();
        let diff_options = self.diff_options;
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.compare_file_diff);
        let repo_for_check = repo_path.clone();
        self.compare_selected_file = Some(file_owned.clone());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    load_compare_file_diff(&repo_path, &left, &right, &file_owned, &diff_options)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.compare_file_diff != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                match res {
                    Ok(diff) => {
                        ws.compare_file_diff = Some(Arc::new(diff));
                        cx.notify();
                    }
                    Err(err) => {
                        ws.compare_file_diff = None;
                        ws.push_error_notice(err.to_string(), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn reload_project_files(&mut self, cx: &mut Context<Self>) {
        self.project_tree_generation = self.project_tree_generation.wrapping_add(1);
        self.project_dirs.clear();
        self.project_loading.clear();
        self.project_expanded.clear();
        self.load_project_directory(String::new(), cx);
        let query = self.project_search_input.read(cx).text().to_string();
        self.search_project_tree(&query, cx);
    }

    pub(crate) fn toggle_project_directory(&mut self, directory: &str, cx: &mut Context<Self>) {
        if self.project_expanded.remove(directory) {
            self.rebuild_project_tree();
        } else {
            self.project_expanded.insert(directory.to_owned());
            self.load_project_directory(directory.to_owned(), cx);
            self.rebuild_project_tree();
        }
        cx.notify();
    }

    fn rebuild_project_tree(&mut self) {
        let mut pending: Vec<_> = self
            .project_dirs
            .get("")
            .into_iter()
            .flatten()
            .rev()
            .collect();
        let mut entries = Vec::new();
        while let Some(entry) = pending.pop() {
            entries.push(entry.clone());
            if self.project_expanded.contains(&entry.rel_path)
                && let Some(children) = self.project_dirs.get(&entry.rel_path)
            {
                pending.extend(children.iter().rev());
            }
        }
        self.project_files = entries;
    }

    fn load_project_directory(&mut self, directory: String, cx: &mut Context<Self>) {
        if self.project_dirs.contains_key(&directory)
            || !self.project_loading.insert(directory.clone())
        {
            return;
        }
        let Some(repo_path) = self.active_real_repo_path() else {
            self.project_loading.remove(&directory);
            return;
        };
        let generation = self.project_tree_generation;
        cx.spawn(async move |this, cx| {
            let dir = directory.clone();
            let root = repo_path.clone();
            let (entries, status) = cx
                .background_executor()
                .spawn(async move {
                    use gitrust_core::project_files::{
                        list_project_dir_children, load_project_git_status_map,
                    };
                    let entries = list_project_dir_children(&root, &dir);
                    let status = dir
                        .is_empty()
                        .then(|| load_project_git_status_map(&root).unwrap_or_default());
                    (entries, status)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.project_tree_generation != generation
                    || ws.active_real_repo_path().as_ref() != Some(&repo_path)
                {
                    return;
                }
                ws.project_loading.remove(&directory);
                if let Some(status) = status {
                    ws.project_status = status;
                }
                match entries {
                    Ok(entries) => {
                        ws.project_dirs.insert(directory, entries);
                        ws.rebuild_project_tree();
                    }
                    Err(err) => {
                        ws.project_dirs.insert(directory, Vec::new());
                        ws.push_error_notice(err.to_string(), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn search_project_tree(&mut self, query: &str, cx: &mut Context<Self>) {
        self.project_search_task = None;
        self.project_search_results.clear();
        let query = query.trim().to_owned();
        let Some(repo) = self.active_real_repo_path().filter(|_| !query.is_empty()) else {
            cx.notify();
            return;
        };
        self.project_search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            let root = repo.clone();
            let result = cx
                .background_executor()
                .spawn(
                    async move { gitrust_core::project_files::search_project_files(&root, &query) },
                )
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.active_real_repo_path().as_ref() != Some(&repo) {
                    return;
                }
                match result {
                    Ok(results) => ws.project_search_results = results,
                    Err(err) => ws.push_error_notice(err.to_string(), cx),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn switch_to_worktree_context_unchecked(
        &mut self,
        name: &str,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let is_main = self
            .active_repo()
            .is_some_and(|r| r.path.eq_ignore_ascii_case(&path));
        if is_main {
            self.worktrees.active_override = None;
        } else {
            self.worktrees.active_override = Some((name.to_string(), PathBuf::from(&path)));
        }
        self.editor.file_path = None;
        self.editor.dirty = false;
        self.editor.tabs.clear();
        self.editor.tab_buffers.clear();
        self.reload_project_files(cx);
        self.status_bar.update(cx, |bar, cx| {
            bar.set_worktree_path(path, cx);
            bar.push_notice(
                NoticeLevel::Info,
                if is_main {
                    format!("Active context: Main Worktree ({name})")
                } else {
                    format!("Switched to Linked Worktree: {name}")
                },
                cx,
            );
        });
        self.refresh_active_repo(cx);
    }

    pub(crate) fn open_project_file_in_viewer(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        if self.editor.file_path.as_deref() == Some(rel_path) {
            self.center_tab = CenterTab::FileViewer;
            cx.notify();
            return;
        }
        if self.guard_unsaved_editor(PendingDirtyAction::OpenFile(rel_path.to_string()), cx) {
            return;
        }
        self.open_project_file_in_viewer_unchecked(rel_path, cx);
    }

    pub(crate) fn open_editor_revision(
        &mut self,
        sha: String,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.active_real_repo_path() else {
            return;
        };
        self.editor.viewer_seq = self.editor.viewer_seq.wrapping_add(1);
        let seq = self.editor.viewer_seq;
        let label = format!("{}:{path}", sha.chars().take(7).collect::<String>());
        cx.spawn(async move |this, cx| {
            let root = repo.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    gitrust_core::read_file_at_revision(&root, &sha, &path, 2 * 1024 * 1024)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.editor.viewer_seq != seq || ws.active_real_repo_path().as_ref() != Some(&repo)
                {
                    return;
                }
                match result {
                    Ok(content) => {
                        ws.center_tab = CenterTab::FileViewer;
                        ws.editor.file_path = Some(label);
                        ws.editor.crlf = content.contains("\r\n");
                        ws.editor.file_content = content.replace("\r\n", "\n");
                        ws.editor.edit_mode = false;
                        ws.editor.dirty = false;
                        ws.editor.inline_blame = false;
                        ws.editor.markdown_mode = MarkdownMode::Source;
                        ws.editor.gutter_diff = gitrust_core::FileGutterDiff::default();
                        ws.editor.markdown = std::sync::Arc::default();
                        ws.editor.markdown_list.reset(0);
                        ws.editor.markdown_scroll_index = 0;
                        ws.editor.buffer_input.update(cx, |field, cx| {
                            field.load_code_document(ws.editor.file_content.clone(), cx);
                            field.set_code_readonly(true, cx);
                        });
                        cx.notify();
                    }
                    Err(err) => ws.push_error_notice(err.to_string(), cx),
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_project_file_in_viewer_unchecked(
        &mut self,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        self.editor.viewer_seq = self.editor.viewer_seq.wrapping_add(1);
        let seq = self.editor.viewer_seq;
        let rel_owned = rel_path.to_string();
        let repo_for_bg = repo_path.clone();
        let dark = active_palette().resolved.is_dark();

        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let content = read_project_file(&repo_for_bg, &rel_owned, 2 * 1024 * 1024)?;
                    let gutter =
                        load_file_gutter_diff(&repo_for_bg, &rel_owned).unwrap_or_default();
                    let crlf = content
                        .as_bytes()
                        .windows(2)
                        .filter(|pair| *pair == b"\r\n")
                        .count()
                        > content.bytes().filter(|&byte| byte == b'\n').count() / 2;
                    let normalized = content.replace("\r\n", "\n");
                    let highlight = gitrust_core::highlight_document(
                        &rel_owned,
                        &normalized,
                        dark,
                        gitrust_core::SyntaxHighlightConfig::default(),
                    );
                    let markdown_doc =
                        gitrust_core::markdown::is_markdown_path(&rel_owned).then(|| {
                            gitrust_core::markdown::load_document(
                                &repo_for_bg,
                                &rel_owned,
                                &normalized,
                                dark,
                            )
                        });
                    Ok::<_, gitrust_core::CoreError>((
                        rel_owned,
                        crlf,
                        normalized,
                        gutter,
                        highlight.lines,
                        markdown_doc,
                    ))
                })
                .await;

            let _ = this.update(cx, |ws, cx| {
                if ws.editor.viewer_seq != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_path.as_path())
                {
                    return;
                }
                match loaded {
                    Ok((path, crlf, content, gutter, highlight_lines, markdown_doc)) => {
                        let is_md = markdown_doc.is_some();
                        if let Some(old) = ws.editor.file_path.take()
                            && ws.editor.tabs.contains(&old)
                            && ws.editor.buffer_input.read(cx).text() == ws.editor.file_content
                        {
                            ws.editor
                                .tab_buffers
                                .insert(old, ws.editor.buffer_input.read(cx).code_tab_buffer());
                            if ws.editor.tab_buffers.len() > 8
                                && let Some(oldest) = ws
                                    .editor
                                    .tabs
                                    .iter()
                                    .find(|key| ws.editor.tab_buffers.contains_key(key.as_str()))
                                    .cloned()
                            {
                                ws.editor.tab_buffers.remove(&oldest);
                            }
                        }
                        if !ws.editor.tabs.contains(&path) {
                            ws.editor.tabs.push(path.clone());
                        }
                        let tab_buffer = ws.editor.tab_buffers.remove(&path);
                        ws.editor.file_path = Some(path);
                        ws.editor.crlf = crlf;
                        ws.editor.file_content.clone_from(&content);
                        ws.editor.dirty = false;
                        ws.editor.markdown_mode = if is_md {
                            MarkdownMode::Preview
                        } else {
                            MarkdownMode::Source
                        };
                        if let Some(doc) = markdown_doc {
                            let len = doc.blocks.len();
                            ws.editor.markdown = std::sync::Arc::new(doc);
                            ws.editor.markdown_list.reset(len);
                        } else {
                            ws.editor.markdown = std::sync::Arc::default();
                            ws.editor.markdown_list.reset(0);
                        }
                        ws.editor.markdown_scroll_index = 0;
                        ws.editor.edit_mode = true;
                        ws.editor.inline_blame = false;
                        ws.editor.buffer_input.update(cx, |f, cx| {
                            f.load_code_document(content, cx);
                            f.set_code_readonly(false, cx);
                            if let Some(tab) = tab_buffer.filter(|tab| tab.text() == f.text()) {
                                f.restore_code_tab_buffer(tab, cx);
                            }
                            f.set_code_highlight(highlight_lines, cx);
                            f.set_code_markers(&gutter, cx);
                        });
                        ws.editor.gutter_diff = gutter;
                        ws.center_tab = CenterTab::FileViewer;
                        cx.notify();
                    }
                    Err(err) => {
                        if ws
                            .editor
                            .file_path
                            .as_ref()
                            .is_some_and(|p| !ws.editor.tabs.contains(p))
                        {
                            ws.editor.file_path = None;
                            ws.editor.dirty = false;
                        }
                        ws.push_error_notice(err.to_string(), cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn schedule_editor_preview(&mut self, cx: &mut Context<Self>) {
        self.editor.preview_task = None;
        let (Some(root), Some(path)) =
            (self.active_real_repo_path(), self.editor.file_path.clone())
        else {
            return;
        };
        let source = self.editor.buffer_input.read(cx).text().to_owned();
        let seq = self.editor.viewer_seq;
        let dark = active_palette().resolved.is_dark();
        let is_md = gitrust_core::markdown::is_markdown_path(&path);
        self.editor.preview_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(40))
                .await;
            let path_bg = path.clone();
            let source_bg = source.clone();
            let highlight = cx
                .background_executor()
                .spawn(async move {
                    gitrust_core::highlight_document(
                        &path_bg,
                        &source_bg,
                        dark,
                        gitrust_core::SyntaxHighlightConfig::default(),
                    )
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.editor.viewer_seq == seq && ws.editor.buffer_input.read(cx).text() == source {
                    ws.editor.buffer_input.update(cx, |field, cx| {
                        field.set_code_highlight(highlight.lines, cx);
                    });
                }
            });
            if is_md {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(40))
                    .await;
                let document = cx
                    .background_executor()
                    .spawn(async move {
                        gitrust_core::markdown::load_document(&root, &path, &source, dark)
                    })
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.editor.viewer_seq == seq {
                        let old_len = ws.editor.markdown.blocks.len();
                        let len = document.blocks.len();
                        if old_len == 0 {
                            ws.editor.markdown_list.reset(len);
                        } else if len != old_len {
                            let retained = len.min(old_len);
                            ws.editor
                                .markdown_list
                                .splice(retained..old_len, len - retained);
                        }
                        ws.editor.markdown = std::sync::Arc::new(document);
                        cx.notify();
                    }
                });
            }
        }));
    }

    pub(crate) fn save_active_project_file(&mut self, cx: &mut Context<Self>) {
        self.save_active_project_file_then(None, cx);
    }

    pub(crate) fn save_active_project_file_then(
        &mut self,
        pending_after: Option<PendingDirtyAction>,
        cx: &mut Context<Self>,
    ) {
        if !self.editor.edit_mode {
            return;
        }
        let (Some(repo_path), Some(rel_path)) =
            (self.active_real_repo_path(), self.editor.file_path.clone())
        else {
            return;
        };
        let text = self.editor.buffer_input.read(cx).text().to_string();
        let crlf = self.editor.crlf;
        self.spawn_repo_write(
            format!("Saving {rel_path}..."),
            move || {
                let disk = if crlf {
                    text.replace("\r\n", "\n").replace('\n', "\r\n")
                } else {
                    text.clone()
                };
                write_project_file(&repo_path, &rel_path, &disk)?;
                let gutter = load_file_gutter_diff(&repo_path, &rel_path).unwrap_or_default();
                Ok::<_, gitrust_core::CoreError>((rel_path, text, gutter))
            },
            move |ws, res, cx| match res {
                Ok((rel_path, text, gutter)) => {
                    if ws.editor.file_path.as_deref() != Some(rel_path.as_str()) {
                        return;
                    }
                    ws.editor.dirty = ws.editor.buffer_input.read(cx).text() != text;
                    ws.editor.file_content = text;
                    ws.editor
                        .buffer_input
                        .update(cx, |f, cx| f.set_code_markers(&gutter, cx));
                    ws.editor.gutter_diff = gutter;
                    ws.push_ok_notice(format!("Saved {rel_path}"), cx);
                    ws.refresh_active_repo(cx);
                    if !ws.editor.dirty
                        && let Some(pending) = pending_after
                    {
                        ws.execute_pending_dirty_action(pending, None, cx);
                    }
                }
                Err(err) => ws.push_error_notice(err.to_string(), cx),
            },
            cx,
        );
    }

    pub(crate) fn revert_active_editor_hunk(&mut self, hunk_idx: usize, cx: &mut Context<Self>) {
        let Some(hunk) = self
            .editor
            .gutter_diff
            .hunks
            .iter()
            .find(|hunk| hunk.hunk_index == hunk_idx)
        else {
            return;
        };
        let text = self.editor.buffer_input.read(cx).text();
        if text != self.editor.file_content {
            self.push_warn_notice("Save or undo local edits before reverting a Git hunk", cx);
            return;
        }
        match gitrust_core::analysis::rollback_hunk_in_text(text, hunk) {
            Ok(text) => self
                .editor
                .buffer_input
                .update(cx, |f, cx| f.set_text(text, cx)),
            Err(err) => self.push_error_notice(err.to_string(), cx),
        }
    }

    // -----------------------------------------------------------------------
    // Advanced Operation Modal Overlay Renderer
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_advanced_modal(
        &mut self,
        overlay: ActiveOverlay,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let palette = active_palette();
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;

        match overlay {
            ActiveOverlay::RemoveWorktreeDialog {
                path,
                branch,
                dirty_count,
                force,
                delete_branch,
            } => {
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
                                el.child(Self::dialog_primary_btn(
                                    "remove-worktree-submit",
                                    if is_tr { "Kaldır" } else { "Remove" },
                                    cx.listener(move |ws, _, window, cx| {
                                        ws.overlay = None;
                                        ws.execute_command(
                                            CommandId::ExecuteRemoveWorktree {
                                                path: path.clone(),
                                                delete_branch: (delete_branch && can_delete_branch)
                                                    .then(|| branch.clone()),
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
                            let Some(ActiveOverlay::ContainerImportDialog { containers, selected, target_group }) = ws.overlay.take() else { return; };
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
                                Err(err) => { ws.reload_registered_repos(None, cx); ws.push_error_notice(err.to_string(), cx); }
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
                            .child(if path.is_empty() { "/".into() } else { path }),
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
                                    this.overlay = None;
                                    match res {
                                        Ok(()) => {
                                            this.reload_repo_groups(cx);
                                            this.push_ok_notice("Group saved", cx);
                                        }
                                        Err(e) => this.push_error_notice(e.to_string(), cx),
                                    }
                                }),
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::NestedReposConfirmDialog {
                parent_worktree_id,
                parent_name,
                discovered,
                selected,
                truncated,
            } => {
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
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

                let discovered_tree = discovered.clone();
                let selected_tree = selected.clone();
                let discovered_grp = discovered;
                let selected_grp = selected;
                let pname_grp = parent_name.clone();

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
                                    "{parent_name} — {} repo(s) found (directory budget reached)",
                                    discovered_tree.len()
                                )
                            } else {
                                format!(
                                    "{parent_name} — {} nested repo(s) found",
                                    discovered_tree.len()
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
                                cx.listener(move |this, _, _, cx| {
                                    let chosen: Vec<DiscoveredRepo> = discovered_grp
                                        .iter()
                                        .enumerate()
                                        .filter(|(i, _)| {
                                            selected_grp.get(*i).copied().unwrap_or(false)
                                        })
                                        .map(|(_, r)| r.clone())
                                        .collect();
                                    this.overlay = None;
                                    let group = gitrust_core::registry::BatchGroup::Named(format!(
                                        "{pname_grp} · Sub"
                                    ));
                                    match this.registry.register_batch(chosen, Some(group), None) {
                                        Ok(_) => this.reload_registered_repos(None, cx),
                                        Err(err) => this.push_error_notice(err.to_string(), cx),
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
                                cx.listener(move |this, _, _, cx| {
                                    let chosen = discovered_tree
                                        .iter()
                                        .zip(&selected_tree)
                                        .filter(|(_, selected)| **selected)
                                        .map(|(repo, _)| repo.clone())
                                        .collect();
                                    this.overlay = None;
                                    match this.registry.register_batch(
                                        chosen,
                                        None,
                                        Some(parent_worktree_id),
                                    ) {
                                        Ok(_) => this.reload_registered_repos(None, cx),
                                        Err(err) => this.push_error_notice(err.to_string(), cx),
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
                    .child(Self::dialog_title(&title))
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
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
                                    this.overlay = None;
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
                                            Err(err) => ws.push_error_notice(err.to_string(), cx),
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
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
                                this.overlay = None;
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
                                        Err(err) => ws.push_error_notice(err.to_string(), cx),
                                    },
                                    cx,
                                );
                            }),
                        )),
                );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::RebaseDialog { preview, autostash } => {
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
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
                                    this.overlay = None;
                                    cx.notify();
                                }),
                            ))
                            .child(Self::action_chip(
                                "op-rebase-run",
                                "Rebase",
                                true,
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    this.overlay = None;
                                    if let Some(repo) = this.active_real_repo_path() {
                                        let target_onto = onto.clone();
                                        this.run_repo_mutation(
                                            "Rebase branch",
                                            move || match gitrust_core::execute_rebase(
                                                &repo,
                                                &target_onto,
                                                autostash,
                                            )? {
                                                AdvancedOpOutcome::Completed { summary } => {
                                                    Ok(summary)
                                                }
                                                AdvancedOpOutcome::UpToDate => Ok(format!(
                                                    "Already up to date with `{target_onto}`"
                                                )),
                                                AdvancedOpOutcome::Conflicts {
                                                    conflicted_files,
                                                } => Ok(format!(
                                                    "Rebase paused with {} conflict(s)",
                                                    conflicted_files.len()
                                                )),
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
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
                                    this.overlay = None;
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
                                                ws.center_tab = CenterTab::Conflicts;
                                                ws.push_warn_notice(
                                                    format!(
                                                        "Merge conflicts in {} file(s)",
                                                        conflicted_files.len()
                                                    ),
                                                    cx,
                                                );
                                                ws.refresh_active_repo(cx);
                                            }
                                            Err(e) => ws.push_error_notice(e.to_string(), cx),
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
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Some(
                                                        ActiveOverlay::InteractiveRebaseDialog {
                                                            entries,
                                                            editing_msg_idx,
                                                            message_input,
                                                            ..
                                                        },
                                                    ) = &mut this.overlay
                                                        && let Some(row) = entries.get_mut(idx)
                                                    {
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
                                                            let input_clone = message_input.clone();
                                                            input_clone.update(cx, |f, cx| {
                                                                f.set_text(seed, cx);
                                                            });
                                                        }
                                                        cx.notify();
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
                                                        ..
                                                    },
                                                ) = &mut this.overlay
                                            {
                                                entries.swap(idx, idx - 1);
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
                                                ..
                                            }) = &mut this.overlay
                                                && idx + 1 < entries.len()
                                            {
                                                entries.swap(idx, idx + 1);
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

                if let Some(edit_i) = editing_msg_idx {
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
                                    let txt = msg_input_save.read(cx).text().trim().to_string();
                                    if let Some(ActiveOverlay::InteractiveRebaseDialog {
                                        entries,
                                        editing_msg_idx,
                                        ..
                                    }) = &mut this.overlay
                                    {
                                        if let Some(row) = entries.get_mut(edit_i) {
                                            row.new_message = (!txt.is_empty()).then_some(txt);
                                        }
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
                                let plan_entries = entries.clone();
                                let base = base_ref.clone();
                                this.overlay = None;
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
                                            ws.center_tab = CenterTab::Conflicts;
                                            ws.push_warn_notice(
                                                format!(
                                                    "Rebase paused with {} conflict(s)",
                                                    conflicted_files.len()
                                                ),
                                                cx,
                                            );
                                            ws.refresh_active_repo(cx);
                                        }
                                        Err(err) => ws.push_error_notice(err.to_string(), cx),
                                    },
                                    cx,
                                );
                            }),
                        )),
                );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::CherryPickDialog {
                shas,
                append_origin_x,
                mainline_parent,
                is_revert,
            } => {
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(ActiveOverlay::CherryPickDialog {
                                        append_origin_x,
                                        ..
                                    }) = &mut this.overlay
                                    {
                                        *append_origin_x = !*append_origin_x;
                                        cx.notify();
                                    }
                                }),
                            )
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(ActiveOverlay::CherryPickDialog {
                                        mainline_parent,
                                        ..
                                    }) = &mut this.overlay
                                    {
                                        *mainline_parent = opt;
                                        cx.notify();
                                    }
                                }),
                            )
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
                            cx.listener(move |this, _, _, cx| {
                                let Some(repo_path) = this.active_real_repo_path() else {
                                    return;
                                };
                                let shas_bg = shas.clone();
                                this.overlay = None;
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
                                            ws.center_tab = CenterTab::Conflicts;
                                            ws.push_warn_notice(
                                                format!(
                                                    "Conflicts in {} file(s) — opening 3-Way Resolver",
                                                    conflicted_files.len()
                                                ),
                                                cx,
                                            );
                                            ws.refresh_active_repo(cx);
                                        }
                                        Ok(AdvancedOpOutcome::UpToDate) => {}
                                        Err(err) => ws.push_error_notice(err.to_string(), cx),
                                    },
                                    cx,
                                );
                            }),
                        )),
                );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::ResetDialog { preview, mode } => {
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(ActiveOverlay::ResetDialog { mode, .. }) =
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
                                    this.overlay = None;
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(ActiveOverlay::SaveStashDialog {
                                        include_untracked,
                                        ..
                                    }) = &mut this.overlay
                                    {
                                        *include_untracked = !*include_untracked;
                                        cx.notify();
                                    }
                                }),
                            )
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(ActiveOverlay::SaveStashDialog {
                                        keep_index, ..
                                    }) = &mut this.overlay
                                    {
                                        *keep_index = !*keep_index;
                                        cx.notify();
                                    }
                                }),
                            )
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
                                    this.overlay = None;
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
                                cx.listener(move |this, _, _, cx| {
                                    let Some(repo_path) = this.active_real_repo_path() else {
                                        return;
                                    };
                                    let br = branch_submit.read(cx).text().trim().to_string();
                                    let st = stash_ref.clone();
                                    let ok_msg = format!("Created branch '{br}' from {st}");
                                    this.overlay = None;
                                    this.spawn_repo_write(
                                        format!("Creating branch '{br}' from {st}..."),
                                        move || branch_from_stash(&repo_path, &st, &br),
                                        move |ws, res, cx| ws.finish_simple_op(res, &ok_msg, cx),
                                        cx,
                                    );
                                }),
                            )),
                    );
                Some(Self::dialog_backdrop(card, cx))
            }

            ActiveOverlay::ShelveFilesDialog {
                revert_working_tree,
                name_input,
            } => {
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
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
                                    this.overlay = None;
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
                                cx.listener(move |this, _, _, cx| {
                                    let Some(repo_path) = this.active_real_repo_path() else {
                                        return;
                                    };
                                    let name = name_submit.read(cx).text().trim().to_string();
                                    let fetch = fetch_submit.read(cx).text().trim().to_string();
                                    let push = push_submit.read(cx).text().trim().to_string();
                                    let editing = editing_name.clone();
                                    let repo_for_check = repo_path.clone();
                                    let ok_msg = format!("Saved remote '{name}'");
                                    this.overlay = None;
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
                                                    ws.refresh_active_repo(cx);
                                                }
                                            }
                                            Err(err) => ws.push_error_notice(err.to_string(), cx),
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

    // Compact dialog modal primitives
    fn dialog_backdrop(
        card: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .id("op-modal-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::rgba(0x00_00_00_78))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.overlay = None;
                    cx.notify();
                }),
            )
            .child(card)
            .into_any_element()
    }

    fn dialog_card(width: f32) -> gpui::Stateful<gpui::Div> {
        let palette = active_palette();
        div()
            .id("op-modal-card")
            .w(px(width))
            .max_w(px(width))
            .p(px(12.0))
            .rounded(px(8.0))
            .bg(palette.popup.gpui())
            .border_1()
            .border_color(palette.border_strong.gpui())
            .flex()
            .flex_col()
            .gap(px(7.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    fn dialog_title(title: &str) -> gpui::Div {
        let palette = active_palette();
        div()
            .text_sm()
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(palette.text.gpui())
            .child(title.to_string())
    }

    fn dialog_field_label(label: &str) -> gpui::Div {
        let palette = active_palette();
        div()
            .text_size(px(11.0))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(palette.muted.gpui())
            .child(label.to_string())
    }

    fn dialog_cancel_btn(is_tr: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = active_palette();
        div()
            .id("op-modal-cancel")
            .px(px(10.0))
            .py(px(4.0))
            .rounded(px(5.0))
            .bg(palette.card.gpui())
            .border_1()
            .border_color(palette.border.gpui())
            .hover(|s| s.bg(palette.hover.gpui()))
            .text_xs()
            .text_color(palette.text.gpui())
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.overlay = None;
                    cx.notify();
                }),
            )
            .child(if is_tr { "Vazgeç" } else { "Cancel" })
    }

    fn dialog_secondary_btn(
        id: impl Into<gpui::ElementId>,
        label: &str,
        handler: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let palette = active_palette();
        div()
            .id(id.into())
            .px(px(9.0))
            .py(px(4.0))
            .rounded(px(5.0))
            .bg(palette.card.gpui())
            .border_1()
            .border_color(palette.border.gpui())
            .hover(|s| s.bg(palette.hover.gpui()))
            .text_xs()
            .text_color(palette.text.gpui())
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, handler)
            .child(label.to_string())
    }

    fn dialog_primary_btn(
        id: impl Into<gpui::ElementId>,
        label: &str,
        handler: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let palette = active_palette();
        div()
            .id(id.into())
            .px(px(10.0))
            .py(px(4.0))
            .rounded(px(5.0))
            .bg(palette.primary.gpui())
            .text_xs()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(palette.primary_text.gpui())
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, handler)
            .child(label.to_string())
    }

    fn dialog_tiny_icon_btn(
        id: impl Into<gpui::ElementId>,
        glyph: &'static str,
        enabled: bool,
        handler: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let palette = active_palette();
        div()
            .id(id.into())
            .w(px(20.0))
            .h(px(20.0))
            .rounded(px(4.0))
            .bg(palette.chrome.gpui())
            .border_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(if enabled {
                palette.text.gpui()
            } else {
                palette.subtle.gpui()
            })
            .when(enabled, |el| {
                el.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, handler)
            })
            .child(glyph)
    }
}
