//! Advanced Git operations module split into focused submodules:
//! - [`commands`]: Domain-grouped command dispatchers for projects, groups, worktrees, stash/shelf, history, and repo management
//! - [`dialogs`]: Modal overlay renderers split into `worktree`, `rebase`, and `git` dialog modules

mod commands;
mod dialogs;

#[cfg(feature = "gui")]
use std::path::{Path, PathBuf};
#[cfg(feature = "gui")]
use std::sync::Arc;

#[cfg(feature = "gui")]
use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    BatchFetchTarget, CompareTarget, DetailedStashEntry, DetailedWorktreeInfo, InProgressOpState,
    LfsStatus, NestedScanLimits, RemoteInfo, ShelfEntry, StashLayerKind, SubmoduleInfo,
    active_locale, batch_fetch_repos, compare_revisions, detect_in_progress_op,
    discover_nested_repos_pruned, inspect_lfs_status, inspect_stash_layers, list_remotes,
    list_shelves, list_stashes_detailed, list_submodules, load_compare_file_diff, load_file_blame,
    load_file_gutter_diff, load_file_history, load_multi_commit_file_diff,
    load_multi_commit_summary, load_shelf_file_diff, load_stash_layer_file_diff,
    load_three_way_conflict, read_project_file, write_project_file,
};

#[cfg(feature = "gui")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarkdownMode {
    Source,
    Split,
    Preview,
}

