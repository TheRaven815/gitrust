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
    active_locale, add_local_repo, add_remote, batch_fetch_repos, branch_from_stash,
    compare_revisions, continue_in_progress_op, create_worktree, delete_shelf,
    detect_in_progress_op, discover_nested_repos_pruned, drop_stash, execute_cherry_pick,
    execute_interactive_rebase, execute_merge, execute_reset, execute_revert,
    execute_sync_with_main_worktree, inspect_lfs_status, inspect_stash_layers, lfs_fetch,
    lfs_prune, lfs_pull, list_project_files, list_remotes, list_shelves, list_stashes_detailed,
    list_submodules, list_worktrees_detailed, load_compare_file_diff, load_file_blame,
    load_file_gutter_diff, load_file_history, load_multi_commit_file_diff,
    load_multi_commit_summary, load_shelf_file_diff, load_stash_layer_file_diff,
    load_three_way_conflict, lock_worktree, parse_markdown_document, plan_sync_with_main_worktree,
    preview_merge, preview_reset, prune_worktrees, read_project_file, remove_remote,
    remove_worktree, rename_remote, restore_shelf, revert_editor_hunk, save_stash, set_remote_urls,
    shelve_selected_files, skip_in_progress_op, submodule_init, submodule_sync,
    submodule_update_recursive, unlock_worktree, write_project_file,
};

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
        self.repo_groups = self.registry.list_groups().unwrap_or_default();
        self.group_memberships.clear();
        if let Ok(rows) = self.registry.list_all_group_memberships() {
            for (gid, wt_id) in rows {
                self.group_memberships.entry(gid).or_default().push(wt_id);
            }
        }
        self.nested_repos.clear();
        if let Ok(nested) = self.registry.list_all_nested_repos() {
            for rec in nested {
                self.nested_repos
                    .entry(rec.parent_worktree_id)
                    .or_default()
                    .push(rec);
            }
        }
        cx.notify();
    }

    /// Collects extended repository state (in-progress op, detailed worktrees, detailed stashes,
    /// shelves, remotes, LFS, submodules) on a background worker thread.
    pub(crate) fn collect_repo_snapshot(repo_path: &Path) -> RepoExtraSnapshot {
        RepoExtraSnapshot {
            in_progress_op: detect_in_progress_op(repo_path).ok().flatten(),
            detailed_worktrees: list_worktrees_detailed(repo_path).unwrap_or_default(),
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
        self.detailed_worktrees = snap.detailed_worktrees;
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
            // ---------------- Groups, Nested Discovery & Batch Fetch ----------------
            CommandId::OpenCreateGroupDialog => {
                self.dialog_primary_input.update(cx, |f, cx| {
                    f.set_placeholder(
                        if locale == Locale::Tr {
                            "Grup adı (örn. Backend, Mikroservisler)..."
                        } else {
                            "Group name (e.g. Backend, Microservices)..."
                        },
                        cx,
                    );
                    f.clear(cx);
                    f.focus(window);
                });
                self.overlay = Some(ActiveOverlay::GroupDialog { rename_id: None });
            }
            CommandId::OpenRenameGroupDialog {
                group_id,
                current_name,
            } => {
                self.dialog_primary_input.update(cx, |f, cx| {
                    f.set_placeholder("Group name...", cx);
                    f.set_text(current_name, cx);
                    f.focus(window);
                });
                self.overlay = Some(ActiveOverlay::GroupDialog {
                    rename_id: Some(group_id),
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
                self.dialog_primary_input.update(cx, |f, cx| {
                    f.set_placeholder("Target folder path...", cx);
                    f.set_text(default_path, cx);
                    f.focus(window);
                });
                self.dialog_secondary_input.update(cx, |f, cx| {
                    f.set_placeholder("Branch name (e.g. feature/my-wt)...", cx);
                    f.clear(cx);
                });
                self.dialog_tertiary_input.update(cx, |f, cx| {
                    f.set_placeholder("Start point (optional, default HEAD)...", cx);
                    f.clear(cx);
                });
                self.overlay = Some(ActiveOverlay::CreateWorktreeDialog {
                    create_new_branch: true,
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
                    let res = if currently_locked {
                        unlock_worktree(&main_root, &wt)
                    } else {
                        lock_worktree(&main_root, &wt, Some("Locked in GitRust"))
                    };
                    self.finish_simple_op(
                        res,
                        if currently_locked {
                            "Worktree unlocked"
                        } else {
                            "Worktree locked"
                        },
                        cx,
                    );
                }
            }
            CommandId::PruneWorktrees => {
                if let Some(main_root) = self.active_main_repo_path() {
                    let res = prune_worktrees(&main_root);
                    self.finish_simple_op(res, "Stale worktrees pruned", cx);
                }
            }
            CommandId::RemoveWorktreeConfirm { path, branch } => {
                self.overlay = Some(ActiveOverlay::ConfirmDialog(ConfirmDialogSpec {
                    severity: ConfirmSeverity::Danger,
                    title: if locale == Locale::Tr {
                        "Worktree'yi Kaldır".to_string()
                    } else {
                        "Remove Linked Worktree".to_string()
                    },
                    message: if locale == Locale::Tr {
                        format!("'{path}' worktree'si ve '{branch}' yerel branch'i kaldırılacak.")
                    } else {
                        format!("Remove worktree '{path}' and delete its local branch '{branch}'?")
                    },
                    target_summary: Some(format!("{branch}  →  {path}")),
                    safety_note: Some(
                        if locale == Locale::Tr {
                            "Kaydedilmemiş değişiklikler silinebilir."
                        } else {
                            "Uncommitted changes inside this worktree may be removed."
                        }
                        .to_string(),
                    ),
                    confirm_label: if locale == Locale::Tr {
                        "Worktree'yi Kaldır".to_string()
                    } else {
                        "Remove Worktree".to_string()
                    },
                    on_confirm: CommandId::ExecuteRemoveWorktree {
                        path,
                        delete_branch: Some(branch),
                        force: true,
                    },
                }));
            }
            CommandId::ExecuteRemoveWorktree {
                path,
                delete_branch,
                force,
            } => {
                if let Some(main_root) = self.active_main_repo_path() {
                    if self
                        .active_worktree_override
                        .as_ref()
                        .is_some_and(|(_, p)| p.to_string_lossy().eq_ignore_ascii_case(&path))
                    {
                        self.active_worktree_override = None;
                    }
                    let res = remove_worktree(
                        &main_root,
                        Path::new(&path),
                        force,
                        delete_branch.as_deref(),
                    );
                    self.finish_simple_op(res, "Worktree removed", cx);
                }
            }
            CommandId::OpenWorktreeSyncDialog(wt_path) => {
                if let Some(main_root) = self.active_main_repo_path() {
                    match plan_sync_with_main_worktree(Path::new(&wt_path), &main_root) {
                        Ok(plan) => {
                            let selected_strategy = plan.recommended;
                            let use_remote_main = plan.remote_main_ahead_of_local_main > 0
                                && plan.remote_main_ref.is_some();
                            self.overlay = Some(ActiveOverlay::WorktreeSyncDialog {
                                plan,
                                selected_strategy,
                                use_remote_main,
                            });
                        }
                        Err(err) => self.push_error_notice(err.to_string(), cx),
                    }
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
                    match preview_merge(&repo_path, &source) {
                        Ok(preview) => {
                            self.dialog_primary_input.update(cx, |f, cx| {
                                f.set_placeholder("Custom merge commit message (optional)...", cx);
                                f.clear(cx);
                            });
                            let default_mode = if preview.can_fast_forward {
                                MergeMode::Default
                            } else {
                                MergeMode::NoFf
                            };
                            self.overlay = Some(ActiveOverlay::MergeDialog {
                                preview,
                                mode: default_mode,
                            });
                        }
                        Err(err) => self.push_error_notice(err.to_string(), cx),
                    }
                }
            }
            CommandId::OpenStandardRebaseDialog(onto_ref) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    match gitrust_core::preview_rebase(&repo_path, &onto_ref) {
                        Ok(preview) => {
                            let autostash = preview.dirty_working_files > 0;
                            self.overlay = Some(ActiveOverlay::RebaseDialog { preview, autostash });
                        }
                        Err(err) => self.push_error_notice(err.to_string(), cx),
                    }
                }
            }
            CommandId::CheckoutAndRebaseOntoCurrent(branch) => {
                if let Some(repo_path) = self.active_real_repo_path() {
                    let onto = self
                        .active_repo()
                        .map(|r| r.active_branch.clone())
                        .filter(|b| !b.trim().is_empty() && b != "HEAD")
                        .unwrap_or_else(|| "HEAD".to_string());
                    let autostash = !self.working_files.is_empty();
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
                    match gitrust_core::load_interactive_rebase_plan(
                        &repo_path,
                        &base_ref,
                        looks_like_sha,
                    ) {
                        Ok(plan) if plan.entries.is_empty() => {
                            self.push_warn_notice(
                                "No commits between selected base and HEAD to rebase",
                                cx,
                            );
                        }
                        Ok(plan) => {
                            self.dialog_body_input.update(cx, |f, cx| {
                                f.set_placeholder("New commit message for Reword / Squash...", cx);
                                f.clear(cx);
                            });
                            self.overlay = Some(ActiveOverlay::InteractiveRebaseDialog {
                                base_ref: plan.base_ref,
                                entries: plan.entries,
                                editing_msg_idx: None,
                            });
                        }
                        Err(err) => self.push_error_notice(err.to_string(), cx),
                    }
                }
            }
            CommandId::OpenCherryPickDialog(shas) => {
                if !shas.is_empty() {
                    let batch_has_merge = shas.len() > 1
                        && shas.iter().any(|sha| {
                            self.commits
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
                    match preview_reset(&repo_path, &target_sha) {
                        Ok(preview) => {
                            self.overlay = Some(ActiveOverlay::ResetDialog {
                                preview,
                                mode: ResetMode::Mixed,
                            });
                        }
                        Err(err) => self.push_error_notice(err.to_string(), cx),
                    }
                }
            }

            // ---------------- Stash & Independent Patch Shelf ----------------
            CommandId::OpenSaveStashDialog => {
                self.dialog_primary_input.update(cx, |f, cx| {
                    f.set_placeholder("Stash message (optional)...", cx);
                    f.clear(cx);
                    f.focus(window);
                });
                self.overlay = Some(ActiveOverlay::SaveStashDialog {
                    include_untracked: true,
                    keep_index: false,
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
                self.dialog_primary_input.update(cx, |f, cx| {
                    f.set_placeholder("New branch name (e.g. recover/wip)...", cx);
                    f.clear(cx);
                    f.focus(window);
                });
                self.overlay = Some(ActiveOverlay::StashBranchDialog { stash_ref });
            }
            CommandId::OpenShelveFilesDialog => {
                self.dialog_primary_input.update(cx, |f, cx| {
                    f.set_placeholder("Shelf bundle title (e.g. WIP experiment)...", cx);
                    f.clear(cx);
                    f.focus(window);
                });
                self.overlay = Some(ActiveOverlay::ShelveFilesDialog {
                    revert_working_tree: true,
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
                self.selected_commit_indices.clear();
                for i in 0..self.commits.len().min(60) {
                    self.selected_commit_indices.insert(i);
                }
                self.refresh_multi_commit_summary(cx);
            }

            // ---------------- Surgical File-Level Commit Operations (P1.6) ----------------
            CommandId::OpenExtractCommitFileDialog { commit_sha, path } => {
                let default_msg = format!("extract({path}): split changes");
                self.dialog_primary_input.update(cx, |f, cx| {
                    f.set_placeholder("New commit message for extracted changes...", cx);
                    f.set_text(default_msg, cx);
                    f.focus(window);
                });
                self.overlay = Some(ActiveOverlay::ExtractCommitFileDialog { commit_sha, path });
                cx.notify();
            }
            CommandId::DropCommitFile { commit_sha, path } => {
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
                        let _ = this.update(cx, |ws, cx| match res {
                            Ok((diff, hl)) => {
                                ws.center_tab = CenterTab::CommitDiff;
                                ws.active_commit_diff = Some(diff);
                                ws.active_diff_highlight = hl;
                                ws.diff_list_state.selected_index = Some(0);
                                ws.diff_scroll_x = 0.0;
                                cx.notify();
                            }
                            Err(err) => {
                                ws.push_error_notice(err.to_string(), cx);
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
                if let Some(repo) = self.active_real_repo_path() {
                    let short: String = commit_sha.chars().take(7).collect();
                    let label = format!("{short}:{path}");
                    cx.spawn(async move |this, cx| {
                        let res = cx
                            .background_executor()
                            .spawn(async move {
                                gitrust_core::read_file_at_revision(
                                    &repo,
                                    &commit_sha,
                                    &path,
                                    2 * 1024 * 1024,
                                )
                            })
                            .await;
                        let _ = this.update(cx, |ws, cx| match res {
                            Ok(content) => {
                                ws.center_tab = CenterTab::FileViewer;
                                ws.editor_file_path = Some(label);
                                ws.editor_file_content = content;
                                ws.editor_edit_mode = false;
                                ws.editor_dirty = false;
                                ws.editor_gutter_diff = gitrust_core::FileGutterDiff::default();
                                cx.notify();
                            }
                            Err(err) => {
                                ws.push_error_notice(err.to_string(), cx);
                            }
                        });
                    })
                    .detach();
                }
            }

            // ---------------- Remotes, LFS & Submodules ----------------
            CommandId::OpenRepoManageTab => {
                self.rail_tab = ActivityRailTab::Git;
                self.center_tab = CenterTab::RepoManage;
                self.refresh_active_repo(cx);
            }
            CommandId::OpenAddRemoteDialog => {
                self.dialog_primary_input.update(cx, |f, cx| {
                    f.set_placeholder("Remote name (e.g. upstream)...", cx);
                    f.clear(cx);
                    f.focus(window);
                });
                self.dialog_secondary_input.update(cx, |f, cx| {
                    f.set_placeholder("Fetch URL (https:// or git@...)...", cx);
                    f.clear(cx);
                });
                self.dialog_tertiary_input.update(cx, |f, cx| {
                    f.set_placeholder("Push URL (optional, defaults to fetch URL)...", cx);
                    f.clear(cx);
                });
                self.overlay = Some(ActiveOverlay::RemoteDialog { editing_name: None });
            }
            CommandId::OpenEditRemoteDialog {
                name,
                fetch_url,
                push_url,
            } => {
                self.dialog_primary_input.update(cx, |f, cx| {
                    f.set_placeholder("Remote name...", cx);
                    f.set_text(name.clone(), cx);
                    f.focus(window);
                });
                self.dialog_secondary_input.update(cx, |f, cx| {
                    f.set_placeholder("Fetch URL...", cx);
                    f.set_text(fetch_url, cx);
                });
                self.dialog_tertiary_input.update(cx, |f, cx| {
                    f.set_placeholder("Push URL...", cx);
                    f.set_text(push_url, cx);
                });
                self.overlay = Some(ActiveOverlay::RemoteDialog {
                    editing_name: Some(name),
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
                    let res = remove_remote(&repo_path, &name);
                    self.finish_simple_op(res, &format!("Removed remote '{name}'"), cx);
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
        p.exists().then_some(p)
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
        self.status_bar.update(cx, |bar, cx| {
            bar.push_notice(NoticeLevel::Info, format!("Running {label}..."), cx);
        });
        cx.spawn(async move |this, cx| {
            let res = cx.background_executor().spawn(async move { op() }).await;
            let _ = this.update(cx, |ws, cx| match res {
                Ok(msg) => {
                    ws.push_ok_notice(msg, cx);
                    ws.refresh_active_repo(cx);
                }
                Err(err) => ws.push_error_notice(err.to_string(), cx),
            });
        })
        .detach();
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
        self.status_bar.update(cx, |bar, cx| {
            bar.push_notice(NoticeLevel::Info, format!("Running {label}..."), cx);
        });
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { op(&repo_path) })
                .await;
            let _ = this.update(cx, |ws, cx| match res {
                Ok(_) => {
                    ws.push_ok_notice(format!("Completed: {label}"), cx);
                    ws.refresh_active_repo(cx);
                }
                Err(err) => ws.push_error_notice(err.to_string(), cx),
            });
        })
        .detach();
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
            let _ = this.update(cx, |ws, cx| match scan {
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
        self.overlay = Some(ActiveOverlay::BatchFetchDialog {
            title: title.clone(),
            running: true,
            results: Vec::new(),
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move { batch_fetch_repos(&targets, 4, None) })
                .await;
            let _ = this.update(cx, |ws, cx| {
                let ok_cnt = results.iter().filter(|r| r.outcome.is_ok()).count();
                let err_cnt = results.len().saturating_sub(ok_cnt);
                ws.overlay = Some(ActiveOverlay::BatchFetchDialog {
                    title,
                    running: false,
                    results,
                });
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
                    if let Some(ActiveOverlay::BatchFetchDialog { results, .. }) = &mut ws.overlay
                        && let Some(slot) = results.get_mut(idx)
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
        self.active_conflict_path = Some(rel_path.to_string());
        match load_three_way_conflict(&repo_path, rel_path, op_kind) {
            Ok(conflict) => {
                let initial_text = conflict
                    .working_content
                    .clone()
                    .or_else(|| conflict.ours_content.clone())
                    .or_else(|| conflict.theirs_content.clone())
                    .unwrap_or_default();
                self.conflict_editor_input
                    .update(cx, |f, cx| f.set_text(initial_text, cx));
                self.active_conflict = Some(conflict);
                cx.notify();
            }
            Err(err) => self.push_error_notice(err.to_string(), cx),
        }
    }

    pub(crate) fn select_stash_for_preview(&mut self, stash_ref: &str, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        self.selected_shelf_id = None;
        self.center_tab = CenterTab::StashDiff;
        self.rail_tab = ActivityRailTab::Git;
        match inspect_stash_layers(&repo_path, stash_ref) {
            Ok(preview) => {
                let first_layer = if !preview.unstaged_files.is_empty() {
                    StashLayerKind::Unstaged
                } else if !preview.staged_files.is_empty() {
                    StashLayerKind::Staged
                } else {
                    StashLayerKind::Untracked
                };
                self.selected_stash_layer = first_layer;
                let first_file = match first_layer {
                    StashLayerKind::Staged => preview.staged_files.first().map(|f| f.path.clone()),
                    StashLayerKind::Unstaged => {
                        preview.unstaged_files.first().map(|f| f.path.clone())
                    }
                    StashLayerKind::Untracked => {
                        preview.untracked_files.first().map(|f| f.path.clone())
                    }
                };
                self.selected_stash_preview = Some(preview);
                if let Some(path) = first_file {
                    self.load_stash_layer_diff_for_file(stash_ref, first_layer, &path, cx);
                } else {
                    self.active_stash_diff = None;
                    cx.notify();
                }
            }
            Err(err) => self.push_error_notice(err.to_string(), cx),
        }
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
        self.selected_stash_layer = layer;
        self.selected_stash_file = Some(file_path.to_string());
        match load_stash_layer_file_diff(
            &repo_path,
            stash_ref,
            layer,
            file_path,
            &self.diff_options,
        ) {
            Ok(diff) => {
                self.active_stash_diff = Some(diff);
                cx.notify();
            }
            Err(err) => self.push_error_notice(err.to_string(), cx),
        }
    }

    pub(crate) fn select_shelf_for_preview(&mut self, shelf_id: &str, cx: &mut Context<Self>) {
        if self.active_real_repo_path().is_none() {
            return;
        }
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
        self.selected_stash_file = Some(file_path.to_string());
        match load_shelf_file_diff(&repo_path, shelf_id, file_path, &self.diff_options) {
            Ok(diff) => {
                self.active_stash_diff = Some(diff);
                cx.notify();
            }
            Err(err) => self.push_error_notice(err.to_string(), cx),
        }
    }

    pub(crate) fn refresh_multi_commit_summary(&mut self, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        if self.selected_commit_indices.len() < 2 {
            self.multi_commit_summary = None;
            cx.notify();
            return;
        }
        let shas: Vec<String> = self
            .selected_commit_indices
            .iter()
            .filter_map(|&idx| self.commits.get(idx).map(|c| c.sha.clone()))
            .collect();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { load_multi_commit_summary(&repo_path, &shas) })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if let Ok(summary) = res {
                    ws.multi_commit_summary = Some(summary);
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
            .selected_commit_indices
            .iter()
            .filter_map(|&idx| self.commits.get(idx).map(|c| c.sha.clone()))
            .collect();
        if shas.is_empty() {
            return;
        }
        match load_multi_commit_file_diff(&repo_path, &shas, file_path, &self.diff_options) {
            Ok(diff) => {
                self.active_commit_diff = Some(diff);
                self.center_tab = CenterTab::CommitDiff;
                cx.notify();
            }
            Err(err) => self.push_error_notice(err.to_string(), cx),
        }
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
            let _ = this.update(cx, |ws, cx| match res {
                Ok((summary, first_diff)) => {
                    ws.compare_selected_file = summary.files.first().map(|f| f.path.clone());
                    ws.compare_summary = Some(summary);
                    ws.compare_file_diff = first_diff;
                    cx.notify();
                }
                Err(err) => ws.push_error_notice(err.to_string(), cx),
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
        self.compare_selected_file = Some(file_path.to_string());
        match load_compare_file_diff(
            &repo_path,
            &summary.left,
            &summary.right,
            file_path,
            &self.diff_options,
        ) {
            Ok(diff) => {
                self.compare_file_diff = Some(diff);
                cx.notify();
            }
            Err(err) => self.push_error_notice(err.to_string(), cx),
        }
    }

    pub(crate) fn reload_project_files(&mut self, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let entries = cx
                .background_executor()
                .spawn(async move { list_project_files(&repo_path, 1_200).unwrap_or_default() })
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.project_files = entries;
                cx.notify();
            });
        })
        .detach();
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
            self.active_worktree_override = None;
        } else {
            self.active_worktree_override = Some((name.to_string(), PathBuf::from(&path)));
        }
        self.editor_file_path = None;
        self.editor_dirty = false;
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
        if self.editor_file_path.as_deref() != Some(rel_path)
            && self.guard_unsaved_editor(PendingDirtyAction::OpenFile(rel_path.to_string()), cx)
        {
            return;
        }
        self.open_project_file_in_viewer_unchecked(rel_path, cx);
    }

    pub(crate) fn open_project_file_in_viewer_unchecked(
        &mut self,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        self.file_viewer_seq = self.file_viewer_seq.wrapping_add(1);
        let seq = self.file_viewer_seq;
        let rel_owned = rel_path.to_string();
        let repo_for_bg = repo_path.clone();

        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let content = read_project_file(&repo_for_bg, &rel_owned, 2 * 1024 * 1024)?;
                    let is_md = rel_owned.to_ascii_lowercase().ends_with(".md");
                    let md_blocks = if is_md {
                        parse_markdown_document(&content)
                    } else {
                        Vec::new()
                    };
                    let gutter =
                        load_file_gutter_diff(&repo_for_bg, &rel_owned).unwrap_or_default();
                    Ok::<_, gitrust_core::CoreError>((rel_owned, content, is_md, md_blocks, gutter))
                })
                .await;

            let _ = this.update(cx, |ws, cx| {
                if ws.file_viewer_seq != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_path.as_path())
                {
                    return;
                }
                match loaded {
                    Ok((path, content, is_md, md_blocks, gutter)) => {
                        ws.editor_file_path = Some(path);
                        ws.editor_file_content.clone_from(&content);
                        ws.editor_dirty = false;
                        ws.editor_markdown_preview = is_md;
                        ws.editor_markdown_blocks = md_blocks;
                        ws.editor_edit_mode = false;
                        ws.editor_buffer_input
                            .update(cx, |f, cx| f.set_text(content, cx));
                        ws.editor_gutter_diff = gutter;
                        ws.center_tab = CenterTab::FileViewer;
                        cx.notify();
                    }
                    Err(err) => ws.push_error_notice(err.to_string(), cx),
                }
            });
        })
        .detach();
    }

    pub(crate) fn save_active_project_file(&mut self, cx: &mut Context<Self>) {
        self.save_active_project_file_then(None, cx);
    }

    pub(crate) fn save_active_project_file_then(
        &mut self,
        pending_after: Option<PendingDirtyAction>,
        cx: &mut Context<Self>,
    ) {
        let (Some(repo_path), Some(rel_path)) =
            (self.active_real_repo_path(), self.editor_file_path.clone())
        else {
            return;
        };
        let text = self.editor_buffer_input.read(cx).text().to_string();
        let is_md = rel_path.to_ascii_lowercase().ends_with(".md");
        self.spawn_repo_write(
            format!("Saving {rel_path}..."),
            move || {
                write_project_file(&repo_path, &rel_path, &text)?;
                let md_blocks = if is_md {
                    parse_markdown_document(&text)
                } else {
                    Vec::new()
                };
                let gutter = load_file_gutter_diff(&repo_path, &rel_path).unwrap_or_default();
                Ok::<_, gitrust_core::CoreError>((rel_path, text, md_blocks, gutter))
            },
            move |ws, res, cx| match res {
                Ok((rel_path, text, md_blocks, gutter)) => {
                    ws.editor_file_content = text;
                    ws.editor_markdown_blocks = md_blocks;
                    ws.editor_dirty = false;
                    ws.editor_gutter_diff = gutter;
                    ws.push_ok_notice(format!("Saved {rel_path}"), cx);
                    ws.refresh_active_repo(cx);
                    if let Some(pending) = pending_after {
                        ws.execute_pending_dirty_action(pending, None, cx);
                    }
                }
                Err(err) => ws.push_error_notice(err.to_string(), cx),
            },
            cx,
        );
    }

    pub(crate) fn revert_active_editor_hunk(&mut self, hunk_idx: usize, cx: &mut Context<Self>) {
        let (Some(repo_path), Some(rel_path)) =
            (self.active_real_repo_path(), self.editor_file_path.clone())
        else {
            return;
        };
        self.spawn_repo_write(
            format!("Reverting hunk #{} in {rel_path}...", hunk_idx + 1),
            move || revert_editor_hunk(&repo_path, &rel_path, hunk_idx).map(|()| rel_path),
            move |ws, res, cx| match res {
                Ok(rel_path) => {
                    ws.open_project_file_in_viewer(&rel_path, cx);
                    ws.push_ok_notice(format!("Reverted hunk #{} in {rel_path}", hunk_idx + 1), cx);
                    ws.refresh_active_repo(cx);
                }
                Err(err) => ws.push_error_notice(err.to_string(), cx),
            },
            cx,
        );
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
            ActiveOverlay::GroupDialog { rename_id } => {
                let title = match (rename_id.is_some(), is_tr) {
                    (true, true) => "Depo Grubunu Yeniden Adlandır",
                    (true, false) => "Rename Repository Group",
                    (false, true) => "Yeni Depo Grubu Oluştur",
                    (false, false) => "Create Repository Group",
                };
                let card = Self::dialog_card(400.0)
                    .child(Self::dialog_title(title))
                    .child(self.dialog_primary_input.clone())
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
                                    let name = this
                                        .dialog_primary_input
                                        .read(cx)
                                        .text()
                                        .trim()
                                        .to_string();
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

                let card =
                    Self::dialog_card(500.0)
                        .child(Self::dialog_title(if is_tr {
                            "İç İçe Alt Depolar Bulundu"
                        } else {
                            "Nested Repositories Discovered"
                        }))
                        .child(div().text_xs().text_color(palette.muted.gpui()).child(
                            if truncated {
                                format!(
                                    "{parent_name} — {} repo(s) found (directory budget reached)",
                                    discovered_tree.len()
                                )
                            } else {
                                format!(
                                    "{parent_name} — {} nested repo(s) found",
                                    discovered_tree.len()
                                )
                            },
                        ))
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
                                        let chosen: Vec<&DiscoveredRepo> = discovered_grp
                                            .iter()
                                            .enumerate()
                                            .filter(|(i, _)| {
                                                selected_grp.get(*i).copied().unwrap_or(false)
                                            })
                                            .map(|(_, r)| r)
                                            .collect();
                                        if let Ok(group) =
                                            this.registry.create_group(format!("{pname_grp} · Sub"))
                                        {
                                            for repo in chosen {
                                                if let Ok(rec) =
                                                    add_local_repo(&this.registry, &repo.root)
                                                {
                                                    let _ = this
                                                        .registry
                                                        .add_worktree_to_group(group.id, rec.id);
                                                }
                                            }
                                        }
                                        this.overlay = None;
                                        this.reload_registered_repos(None, cx);
                                        this.reload_repo_groups(cx);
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
                                        for (i, repo) in discovered_tree.iter().enumerate() {
                                            if !selected_tree.get(i).copied().unwrap_or(false) {
                                                continue;
                                            }
                                            if let Ok(rec) =
                                                add_local_repo(&this.registry, &repo.root)
                                            {
                                                let _ = this.registry.record_nested_repo(
                                                    parent_worktree_id,
                                                    rec.id,
                                                    &repo.relative_path,
                                                );
                                            }
                                        }
                                        this.overlay = None;
                                        this.reload_registered_repos(None, cx);
                                        this.reload_repo_groups(cx);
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
                                "Depolar eşzamanlı olarak fetch ediliyor..."
                            } else {
                                "Fetching repositories concurrently with error isolation..."
                            }),
                    );
                } else {
                    for (idx, item) in results.iter().enumerate() {
                        let is_ok = item.outcome.is_ok();
                        let detail = match &item.outcome {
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
                                .when(!is_ok, |el| {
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

            ActiveOverlay::CreateWorktreeDialog { create_new_branch } => {
                let card = Self::dialog_card(460.0)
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
                    .child(self.dialog_primary_input.clone())
                    .child(Self::dialog_field_label(if is_tr {
                        "Branch Adı"
                    } else {
                        "Branch Name"
                    }))
                    .child(self.dialog_secondary_input.clone())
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
                        .child(self.dialog_tertiary_input.clone())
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
                                    let path = this
                                        .dialog_primary_input
                                        .read(cx)
                                        .text()
                                        .trim()
                                        .to_string();
                                    let branch = this
                                        .dialog_secondary_input
                                        .read(cx)
                                        .text()
                                        .trim()
                                        .to_string();
                                    let sp = this
                                        .dialog_tertiary_input
                                        .read(cx)
                                        .text()
                                        .trim()
                                        .to_string();
                                    this.overlay = None;
                                    let res = create_worktree(
                                        &main_root,
                                        Path::new(&path),
                                        &branch,
                                        create_new_branch,
                                        (!sp.is_empty()).then_some(sp.as_str()),
                                    )
                                    .map(|_| ());
                                    this.finish_simple_op(
                                        res,
                                        &format!("Created worktree ({branch})"),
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
                                            ws.refresh_active_repo(cx);
                                        }
                                        Ok(WorktreeSyncOutcome::Conflicts {
                                            conflicted_files,
                                            ..
                                        }) => {
                                            let name = wt_for_cb.file_name().map_or_else(
                                                || "worktree".to_string(),
                                                |s| s.to_string_lossy().into_owned(),
                                            );
                                            ws.active_worktree_override = Some((name, wt_for_cb));
                                            ws.center_tab = CenterTab::Conflicts;
                                            ws.push_warn_notice(
                                                format!(
                                                    "Sync paused with {} conflict(s) — opening 3-Way Resolver",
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

            ActiveOverlay::MergeDialog { preview, mode } => {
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
                    .child(self.dialog_primary_input.clone())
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
                                    let msg = this
                                        .dialog_primary_input
                                        .read(cx)
                                        .text()
                                        .trim()
                                        .to_string();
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
                                                            this.dialog_body_input.update(
                                                                cx,
                                                                |f, cx| {
                                                                    f.set_text(seed, cx);
                                                                },
                                                            );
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
                            .child(self.dialog_body_input.clone())
                            .child(div().flex().justify_end().child(Self::dialog_secondary_btn(
                                "op-rb-apply-msg",
                                if is_tr {
                                    "Mesajı Satıra Uygula"
                                } else {
                                    "Save Message to Row"
                                },
                                cx.listener(move |this, _, _, cx| {
                                    let txt =
                                        this.dialog_body_input.read(cx).text().trim().to_string();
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
            } => {
                let card = Self::dialog_card(420.0)
                    .child(Self::dialog_title(if is_tr {
                        "Değişiklikleri Stash Olarak Kaydet"
                    } else {
                        "Save Working Tree to Stash"
                    }))
                    .child(self.dialog_primary_input.clone())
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
                                    let msg = this
                                        .dialog_primary_input
                                        .read(cx)
                                        .text()
                                        .trim()
                                        .to_string();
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

            ActiveOverlay::StashBranchDialog { stash_ref } => {
                let card = Self::dialog_card(420.0)
                    .child(Self::dialog_title(&format!("Branch from {stash_ref}")))
                    .child(Self::dialog_field_label(if is_tr {
                        "Yeni Branch Adı (Orijinal tabandan oluşturulur)"
                    } else {
                        "New Branch Name (Created from original stash base)"
                    }))
                    .child(self.dialog_primary_input.clone())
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
                                    let br = this
                                        .dialog_primary_input
                                        .read(cx)
                                        .text()
                                        .trim()
                                        .to_string();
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
            } => {
                let selected_paths: Vec<String> = self
                    .working_files
                    .iter()
                    .filter(|f| self.unified_selection.is_selected(&f.path))
                    .map(|f| f.path.clone())
                    .collect();
                let effective_paths = if selected_paths.is_empty() {
                    self.working_files.iter().map(|f| f.path.clone()).collect()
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
                    .child(self.dialog_primary_input.clone())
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
                                    let title =
                                        this.dialog_primary_input.read(cx).text().trim().to_string();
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

            ActiveOverlay::RemoteDialog { editing_name } => {
                let is_edit = editing_name.is_some();
                let card = Self::dialog_card(460.0)
                    .child(Self::dialog_title(match (is_edit, is_tr) {
                        (true, true) => "Remote Düzenle",
                        (true, false) => "Edit Remote",
                        (false, true) => "Yeni Remote Ekle",
                        (false, false) => "Add Remote",
                    }))
                    .child(Self::dialog_field_label("Name"))
                    .child(self.dialog_primary_input.clone())
                    .child(Self::dialog_field_label("Fetch URL"))
                    .child(self.dialog_secondary_input.clone())
                    .child(Self::dialog_field_label("Push URL (optional)"))
                    .child(self.dialog_tertiary_input.clone())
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
                                    let name = this
                                        .dialog_primary_input
                                        .read(cx)
                                        .text()
                                        .trim()
                                        .to_string();
                                    let fetch = this
                                        .dialog_secondary_input
                                        .read(cx)
                                        .text()
                                        .trim()
                                        .to_string();
                                    let push = this
                                        .dialog_tertiary_input
                                        .read(cx)
                                        .text()
                                        .trim()
                                        .to_string();
                                    let push_opt = (!push.is_empty()).then_some(push.as_str());
                                    this.overlay = None;
                                    let res = if let Some(ref old_name) = editing_name {
                                        let r1 = if old_name == &name {
                                            Ok(())
                                        } else {
                                            rename_remote(&repo_path, old_name, &name)
                                        };
                                        r1.and_then(|()| {
                                            set_remote_urls(&repo_path, &name, &fetch, push_opt)
                                        })
                                    } else {
                                        add_remote(&repo_path, &name, &fetch, push_opt)
                                    };
                                    this.finish_simple_op(
                                        res,
                                        &format!("Saved remote '{name}'"),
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