#[cfg(feature = "gui")]
use crate::components::overlays::{ActiveOverlay, PendingDirtyAction};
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
    pub can_publish_to_github: bool,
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
        let remotes = list_remotes(repo_path);
        let can_publish_to_github = remotes.as_ref().is_ok_and(|remotes| {
            gitrust_core::github_api::check_github_publish_remotes(remotes).is_ok()
        });
        RepoExtraSnapshot {
            in_progress_op: detect_in_progress_op(repo_path).ok().flatten(),
            detailed_worktrees,
            detailed_stashes: list_stashes_detailed(repo_path).unwrap_or_default(),
            shelves: list_shelves(repo_path).unwrap_or_default(),
            remotes: remotes.unwrap_or_default(),
            can_publish_to_github,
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
        self.can_publish_to_github = snap.can_publish_to_github;
        if !self.can_publish_to_github
            && matches!(
                self.overlay,
                Some(ActiveOverlay::PublishGitHubDialog { busy: false, .. })
            )
        {
            self.clear_overlay();
        }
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
            self.active_conflict_blocks.clear();
            self.active_conflict_panes = (
                gpui::SharedString::default(),
                gpui::SharedString::default(),
                gpui::SharedString::default(),
            );
        }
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

    pub(super) fn finish_simple_op(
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
            Err(err) => self.report_core_error(&err, cx),
        }
    }

    /// Reports a conflict pause with a warning notice, switches straight to the Conflict Resolver
    /// tab, and refreshes active repository state.
    pub(crate) fn finish_conflict_warning(
        &mut self,
        msg: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.rail_tab = ActivityRailTab::Git;
        self.center_tab = CenterTab::Conflicts;
        self.push_warn_notice(msg, cx);
        self.refresh_active_repo(cx);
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
                Err(err) => ws.report_core_error(&err, cx),
            },
            cx,
        );
    }

    pub(super) fn run_repo_mgmt_async(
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
                Err(err) => ws.report_core_error(&err, cx),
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
                    Err(err) => ws.report_core_error(&err, cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn start_batch_fetch(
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
                        let absent = gpui::SharedString::from("(file absent in this stage)");
                        ws.active_conflict_panes = (
                            conflict
                                .ours_content
                                .clone()
                                .map_or_else(|| absent.clone(), gpui::SharedString::from),
                            conflict
                                .base_content
                                .clone()
                                .map_or_else(|| absent.clone(), gpui::SharedString::from),
                            conflict
                                .theirs_content
                                .clone()
                                .map_or(absent, gpui::SharedString::from),
                        );
                        ws.active_conflict_blocks =
                            gitrust_core::unresolved_conflict_blocks(&initial_text);
                        ws.conflict_editor_input
                            .update(cx, |f, cx| f.set_text(initial_text, cx));
                        ws.active_conflict = Some(conflict);
                        cx.notify();
                    }
                    Err(err) => {
                        ws.active_conflict = None;
                        ws.active_conflict_blocks.clear();
                        ws.active_conflict_panes = (
                            gpui::SharedString::default(),
                            gpui::SharedString::default(),
                            gpui::SharedString::default(),
                        );
                        ws.report_core_error(&err, cx);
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
                                    ws.report_core_error(&err, cx);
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
                        ws.report_core_error(&err, cx);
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
                        ws.report_core_error(&err, cx);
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
                        ws.report_core_error(&err, cx);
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
                        ws.report_core_error(&err, cx);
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
                    Err(err) => ws.report_core_error(&err, cx),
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
                        ws.report_core_error(&err, cx);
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
        self.project_root_failed = None;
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
                        if directory.is_empty() {
                            ws.project_root_failed = None;
                        }
                        ws.project_dirs.insert(directory, entries);
                        ws.rebuild_project_tree();
                    }
                    Err(err) => {
                        let msg = err.user_message(active_locale());
                        if directory.is_empty() {
                            ws.project_root_failed = Some(msg.clone());
                        } else {
                            ws.project_expanded.remove(&directory);
                        }
                        ws.rebuild_project_tree();
                        ws.push_error_notice(msg, cx);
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
                    Err(err) => ws.report_core_error(&err, cx),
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
                    Err(err) => ws.report_core_error(&err, cx),
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_lines)]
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
                        ws.editor.inline_blame = ws.prefs_store.snapshot().editor_inline_blame;
                        ws.editor.buffer_input.update(cx, |f, cx| {
                            f.load_code_document(content, cx);
                            f.set_code_readonly(false, cx);
                            if let Some(tab) = tab_buffer.filter(|tab| tab.text() == f.text()) {
                                f.restore_code_tab_buffer(tab, cx);
                            }
                            f.set_code_highlight(highlight_lines, cx);
                            f.set_code_markers(&gutter, cx);
                        });
                        if ws.editor.inline_blame {
                            ws.sync_inline_editor_blame(false, cx);
                        }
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
                        ws.report_core_error(&err, cx);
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
                        ws.code_editor_pane.update(cx, |_, cx| cx.notify());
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
                Err(err) => ws.report_core_error(&err, cx),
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
            Err(err) => self.report_core_error(&err, cx),
        }
    }

    // Compact dialog modal primitives (delegating to shared `components::modal`)
    pub(super) fn dialog_backdrop(
        card: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        crate::components::modal::modal_backdrop("op-modal-backdrop", cx)
            .child(card)
            .into_any_element()
    }

    pub(super) fn dialog_card(width: f32) -> gpui::Stateful<gpui::Div> {
        crate::components::modal::modal_card("op-modal-card", width)
    }

    pub(super) fn dialog_title(title: &str) -> gpui::Div {
        crate::components::modal::modal_title(title.to_string())
    }

    pub(super) fn dialog_field_label(label: &str) -> gpui::Div {
        crate::components::modal::modal_field_label(label.to_string())
    }

    pub(super) fn dialog_cancel_btn(
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        crate::components::modal::modal_cancel_button("op-modal-cancel", is_tr, cx)
    }

    pub(super) fn dialog_secondary_btn(
        id: impl Into<gpui::ElementId>,
        label: &str,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        crate::components::modal::modal_button(
            id,
            label.to_string(),
            crate::components::modal::ModalButtonStyle::Secondary,
            handler,
        )
    }

    pub(super) fn dialog_primary_btn(
        id: impl Into<gpui::ElementId>,
        label: &str,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        crate::components::modal::modal_button(
            id,
            label.to_string(),
            crate::components::modal::ModalButtonStyle::Primary,
            handler,
        )
    }

    pub(super) fn dialog_tiny_icon_btn(
        id: impl Into<gpui::ElementId>,
        glyph: &'static str,
        enabled: bool,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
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
            .when(enabled, |el| el.cursor_pointer().on_click(handler))
            .child(glyph)
    }
}
