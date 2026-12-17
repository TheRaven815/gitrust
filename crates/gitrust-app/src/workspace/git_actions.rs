//! Real local Git workflow actions, async background workers (`syntect`, `fetch`/`pull`/`push`,
//! `clone`, OS file watcher), drag-and-drop folder import, and Git modal dialogs for
//! [`CockpitWorkspace`].

#[cfg(feature = "gui")]
use std::collections::BTreeSet;
#[cfg(feature = "gui")]
use std::path::{Path, PathBuf};
#[cfg(feature = "gui")]
use std::sync::atomic::Ordering;
#[cfg(feature = "gui")]
use std::sync::{Arc, Mutex};
#[cfg(feature = "gui")]
use std::time::Duration;

#[cfg(feature = "gui")]
use gpui::{
    ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    AutoFetchInterval, AutoFetchScope, BlockApplyMode, CancellationToken, CheckoutDirtyStrategy,
    CloneOptions, CommitRequest, DEFAULT_HISTORY_PAGE_SIZE, FocusRefreshDecision, GitCommand,
    GitProgress, HistoryQuery, Locale, PullOutcome, PullStrategy, PushPlan, RepoFileWatcher,
    SyntaxHighlightConfig, active_locale, add_local_repo, add_to_gitignore,
    apply_working_tree_block, audit_registered_repos, checkout_branch,
    checkout_remote_branch_with_strategy, clone_repository, configured_remotes, create_branch,
    create_commit, create_tag, delete_branch, delete_remote_branch, delete_tag, discard_block,
    discard_hunk_with_snapshot, discard_paths, execute_push, fast_forward_branch_in_place,
    fetch_remote, highlight_computed_diff, init_repository, list_branches_and_tags,
    load_commit_detail, load_commit_file_diff, load_commit_history, load_working_diff,
    platform::{open_in_external_editor, open_in_terminal, reveal_in_file_manager},
    prepare_commit_preview, prepare_push_plan, pull_with_strategy, push_branch_in_place, push_tag,
    read_working_tree_status, recent_commit_messages, remove_registered_repo, rename_branch,
    repair_missing_repo, restore_working_tree_bytes, set_branch_upstream,
    split_remote_ref_with_remotes, stage_block, stage_hunk, stage_paths, undo_last_commit,
    unstage_block, unstage_hunk, unstage_paths, update_index_hunks,
};
#[cfg(any(feature = "gui", test))]
use gitrust_core::{CommitScope, StagingMode, StatusEntry, UnifiedSelection};

#[cfg(feature = "gui")]
use crate::components::overlays::{ActiveOverlay, BranchDialogMode, CommandId, RepoDialogMode};
#[cfg(feature = "gui")]
use crate::components::status_bar::{NoticeLevel, format_pull_summary};
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::{
    BranchEntry, CenterTab, ChangedFileEntry, CommitEntry, RefKind, RepoSummary, StashItem,
    SyncActivity, WorktreeItem,
};
#[cfg(feature = "gui")]
use crate::workspace::state::{AsyncRequestSeqs, accept_refresh_phase};

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    /// Returns the filesystem path of the active real Git repository (or active linked worktree
    /// context override when switched into a linked worktree via the Worktrees tab).
    pub(crate) fn active_real_repo_path(&self) -> Option<PathBuf> {
        if let Some((_, ref wt_path)) = self.worktrees.active_override {
            return (gitrust_core::wsl::is_wsl_repository_path(wt_path) || wt_path.exists())
                .then(|| wt_path.clone());
        }
        let repo = self.active_repo()?;
        if !repo.is_real_repo || repo.is_missing {
            return None;
        }
        let path = PathBuf::from(&repo.path);
        (gitrust_core::wsl::is_wsl_repository_path(&path) || path.exists()).then_some(path)
    }

    /// Saves the active worktree's commit box draft into [`CommitDraftStore`] so switching repos
    /// never loses typed commit messages.
    pub(crate) fn persist_active_commit_draft(&self, cx: &Context<Self>) {
        if let Some(wt_id) = self.active_repo().and_then(|r| r.worktree_id) {
            let draft = self.commit_composer.read(cx).to_draft(cx);
            self.draft_store.set(wt_id, draft);
        }
    }

    /// Restores the saved commit draft for the newly activated worktree.
    pub(crate) fn restore_active_commit_draft(&mut self, cx: &mut Context<Self>) {
        let draft = self
            .active_repo()
            .and_then(|r| r.worktree_id)
            .map_or_default(|id| self.draft_store.get(id));
        self.commit_composer
            .update(cx, |composer, cx| composer.restore_draft(draft, cx));
    }

    /// Reloads the registered repository list from SQLite and audits on-disk path health
    /// asynchronously off the UI thread.
    pub(crate) fn reload_registered_repos(
        &mut self,
        select_path: Option<&Path>,
        cx: &mut Context<Self>,
    ) {
        self.reload_registered_repos_then(select_path.map(Path::to_path_buf), |_, _| {}, cx);
    }

    pub(crate) fn reload_registered_repos_then<F>(
        &mut self,
        select_path: Option<PathBuf>,
        on_done: F,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce(&mut Self, &mut Context<Self>) + 'static,
    {
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.repo_list_reload);
        let registry = self.registry.clone();
        cx.spawn(async move |this, cx| {
            let audited_res = cx
                .background_executor()
                .spawn(async move { audit_registered_repos(&registry) })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.repo_list_reload != seq {
                    return;
                }
                let Ok(audited) = audited_res else {
                    return;
                };
                ws.repos = audited
                    .into_iter()
                    .map(|(rec, _)| RepoSummary::from_worktree_record(&rec))
                    .collect();
                if ws.repos.is_empty() {
                    ws.clear_active_repo_state(cx);
                    ws.reload_repo_groups(cx);
                    on_done(ws, cx);
                    cx.notify();
                    return;
                }
                if let Some(target) = select_path.as_deref() {
                    let target_str = target.to_string_lossy();
                    if let Some(pos) = ws
                        .repos
                        .iter()
                        .position(|r| r.path.eq_ignore_ascii_case(&target_str))
                    {
                        ws.active_repo_idx = pos;
                    }
                }
                if ws.active_repo_idx >= ws.repos.len() {
                    ws.active_repo_idx = 0;
                }
                let active_path = ws
                    .active_repo()
                    .map_or_else(String::new, |r| r.path.clone());
                ws.status_bar
                    .update(cx, |bar, cx| bar.set_worktree_path(active_path, cx));
                ws.reconfigure_auto_fetch_targets();
                ws.reload_repo_groups(cx);
                ws.refresh_active_repo(cx);
                ws.refresh_all_repo_summaries(cx);
                if !ws.startup_sync_started {
                    ws.startup_sync_started = true;
                    if ws.prefs_store.snapshot().fetch_all_on_startup {
                        ws.start_bulk_sync(
                            crate::workspace::model::BulkOp::Fetch,
                            crate::workspace::model::BulkScope::All,
                            true,
                            cx,
                        );
                    }
                }
                on_done(ws, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Resets all active-repository UI state and drops the OS file watcher / auto-fetch targets
    /// when the last registered repository is removed.
    pub(crate) fn clear_active_repo_state(&mut self, cx: &mut Context<Self>) {
        self.active_repo_idx = 0;
        self.file_watcher = None;
        self.watched_repo_path = None;
        self.reconfigure_auto_fetch_targets();
        self.refresh_generation = self.refresh_generation.wrapping_add(1);
        self.worktrees.metrics_cancel.cancel();
        self.worktrees.metrics_cancel = CancellationToken::new();
        self.refresh_in_flight = false;
        self.refresh_pending = false;
        self.async_seqs.invalidate_repo_scoped();
        self.branches.clear();
        self.sidebar.bump_branches_rev();
        self.remotes.clear();
        self.can_publish_to_github = false;
        self.commit_composer.update(
            cx,
            crate::components::commit_composer::CommitComposerView::clear_repo_context,
        );
        self.active_head_oid = None;
        self.in_progress_op = None;
        self.active_conflict_path = None;
        self.active_conflict = None;
        self.active_conflict_blocks.clear();
        self.active_conflict_panes = (
            gpui::SharedString::default(),
            gpui::SharedString::default(),
            gpui::SharedString::default(),
        );
        self.history.commits.clear();
        self.history.selected_commit_indices.clear();
        self.history.multi_commit_summary = None;
        self.history.search_debounce_task = None;
        self.history.log_list_state.selected_index = None;
        self.changes.working_files.clear();
        self.changes.status_entries.clear();
        self.changes.bump_status_rev();
        self.worktrees.items.clear();
        self.worktrees.active_override = None;
        self.real_stashes.clear();
        self.detailed_stashes.clear();
        self.shelves.clear();
        self.selected_stash_preview = None;
        self.selected_stash_file = None;
        self.selected_shelf_id = None;
        self.selected_shelf_files.clear();
        self.active_working_diff = None;
        self.active_commit_diff = None;
        self.diff_fullscreen = false;
        self.active_stash_diff = None;
        self.active_diff_highlight = None;
        self.active_github_remote = None;
        self.active_github_repo_info = None;
        self.pull_requests.clear();
        self.selected_pr_number = None;
        self.active_pr_detail = None;
        self.ci_by_ref.clear();
        self.file_history_path = None;
        self.file_history_commits.clear();
        self.file_blame_lines.clear();
        self.compare_summary = None;
        self.compare_selected_file = None;
        self.compare_file_diff = None;
        self.submodules.clear();
        self.project_tree_generation = self.project_tree_generation.wrapping_add(1);
        self.project_files.clear();
        self.project_dirs.clear();
        self.project_loading.clear();
        self.project_expanded.clear();
        self.project_root_failed = None;
        self.project_search_results.clear();
        self.project_status.clear();
        self.editor.tabs.clear();
        self.editor.tab_buffers.clear();
        self.editor.file_path = None;
        self.editor.dirty = false;
        self.status_bar
            .update(cx, |bar, cx| bar.set_worktree_path("", cx));
    }

    /// Coalesced refresh used by OS file-watcher ticks and focus-return checks so background
    /// bursts never cancel an already running snapshot before it renders.
    pub(crate) fn refresh_active_repo_coalesced(&mut self, cx: &mut Context<Self>) {
        if self.refresh_in_flight {
            self.refresh_pending = true;
            return;
        }
        self.refresh_active_repo(cx);
    }

    /// Asynchronously refreshes status, branches & tags, worktrees, stashes, paginated commit
    /// history, recent commit messages, and active diff on the background thread pool so zero
    /// `git.exe` subprocesses ever block the UI message loop (e.g. during window drag/focus).
    #[allow(clippy::too_many_lines)]
    pub(crate) fn refresh_active_repo(&mut self, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            self.can_publish_to_github = false;
            self.refresh_in_flight = false;
            self.refresh_pending = false;
            return;
        };

        if self.watched_repo_path.as_deref() != Some(repo_path.as_path()) {
            self.can_publish_to_github = false;
        }
        self.ensure_file_watcher(&repo_path);
        self.refresh_generation = self.refresh_generation.wrapping_add(1);
        self.worktrees.metrics_cancel.cancel();
        self.worktrees.metrics_cancel = CancellationToken::new();
        let worktree_metrics_cancel = self.worktrees.metrics_cancel.clone();
        self.refresh_in_flight = true;
        self.refresh_pending = false;
        let generation = self.refresh_generation;
        let search_raw = self.history.search_input.read(cx).text().to_string();
        let history_scope = self.history.scope.clone();
        let locale = active_locale();
        let persisted_favs: BTreeSet<String> = self
            .active_repo()
            .and_then(|r| {
                self.prefs_store
                    .snapshot()
                    .favorite_refs
                    .get(&r.path)
                    .cloned()
            })
            .unwrap_or_default()
            .into_iter()
            .collect();
        let favs: BTreeSet<String> = if persisted_favs.is_empty() {
            self.branches
                .iter()
                .filter(|b| b.favorite)
                .map(|b| b.name.clone())
                .collect()
        } else {
            persisted_favs
        };
        let target_path = repo_path.clone();
        let target_path_extra = repo_path.clone();
        let registry = self.registry.clone();
        let registry_target = self
            .active_repo()
            .and_then(RepoSummary::target)
            .filter(|target| target.path == repo_path);

        cx.spawn(async move |this, cx| {
            // Phase 1 (fast): status, branches/tags, commit history & HEAD detail so the UI
            // populates immediately without waiting for slower `git lfs` / submodule probes.
            let core_snapshot = cx
                .background_executor()
                .spawn(async move {
                    let mut query = HistoryQuery::parse_search_bar(&search_raw);
                    query.scope = history_scope;
                    query.limit = DEFAULT_HISTORY_PAGE_SIZE;
                    query.skip = 0;

                    std::thread::scope(|scope| {
                        let status_handle = scope.spawn(|| {
                            let status = read_working_tree_status(&target_path);
                            if let (Some(target), Ok(status)) = (registry_target, &status) {
                                let captured = gitrust_core::current_unix_secs();
                                let _ = registry.update_target_sync_cache(
                                    &target,
                                    status.branch.clone(),
                                    status.upstream.clone(),
                                    status.counts,
                                    captured,
                                );
                                if let Some(branch) = status.branch.as_deref()
                                    && status.upstream.is_some()
                                    && let Ok(Some(comparison)) =
                                        gitrust_core::remote_sync::read_upstream_comparison(
                                            &target_path,
                                            branch,
                                            status.counts,
                                            captured,
                                        )
                                {
                                    let _ = registry.update_comparison(&target, comparison);
                                }
                            }
                            status
                        });
                        let refs_handle = scope.spawn(|| list_branches_and_tags(&target_path));
                        let recent_handle = scope
                            .spawn(|| recent_commit_messages(&target_path, 15).unwrap_or_default());
                        let history = load_commit_history(&target_path, &query);
                        let first_detail = history
                            .as_ref()
                            .ok()
                            .and_then(|p| p.commits.first())
                            .and_then(|c| load_commit_detail(&target_path, &c.sha).ok());

                        let status = status_handle.join().unwrap_or_else(|_| {
                            Err(gitrust_core::CoreError::invalid_input(
                                "status refresh worker panicked",
                            ))
                        });
                        let refs = refs_handle.join().unwrap_or_else(|_| {
                            Err(gitrust_core::CoreError::invalid_input(
                                "refs refresh worker panicked",
                            ))
                        });
                        let recent = recent_handle.join().unwrap_or_default();
                        (status, refs, recent, history, first_detail)
                    })
                })
                .await;

            let still_current = this
                .update(cx, |ws, cx| {
                    let active_matches =
                        ws.active_real_repo_path().as_deref() == Some(repo_path.as_path());
                    if !accept_refresh_phase(
                        ws.refresh_generation,
                        generation,
                        active_matches,
                        &mut ws.refresh_in_flight,
                        &mut ws.refresh_pending,
                    ) {
                        return false;
                    }

                    let (status_res, refs_res, recent, history_res, first_detail) = core_snapshot;
                    let mut first_error: Option<gitrust_core::CoreError> = None;

                    match status_res {
                        Ok(status) => {
                            let prev_paths: BTreeSet<String> = ws
                                .changes
                                .status_entries
                                .iter()
                                .map(|e| e.path.clone())
                                .collect();
                            if ws.changes.status_entries.is_empty()
                                && ws.changes.unified_selection.is_empty()
                            {
                                ws.changes.unified_selection =
                                    UnifiedSelection::select_all_from(&status.entries);
                            } else {
                                ws.changes
                                    .unified_selection
                                    .reconcile(&status.entries, &prev_paths);
                            }

                            ws.changes.working_files = status
                                .entries
                                .iter()
                                .map(ChangedFileEntry::from_status_entry)
                                .collect();
                            ws.changes.status_entries = status.entries;
                            ws.changes.bump_status_rev();
                            ws.changes.bump_selection_rev();
                            if !ws.project_dirs.is_empty() {
                                ws.project_status = ws
                                    .changes
                                    .status_entries
                                    .iter()
                                    .map(|entry| (entry.path.clone(), entry.primary_status()))
                                    .collect();
                            }
                            ws.active_head_oid = status.head_oid;
                            let head_ref = ws.active_head_oid.clone();
                            ws.commit_composer.update(cx, |composer, cx| {
                                composer.set_head_oid(head_ref.as_deref(), cx);
                            });

                            if let Some(repo) = ws.repos.get_mut(ws.active_repo_idx) {
                                if let Some(b) = status.branch.clone() {
                                    repo.active_branch = b;
                                } else if status.is_detached {
                                    repo.active_branch = "HEAD (detached)".to_string();
                                }
                                repo.upstream.clone_from(&status.upstream);
                                repo.ahead = status.counts.ahead;
                                repo.behind = status.counts.behind;
                                repo.dirty_count = ws.changes.working_files.len();
                            }

                            if ws.changes.selected_change_idx >= ws.changes.working_files.len() {
                                ws.changes.selected_change_idx = 0;
                            }
                        }
                        Err(err) => {
                            first_error.get_or_insert(err);
                        }
                    }

                    match refs_res {
                        Ok(refs) => {
                            let mut list = Vec::new();
                            for b in refs.local_branches {
                                list.push(BranchEntry {
                                    favorite: favs.contains(&b.name),
                                    kind: if b.is_head {
                                        RefKind::Head
                                    } else {
                                        RefKind::Local
                                    },
                                    name: b.name,
                                    ahead: b.ahead,
                                    behind: b.behind,
                                    upstream: b.upstream,
                                    upstream_gone: b.upstream_gone,
                                    worktree_path: b.worktree_path,
                                });
                            }
                            for b in refs.remote_branches {
                                list.push(BranchEntry {
                                    favorite: favs.contains(&b.name),
                                    kind: RefKind::Remote,
                                    name: b.name,
                                    ahead: 0,
                                    behind: 0,
                                    upstream: None,
                                    upstream_gone: false,
                                    worktree_path: None,
                                });
                            }
                            for t in refs.tags {
                                list.push(BranchEntry {
                                    favorite: favs.contains(&t.name),
                                    kind: RefKind::Tag,
                                    name: t.name,
                                    ahead: 0,
                                    behind: 0,
                                    upstream: None,
                                    upstream_gone: false,
                                    worktree_path: None,
                                });
                            }
                            ws.branches = list;
                            ws.sidebar.bump_branches_rev();
                        }
                        Err(err) => {
                            first_error.get_or_insert(err);
                        }
                    }

                    ws.commit_composer.update(cx, |composer, cx| {
                        composer.set_recent_messages(recent, cx);
                    });

                    match history_res {
                        Ok(page) => {
                            let mut mapped: Vec<CommitEntry> = page
                                .commits
                                .iter()
                                .zip(page.graph_rows)
                                .map(|(rec, graph)| CommitEntry::from_core(rec, graph, locale))
                                .collect();
                            if let (Some(first), Some(detail)) = (mapped.first_mut(), first_detail)
                            {
                                first.body = detail.body;
                                first.containing_branches = detail.containing_branches;
                                first.containing_tags = detail.containing_tags;
                                first.changed_files = detail
                                    .changed_files
                                    .iter()
                                    .map(ChangedFileEntry::from_commit_file)
                                    .collect();
                                first.parent_diffs = detail
                                    .parent_diffs
                                    .iter()
                                    .map(|(p, files)| {
                                        (
                                            p.clone(),
                                            files
                                                .iter()
                                                .map(ChangedFileEntry::from_commit_file)
                                                .collect(),
                                        )
                                    })
                                    .collect();
                            }
                            ws.history.commits = mapped;
                            ws.history.commit_records = Arc::new(page.commits);
                            ws.history.log_list_state.selected_index =
                                if ws.history.commits.is_empty() {
                                    None
                                } else {
                                    Some(0)
                                };
                            ws.history.has_more = page.has_more;
                            ws.history.next_skip = page.next_skip;
                        }
                        Err(err) => {
                            first_error.get_or_insert(err);
                            ws.history.commits.clear();
                            ws.history.commit_records = Arc::new(Vec::new());
                            ws.history.log_list_state.selected_index = None;
                            ws.history.has_more = false;
                            ws.history.next_skip = 0;
                        }
                    }

                    if let Some(err) = first_error {
                        ws.report_core_error(&err, cx);
                    }

                    if !ws.initial_repo_loaded {
                        ws.initial_repo_loaded = true;
                        let _ = ws.focus_guard.check_on_focus(&repo_path);
                        if ws.history.commits.is_empty() && !ws.changes.working_files.is_empty() {
                            ws.sidebar.tab = crate::workspace::model::SidebarTab::Changes;
                            ws.center_tab = CenterTab::Changes;
                        }
                    }

                    match ws.center_tab {
                        CenterTab::Changes => ws.reload_active_diff(false, cx),
                        CenterTab::CommitDiff => {
                            ws.active_working_diff = None;
                            ws.reload_active_diff(true, cx);
                        }
                        _ => {
                            ws.active_working_diff = None;
                        }
                    }
                    cx.notify();
                    true
                })
                .unwrap_or(false);

            if !still_current {
                return;
            }

            // Phase 2 (secondary): worktrees, stashes, shelves, remotes, LFS & submodules.
            let extra_snapshot = cx
                .background_executor()
                .spawn(async move {
                    std::thread::scope(|scope| {
                        let stashes_handle =
                            scope.spawn(|| Self::load_real_stashes(&target_path_extra));
                        let repo_snap = Self::collect_repo_snapshot(
                            &target_path_extra,
                            &worktree_metrics_cancel,
                        );
                        let stashes = stashes_handle.join().unwrap_or_default();
                        (stashes, repo_snap)
                    })
                })
                .await;

            let _ = this.update(cx, |ws, cx| {
                let active_matches =
                    ws.active_real_repo_path().as_deref() == Some(repo_path.as_path());
                if !accept_refresh_phase(
                    ws.refresh_generation,
                    generation,
                    active_matches,
                    &mut ws.refresh_in_flight,
                    &mut ws.refresh_pending,
                ) {
                    return;
                }
                let (stashes, repo_snap) = extra_snapshot;
                ws.worktrees.items = repo_snap
                    .detailed_worktrees
                    .iter()
                    .map(|worktree| WorktreeItem {
                        path: worktree.path.to_string_lossy().into_owned(),
                        branch: worktree.branch.clone(),
                        head_sha: worktree.head_sha.chars().take(7).collect(),
                        is_main: worktree.is_main,
                        is_bare: worktree.is_bare,
                    })
                    .collect();
                ws.real_stashes = stashes;
                ws.apply_repo_snapshot(repo_snap, cx);
                ws.refresh_in_flight = false;
                let run_again = ws.refresh_pending;
                ws.refresh_pending = false;
                cx.notify();
                if run_again {
                    ws.refresh_active_repo(cx);
                }
            });
        })
        .detach();
    }

    fn load_real_stashes(repo_path: &Path) -> Vec<StashItem> {
        let Ok(out) = GitCommand::new(Some(repo_path))
            .args(["stash", "list", "--format=%gd\t%gs"])
            .run_checked()
        else {
            return Vec::new();
        };
        out.stdout_lossy()
            .lines()
            .filter_map(|line| {
                let (reference, msg) = line.split_once('\t')?;
                Some(StashItem {
                    reference: reference.trim().to_string(),
                    message: msg.trim().to_string(),
                })
            })
            .collect()
    }

    /// Returns `true` when any serialized repository write or progress-tracked sync operation is
    /// currently executing.
    pub(crate) fn is_repo_write_busy(&self) -> bool {
        self.write_in_flight || self.active_cancel.is_some()
    }

    pub(crate) fn warn_repo_write_busy(&self, cx: &mut Context<Self>) {
        let msg = if active_locale() == Locale::Tr {
            "Başka bir Git yazma/eşitleme işlemi devam ediyor — lütfen tamamlanmasını bekleyin."
        } else {
            "Another Git write or sync operation is already in progress — please wait."
        };
        self.status_bar
            .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Warning, msg, cx));
    }

    /// Runs a mutating repository operation on a background thread with `write_in_flight`
    /// serialization so the GPUI main thread never blocks on Git CLI, hooks, or disk I/O.
    pub(crate) fn spawn_repo_write<T, F, C>(
        &mut self,
        status_label: impl Into<String>,
        work: F,
        on_done: C,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
        C: FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    {
        if self.is_repo_write_busy() {
            self.warn_repo_write_busy(cx);
            return;
        }
        self.write_in_flight = true;
        let label = status_label.into();
        if !label.is_empty() {
            self.status_bar
                .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Info, label, cx));
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work() }).await;
            let _ = this.update(cx, |ws, cx| {
                ws.write_in_flight = false;
                on_done(ws, result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the Smart Push confirmation dialog asynchronously by preparing `PushPlan` off the UI
    /// thread (usable from both buttons and Commit & Push without requiring `&mut Window`).
    pub(crate) fn open_smart_push_dialog(
        &mut self,
        up_to_commit: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.prepare_push(up_to_commit, false, cx);
    }

    /// One-click Push: pushes straight away when the plan is an ordinary fast-forward to the
    /// branch's own upstream (or publishes a new branch), and only falls back to the Smart Push
    /// review dialog for unusual targets.
    pub(crate) fn quick_push(&mut self, cx: &mut Context<Self>) {
        self.prepare_push(None, true, cx);
    }

    fn prepare_push(&mut self, up_to_commit: Option<String>, direct: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.active_real_repo_path() else {
            self.status_bar.update(cx, |bar, cx| {
                bar.push_notice(
                    NoticeLevel::Info,
                    "Smart Push ready (add a local Git repo first)",
                    cx,
                );
            });
            return;
        };
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.smart_push);
        let repo_for_check = repo.clone();
        let up_to_for_bg = up_to_commit.clone();
        cx.spawn(async move |this, cx| {
            let plan_res = cx
                .background_executor()
                .spawn(async move { prepare_push_plan(&repo, up_to_for_bg.as_deref()) })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.smart_push != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                let tr = active_locale() == Locale::Tr;
                match plan_res {
                    Ok(plan) if direct && plan.behind_remote > 0 => {
                        ws.push_warn_notice(
                            if tr {
                                "Uzak dalda yeni commit'ler var. Önce Pull yapın."
                            } else {
                                "The remote branch has new commits. Pull first."
                            },
                            cx,
                        );
                    }
                    Ok(plan)
                        if direct
                            && plan.outgoing_commits.is_empty()
                            && !plan.is_new_remote_branch =>
                    {
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Info,
                                if tr {
                                    "Push edilecek commit yok"
                                } else {
                                    "Nothing to push"
                                },
                                cx,
                            );
                        });
                    }
                    Ok(plan) if direct && !plan.push_remote_differs_from_pull => {
                        ws.start_async_push(Some(repo_for_check), plan, false, None, cx);
                    }
                    Ok(plan) => {
                        let needs_lease = plan.behind_remote > 0;
                        ws.overlay = Some(ActiveOverlay::SmartPushDialog {
                            repo_path: repo_for_check,
                            plan,
                            force_with_lease: needs_lease,
                            up_to_commit,
                        });
                    }
                    Err(err) => ws.report_core_error(&err, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Loads or appends a 200-commit page of history asynchronously on a background thread.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn reload_commit_history(&mut self, append: bool, cx: &mut Context<Self>) {
        if !append {
            self.history.search_debounce_task = None;
        }
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let search_raw = self.history.search_input.read(cx).text().to_string();
        let mut query = HistoryQuery::parse_search_bar(&search_raw);
        query.scope = self.history.scope.clone();
        query.limit = DEFAULT_HISTORY_PAGE_SIZE;
        query.skip = if append { self.history.next_skip } else { 0 };

        self.history.load_seq = self.history.load_seq.wrapping_add(1);
        let seq = self.history.load_seq;
        let repo_for_bg = repo_path.clone();
        let locale = active_locale();
        let existing_records = if append {
            Some(Arc::clone(&self.history.commit_records))
        } else {
            None
        };

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let (new_commits, has_more, next_skip) =
                        gitrust_core::load_commit_history_raw(&repo_for_bg, &query)?;
                    let first_detail = if append {
                        None
                    } else {
                        new_commits
                            .first()
                            .and_then(|c| load_commit_detail(&repo_for_bg, &c.sha).ok())
                    };
                    if let Some(existing) = existing_records {
                        let existing_len = existing.len();
                        let full_graph = gitrust_core::compute_commit_graph_iter(
                            existing.iter().chain(&new_commits),
                        );
                        let mut full_graph_iter = full_graph.into_iter();
                        let existing_graphs: Vec<gitrust_core::GraphRowLayout> =
                            full_graph_iter.by_ref().take(existing_len).collect();
                        let appended: Vec<CommitEntry> = new_commits
                            .iter()
                            .zip(full_graph_iter)
                            .map(|(rec, graph)| CommitEntry::from_core(rec, graph, locale))
                            .collect();
                        drop(existing);
                        Ok::<_, gitrust_core::CoreError>((
                            new_commits,
                            existing_graphs,
                            appended,
                            first_detail,
                            has_more,
                            next_skip,
                        ))
                    } else {
                        let graph_rows = gitrust_core::compute_commit_graph(&new_commits);
                        let mapped: Vec<CommitEntry> = new_commits
                            .iter()
                            .zip(graph_rows)
                            .map(|(rec, graph)| CommitEntry::from_core(rec, graph, locale))
                            .collect();
                        Ok::<_, gitrust_core::CoreError>((
                            new_commits,
                            Vec::new(),
                            mapped,
                            first_detail,
                            has_more,
                            next_skip,
                        ))
                    }
                })
                .await;

            let _ = this.update(cx, |ws, cx| {
                if ws.history.load_seq != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_path.as_path())
                {
                    return;
                }
                match res {
                    Ok((
                        new_commits,
                        existing_graphs,
                        mut mapped,
                        first_detail,
                        has_more,
                        next_skip,
                    )) => {
                        if let Some(detail) = first_detail
                            && let Some(first) = mapped.first_mut()
                        {
                            first.body = detail.body;
                            first.containing_branches = detail.containing_branches;
                            first.containing_tags = detail.containing_tags;
                            first.changed_files = detail
                                .changed_files
                                .iter()
                                .map(ChangedFileEntry::from_commit_file)
                                .collect();
                            first.parent_diffs = detail
                                .parent_diffs
                                .iter()
                                .map(|(p, files)| {
                                    (
                                        p.clone(),
                                        files
                                            .iter()
                                            .map(ChangedFileEntry::from_commit_file)
                                            .collect(),
                                    )
                                })
                                .collect();
                        }

                        if append {
                            Arc::make_mut(&mut ws.history.commit_records).extend(new_commits);
                            // Rebind existing commits to their continuous graph rows computed off-thread.
                            for (commit, graph) in
                                ws.history.commits.iter_mut().zip(existing_graphs)
                            {
                                commit.lane = graph.lane;
                                commit.graph = Some(graph);
                            }
                            ws.history.commits.extend(mapped);
                        } else {
                            ws.history.commit_records = Arc::new(new_commits);
                            ws.history.commits = mapped;
                            ws.history.log_list_state.selected_index =
                                (!ws.history.commits.is_empty()).then_some(0);
                        }
                        ws.history.has_more = has_more;
                        ws.history.next_skip = next_skip;
                    }
                    Err(_) if !append => {
                        ws.history.commits.clear();
                        ws.history.commit_records = Arc::new(Vec::new());
                        ws.history.log_list_state.selected_index = None;
                        ws.history.has_more = false;
                        ws.history.next_skip = 0;
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn select_commit_row(&mut self, idx: usize, sha: &str, cx: &mut Context<Self>) {
        self.history
            .log_list_state
            .select(idx, self.history.commits.len());
        self.history.selected_commit_file_idx = 0;
        self.history.selected_commit_parent_idx = None;
        self.load_commit_detail_into_slot(idx, sha, cx);
        cx.notify();
    }

    fn load_commit_detail_into_slot(&mut self, idx: usize, sha: &str, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        self.history.detail_seq = self.history.detail_seq.wrapping_add(1);
        let seq = self.history.detail_seq;
        let sha_owned = sha.to_string();
        let repo_for_bg = repo_path.clone();

        cx.spawn(async move |this, cx| {
            let detail_opt = cx
                .background_executor()
                .spawn(async move { load_commit_detail(&repo_for_bg, &sha_owned).ok() })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.history.detail_seq != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_path.as_path())
                {
                    return;
                }
                if let Some(detail) = detail_opt
                    && let Some(commit) = ws.history.commits.get_mut(idx)
                    && commit.sha == detail.sha
                {
                    commit.body = detail.body;
                    commit.containing_branches = detail.containing_branches;
                    commit.containing_tags = detail.containing_tags;
                    commit.changed_files = detail
                        .changed_files
                        .iter()
                        .map(ChangedFileEntry::from_commit_file)
                        .collect();
                    commit.parent_diffs = detail
                        .parent_diffs
                        .iter()
                        .map(|(p, files)| {
                            (
                                p.clone(),
                                files
                                    .iter()
                                    .map(ChangedFileEntry::from_commit_file)
                                    .collect(),
                            )
                        })
                        .collect();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_commit_file_diff(
        &mut self,
        file_idx: usize,
        _focus_full_tab: bool,
        cx: &mut Context<Self>,
    ) {
        self.history.selected_commit_file_idx = file_idx;
        self.center_tab = CenterTab::CommitDiff;
        self.reload_active_diff(true, cx);
    }

    pub(crate) fn step_commit_diff_file(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.selected_commit().map_or(0, |c| c.changed_files.len());
        if len == 0 {
            return;
        }
        let next = (self.history.selected_commit_file_idx as isize + delta)
            .clamp(0, (len - 1) as isize) as usize;
        self.history.selected_commit_file_idx = next;
        self.reload_active_diff(true, cx);
    }

    pub(crate) fn select_working_change(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.select_working_change_side(idx, None, cx);
    }

    /// Selects a working-tree file and optionally forces viewing its Staged (`Some(true)`) or
    /// Unstaged (`Some(false)`) diff side (clearing any previous multi-hunk selection).
    pub(crate) fn select_working_change_side(
        &mut self,
        idx: usize,
        staged_override: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        self.changes.selected_change_idx = idx;
        self.changes.selected_hunks.clear();
        self.center_tab = CenterTab::Changes;
        if let Some(file) = self.changes.working_files.get(idx) {
            self.viewing_staged_diff = match staged_override {
                Some(true) if file.staged => true,
                Some(false) if file.unstaged => false,
                _ => file.staged && !file.unstaged,
            };
        }
        self.reload_active_diff(false, cx);
    }

    pub(crate) fn guard_diff_patch_options(&mut self, cx: &mut Context<Self>) -> bool {
        if self.diff_options.ignore_whitespace {
            let msg = if active_locale() == Locale::Tr {
                "Boşlukları yoksay (-w) açıkken hunk/blok işlemi devre dışı — önce boşlukları gösterin."
            } else {
                "Ignore whitespace (-w) is active — disable it before staging, committing, or discarding hunks/blocks."
            };
            self.status_bar
                .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Warning, msg, cx));
            return false;
        }
        if self.diff_options.full_context {
            let msg = if active_locale() == Locale::Tr {
                "Tam Bağlam (Full Ctx) açıkken hunk/blok işlemi devre dışı — doğru hunk eşleşmesi için Tam Bağlam'ı kapatın."
            } else {
                "Full Context mode is active — disable Full Ctx before staging, committing, or discarding hunks/blocks."
            };
            self.status_bar
                .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Warning, msg, cx));
            return false;
        }
        true
    }

    pub(crate) fn apply_selected_hunks(&mut self, stage: bool, cx: &mut Context<Self>) {
        if !self.guard_diff_patch_options(cx) {
            return;
        }
        let (Some(repo_path), Some(diff)) = (
            self.active_real_repo_path(),
            self.active_working_diff.clone(),
        ) else {
            return;
        };
        let hunk_indices: Vec<usize> = self.changes.selected_hunks.iter().copied().collect();
        if hunk_indices.is_empty() {
            return;
        }
        let path = diff.path;
        let expected_head = self.active_head_oid.clone();
        let expected_fp = Some(diff.raw_diff_fingerprint);
        let label = if stage {
            format!("Staging {} hunk(s) in {path}...", hunk_indices.len())
        } else {
            format!("Unstaging {} hunk(s) in {path}...", hunk_indices.len())
        };
        self.spawn_repo_write(
            label,
            move || {
                update_index_hunks(
                    &repo_path,
                    &path,
                    &hunk_indices,
                    stage,
                    expected_head.as_deref(),
                    expected_fp,
                )
            },
            |ws, res, cx| {
                if res.is_ok() {
                    ws.changes.selected_hunks.clear();
                }
                ws.report_core_result(res, None, cx);
                ws.refresh_active_repo(cx);
            },
            cx,
        );
    }

    /// Loads diff asynchronously on the background executor (never blocking the UI message loop).
    /// Standard diffs (`<= 1,500` rows) arrive with `syntect` syntax highlighting in a single UI
    /// update (zero pop-in), while huge diffs render immediately and stream colors afterward.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn reload_active_diff(&mut self, is_commit_diff: bool, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let diff_options = self.diff_options;
        let dark_mode = active_palette().resolved.is_dark();

        let job = if is_commit_diff {
            let Some(commit) = self.selected_commit().cloned() else {
                self.diff_load_seq = self.diff_load_seq.wrapping_add(1);
                self.active_commit_diff = None;
                self.active_diff_highlight = None;
                cx.notify();
                return;
            };
            let parent_idx = self
                .history
                .selected_commit_parent_idx
                .filter(|&i| i < commit.parent_diffs.len());
            let (parent_sha, files_slice) = match parent_idx {
                Some(i) => (
                    Some(commit.parent_diffs[i].0.clone()),
                    commit.parent_diffs[i].1.as_slice(),
                ),
                None => (None, commit.changed_files.as_slice()),
            };
            let Some(file) = files_slice.get(self.history.selected_commit_file_idx) else {
                self.diff_load_seq = self.diff_load_seq.wrapping_add(1);
                self.active_commit_diff = None;
                self.active_diff_highlight = None;
                cx.notify();
                return;
            };
            let sha = commit.sha;
            let path = file.path.clone();
            Ok((sha, parent_sha, path))
        } else {
            let Some(file) = self
                .changes
                .working_files
                .get(self.changes.selected_change_idx)
                .cloned()
            else {
                self.diff_load_seq = self.diff_load_seq.wrapping_add(1);
                self.active_working_diff = None;
                self.active_diff_highlight = None;
                cx.notify();
                return;
            };
            Err((file.path, file.status.to_core(), self.viewing_staged_diff))
        };

        self.diff_load_seq = self.diff_load_seq.wrapping_add(1);
        let load_seq = self.diff_load_seq;
        let repo_for_check = repo_path.clone();

        cx.spawn(async move |this, cx| {
            const INLINE_HIGHLIGHT_ROW_LIMIT: usize = 1_500;
            let computed = cx
                .background_executor()
                .spawn(async move {
                    let diff = match job {
                        Ok((sha, Some(parent_sha), path)) => {
                            gitrust_core::load_commit_file_diff_against_parent(
                                &repo_path,
                                &parent_sha,
                                &sha,
                                &path,
                                diff_options,
                            )
                            .ok()
                        }
                        Ok((sha, None, path)) => {
                            load_commit_file_diff(&repo_path, &sha, &path, diff_options).ok()
                        }
                        Err((path, status, staged)) => {
                            load_working_diff(&repo_path, &path, status, staged, diff_options).ok()
                        }
                    }?;

                    let inline_hl = (!diff.is_binary
                        && diff.split_rows.len() <= INLINE_HIGHLIGHT_ROW_LIMIT)
                        .then(|| {
                            highlight_computed_diff(
                                &diff,
                                dark_mode,
                                SyntaxHighlightConfig::default(),
                            )
                        });
                    Some((diff, inline_hl))
                })
                .await;

            let Some((diff, inline_hl)) = computed else {
                let _ = this.update(cx, |ws, cx| {
                    if ws.diff_load_seq != load_seq
                        || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                    {
                        return;
                    }
                    if is_commit_diff {
                        ws.active_commit_diff = None;
                    } else {
                        ws.active_working_diff = None;
                    }
                    ws.active_diff_highlight = None;
                    ws.diff_list_state.selected_index = None;
                    ws.diff_selection_anchor = None;
                    ws.diff_selection_end = None;
                    ws.diff_scroll_x = 0.0;
                    cx.notify();
                });
                return;
            };

            let need_deferred_hl = inline_hl.is_none() && !diff.is_binary;
            let diff_for_hl = need_deferred_hl.then(|| diff.clone());
            let mut applied = false;
            let updated = this.update(cx, |ws, cx| {
                if ws.diff_load_seq != load_seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                applied = true;
                if is_commit_diff {
                    ws.active_commit_diff = Some(diff);
                } else {
                    ws.active_working_diff = Some(diff);
                }
                ws.active_diff_highlight = inline_hl;
                ws.diff_list_state.selected_index = Some(0);
                ws.diff_selection_anchor = None;
                ws.diff_selection_end = None;
                ws.diff_scroll_x = 0.0;
                cx.notify();
            });
            if updated.is_err() || !applied {
                return;
            }

            let Some(diff_for_hl) = diff_for_hl else {
                return;
            };
            let hl = cx
                .background_executor()
                .spawn(async move {
                    highlight_computed_diff(
                        &diff_for_hl,
                        dark_mode,
                        SyntaxHighlightConfig::default(),
                    )
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if ws.diff_load_seq != load_seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    return;
                }
                ws.active_diff_highlight = Some(hl);
                cx.notify();
            });
        })
        .detach();
    }

    /// Toggles a file checkbox in Unified View (pure UI state, never jumps!) or Classic View
    /// (stages/unstages directly in `.git/index`).
    pub(crate) fn toggle_file_check(&mut self, path: &str, cx: &mut Context<Self>) {
        match self.changes.staging_mode {
            StagingMode::Unified => {
                self.changes.unified_selection.toggle_file(path);
                self.changes.bump_selection_rev();
                cx.notify();
            }
            StagingMode::Classic => {
                let Some(repo_path) = self.active_real_repo_path() else {
                    return;
                };
                let is_fully_staged = self
                    .changes
                    .working_files
                    .iter()
                    .find(|f| f.path == path)
                    .is_some_and(|f| f.staged && !f.unstaged);
                let path_owned = path.to_string();
                let label = if is_fully_staged {
                    format!("Unstaging {path_owned}...")
                } else {
                    format!("Staging {path_owned}...")
                };
                let repo_for_check = repo_path.clone();
                self.spawn_repo_write(
                    label,
                    move || {
                        if is_fully_staged {
                            unstage_paths(&repo_path, &[path_owned])
                        } else {
                            stage_paths(&repo_path, &[path_owned])
                        }
                    },
                    move |ws, res, cx| {
                        ws.report_core_result(res, None, cx);
                        if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                            ws.refresh_active_repo(cx);
                        }
                    },
                    cx,
                );
            }
        }
    }

    pub(crate) fn toggle_directory_check(
        &mut self,
        dir_prefix: &str,
        classic_section_staged: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        match self.changes.staging_mode {
            StagingMode::Unified => {
                self.changes
                    .unified_selection
                    .toggle_directory(dir_prefix, &self.changes.status_entries);
                self.changes.bump_selection_rev();
                cx.notify();
            }
            StagingMode::Classic => {
                let Some(repo_path) = self.active_real_repo_path() else {
                    return;
                };
                let Some(plan) = plan_classic_directory_toggle(
                    &self.changes.status_entries,
                    dir_prefix,
                    classic_section_staged,
                ) else {
                    return;
                };
                let (should_unstage, paths) = match plan {
                    ClassicDirectoryTogglePlan::Unstage(paths) => (true, paths),
                    ClassicDirectoryTogglePlan::Stage(paths) => (false, paths),
                };
                let label = if should_unstage {
                    format!("Unstaging {dir_prefix}/...")
                } else {
                    format!("Staging {dir_prefix}/...")
                };
                let repo_for_check = repo_path.clone();
                self.spawn_repo_write(
                    label,
                    move || {
                        if should_unstage {
                            unstage_paths(&repo_path, &paths)
                        } else {
                            stage_paths(&repo_path, &paths)
                        }
                    },
                    move |ws, res, cx| {
                        ws.report_core_result(res, None, cx);
                        if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                            ws.refresh_active_repo(cx);
                        }
                    },
                    cx,
                );
            }
        }
    }

    pub(crate) fn request_discard_hunk_confirm(
        &mut self,
        hunk_index: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.guard_diff_patch_options(cx) {
            return;
        }
        let Some(diff) = self.active_working_diff.clone() else {
            return;
        };
        let locale = active_locale();
        let path = diff.path;
        let expected_diff_fingerprint = diff.raw_diff_fingerprint;
        self.overlay = Some(ActiveOverlay::ConfirmDialog(
            crate::components::overlays::ConfirmDialogSpec {
                severity: crate::components::overlays::ConfirmSeverity::Danger,
                title: if locale == Locale::Tr {
                    "Hunk Değişikliğini Geri Al".to_string()
                } else {
                    "Discard Hunk Changes".to_string()
                },
                message: if locale == Locale::Tr {
                    format!(
                        "`{path}` dosyasındaki #{} numaralı hunk'ta bulunan kaydedilmemiş değişiklikler çalışma ağacından geri alınacaktır.",
                        hunk_index + 1
                    )
                } else {
                    format!(
                        "Uncommitted working-tree changes in hunk #{} of `{path}` will be discarded.",
                        hunk_index + 1
                    )
                },
                target_summary: Some(format!("{path} · Hunk #{}", hunk_index + 1)),
                safety_note: Some(if locale == Locale::Tr {
                    "Geri aldıktan sonra diff araç çubuğundaki ↺ Geri Al butonu ile işlemi geri alabilirsiniz."
                        .to_string()
                } else {
                    "You can revert this discard using the ↺ Undo button in the diff toolbar."
                        .to_string()
                }),
                confirm_label: if locale == Locale::Tr {
                    "Hunk'ı Geri Al".to_string()
                } else {
                    "Discard Hunk".to_string()
                },
                on_confirm: CommandId::ExecuteDiscardHunk {
                    path,
                    hunk_index,
                    expected_diff_fingerprint,
                },
            },
        ));
        cx.notify();
    }

    pub(crate) fn execute_discard_hunk_with_undo(
        &mut self,
        path: String,
        hunk_index: usize,
        expected_diff_fingerprint: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let path_for_undo = path.clone();
        self.spawn_repo_write(
            format!("Discarding hunk #{} in {path}...", hunk_index + 1),
            move || {
                discard_hunk_with_snapshot(
                    &repo_path,
                    &path,
                    hunk_index,
                    Some(expected_diff_fingerprint),
                )
            },
            move |ws, res, cx| match res {
                Ok(snapshot) => {
                    let has_undo = if let Some(bytes) = snapshot {
                        ws.block_undo_stack.push(path_for_undo.clone(), bytes);
                        true
                    } else {
                        false
                    };
                    let msg = if active_locale() == Locale::Tr {
                        if has_undo {
                            format!("{path_for_undo} içindeki hunk geri alındı (↺ Geri Al kullanılabilir)")
                        } else {
                            format!("{path_for_undo} içindeki hunk geri alındı")
                        }
                    } else if has_undo {
                        format!("Discarded hunk in {path_for_undo} (Undo available)")
                    } else {
                        format!("Discarded hunk in {path_for_undo}")
                    };
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Success, msg, cx);
                    });
                    ws.refresh_active_repo(cx);
                }
                Err(err) => ws.report_core_error(&err, cx),
            },
            cx,
        );
    }

    fn apply_diff_action(
        &mut self,
        hunk_index: usize,
        block_index: Option<usize>,
        is_staged_view: bool,
        discard: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.guard_diff_patch_options(cx) {
            return;
        }
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let Some(diff) = self.active_working_diff.clone() else {
            return;
        };
        if discard && block_index.is_none() {
            self.execute_discard_hunk_with_undo(
                diff.path,
                hunk_index,
                diff.raw_diff_fingerprint,
                cx,
            );
            return;
        }
        let expected_head = self.active_head_oid.clone();
        let expected_fp = Some(diff.raw_diff_fingerprint);
        let path = diff.path;
        self.spawn_repo_write(
            "",
            move || match block_index {
                Some(block_idx) if discard => {
                    discard_block(&repo_path, &path, hunk_index, block_idx, expected_fp)
                }
                Some(block_idx) if is_staged_view => unstage_block(
                    &repo_path,
                    &path,
                    hunk_index,
                    block_idx,
                    expected_head.as_deref(),
                    expected_fp,
                ),
                Some(block_idx) => stage_block(
                    &repo_path,
                    &path,
                    hunk_index,
                    block_idx,
                    expected_head.as_deref(),
                    expected_fp,
                ),
                None if is_staged_view => unstage_hunk(
                    &repo_path,
                    &path,
                    hunk_index,
                    expected_head.as_deref(),
                    expected_fp,
                ),
                None => stage_hunk(
                    &repo_path,
                    &path,
                    hunk_index,
                    expected_head.as_deref(),
                    expected_fp,
                ),
            },
            |ws, res, cx| {
                ws.report_core_result(res, None, cx);
                ws.refresh_active_repo(cx);
            },
            cx,
        );
    }

    pub(crate) fn apply_hunk_action(
        &mut self,
        hunk_index: usize,
        is_staged_view: bool,
        discard: bool,
        cx: &mut Context<Self>,
    ) {
        self.apply_diff_action(hunk_index, None, is_staged_view, discard, cx);
    }

    pub(crate) fn apply_block_action(
        &mut self,
        hunk_index: usize,
        block_index: usize,
        is_staged_view: bool,
        discard: bool,
        cx: &mut Context<Self>,
    ) {
        self.apply_diff_action(hunk_index, Some(block_index), is_staged_view, discard, cx);
    }

    /// Applies a working-tree change block (`Replace` discard or `Ctrl/Alt` `Append`) with
    /// byte-exact postimage verification and pushes the pre-edit snapshot onto `block_undo_stack`.
    pub(crate) fn apply_working_block_with_undo(
        &mut self,
        hunk_index: usize,
        block_index: usize,
        mode: BlockApplyMode,
        cx: &mut Context<Self>,
    ) {
        if !self.guard_diff_patch_options(cx) {
            return;
        }
        let (Some(repo_path), Some(diff)) = (
            self.active_real_repo_path(),
            self.active_working_diff.clone(),
        ) else {
            return;
        };
        let path = diff.path;
        let path_for_undo = path.clone();
        let expected_fp = Some(diff.raw_diff_fingerprint);
        let label = match mode {
            BlockApplyMode::Replace => format!("Discarding block in {path}..."),
            BlockApplyMode::Append => format!("Appending old block into {path}..."),
        };
        self.spawn_repo_write(
            label,
            move || {
                apply_working_tree_block(
                    &repo_path,
                    &path,
                    hunk_index,
                    block_index,
                    mode,
                    expected_fp,
                )
            },
            move |ws, res, cx| match res {
                Ok(snapshot) => {
                    ws.block_undo_stack.push(path_for_undo.clone(), snapshot);
                    let msg = match mode {
                        BlockApplyMode::Replace => {
                            format!("Reverted block in {path_for_undo} (Undo available)")
                        }
                        BlockApplyMode::Append => {
                            format!("Appended block in {path_for_undo} (Undo available)")
                        }
                    };
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Success, msg, cx);
                    });
                    ws.refresh_active_repo(cx);
                }
                Err(err) => ws.report_core_error(&err, cx),
            },
            cx,
        );
    }

    /// Restores the last byte-exact block edit snapshot for the active working-tree diff file.
    pub(crate) fn undo_last_block_edit(&mut self, cx: &mut Context<Self>) {
        let (Some(repo_path), Some(path)) = (
            self.active_real_repo_path(),
            self.active_working_diff.as_ref().map(|d| d.path.clone()),
        ) else {
            return;
        };
        let Some(snapshot) = self.block_undo_stack.pop(&path) else {
            return;
        };
        let path_done = path.clone();
        self.spawn_repo_write(
            format!("Undoing block edit in {path}..."),
            move || restore_working_tree_bytes(&repo_path, &path, &snapshot),
            move |ws, res, cx| {
                ws.report_core_result(
                    res,
                    Some(format!("Restored previous block edit in {path_done}")),
                    cx,
                );
                ws.refresh_active_repo(cx);
            },
            cx,
        );
    }

    pub(crate) fn build_commit_request(
        &self,
        scope_override: Option<CommitScope>,
        cx: &Context<Self>,
    ) -> CommitRequest {
        let snap = self.commit_composer.read(cx).snapshot(cx);
        let co_authors = if snap.co_author.is_empty() {
            Vec::new()
        } else {
            vec![snap.co_author]
        };
        let scope = build_commit_scope(
            self.changes.staging_mode,
            &self.changes.unified_selection,
            &self.changes.status_entries,
            scope_override,
        );
        CommitRequest {
            summary: snap.summary,
            description: snap.description,
            amend: snap.amend,
            signoff: snap.signoff,
            no_verify: snap.no_verify,
            co_authors,
            unified_selected_paths: None,
            scope: Some(scope),
        }
    }

    /// Executes a real `git commit` asynchronously off the UI thread (protecting against slow
    /// pre-commit hooks), optionally opening the Pre-Commit Review dialog when enabled.
    pub(crate) fn execute_real_commit(
        &mut self,
        and_push: bool,
        _window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.execute_commit_with_scope(None, and_push, cx);
    }

    pub(crate) fn execute_commit_with_scope(
        &mut self,
        scope_override: Option<CommitScope>,
        and_push: bool,
        cx: &mut Context<Self>,
    ) {
        let locale = active_locale();
        let req = self.build_commit_request(scope_override, cx);
        if req.summary.is_empty() {
            let msg = if locale == Locale::Tr {
                "Commit özeti boş — lütfen özet girin."
            } else {
                "Commit summary is empty — please enter a summary."
            };
            self.status_bar
                .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Warning, msg, cx));
            return;
        }

        let Some(repo_path) = self.active_real_repo_path() else {
            let sum = req.summary;
            self.status_bar.update(cx, |bar, cx| {
                bar.push_notice(
                    NoticeLevel::Info,
                    format!("Preview mode — add a local Git repo to commit: {sum}"),
                    cx,
                );
            });
            return;
        };

        if self.commit_composer.read(cx).confirm_before_commit() {
            let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.commit_preview);
            let repo_for_check = repo_path.clone();
            let req_for_bg = req.clone();
            cx.spawn(async move |this, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move { prepare_commit_preview(&repo_path, &req_for_bg) })
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.async_seqs.commit_preview != seq
                        || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                    {
                        return;
                    }
                    match res {
                        Ok(preview) => {
                            ws.overlay = Some(ActiveOverlay::CommitReviewDialog {
                                repo_path: repo_for_check,
                                preview,
                                request: Box::new(req),
                                and_push,
                            });
                            cx.notify();
                        }
                        Err(err) => ws.report_core_error(&err, cx),
                    }
                });
            })
            .detach();
            return;
        }

        self.execute_commit_request_now(req, and_push, Some(repo_path), cx);
    }

    pub(crate) fn execute_commit_request_now(
        &mut self,
        req: CommitRequest,
        and_push: bool,
        expected_repo: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        if let Some(expected) = expected_repo
            && repo_path != expected
        {
            let msg = if active_locale() == Locale::Tr {
                "Aktif depo değiştiği için önceki commit isteği iptal edildi."
            } else {
                "Cancelled stale commit request because the active repository changed."
            };
            self.status_bar
                .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Warning, msg, cx));
            return;
        }
        let status_label = if active_locale() == Locale::Tr {
            "Commit oluşturuluyor..."
        } else {
            "Creating commit..."
        };
        let repo_for_check = repo_path.clone();
        let committed_wt_id = self.active_repo().and_then(|r| r.worktree_id);

        self.spawn_repo_write(
            status_label,
            move || create_commit(&repo_path, &req),
            move |ws, res, cx| match res {
                Ok(committed) => {
                    if let Some(wt_id) = committed_wt_id {
                        ws.draft_store.clear(wt_id);
                    }
                    let same_repo =
                        ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path());
                    if same_repo {
                        ws.commit_composer.update(
                            cx,
                            crate::components::commit_composer::CommitComposerView::clear_after_commit,
                        );
                        ws.changes.selected_hunks.clear();
                    }
                    let ok_msg =
                        format!("Committed {} — {}", committed.short_sha, committed.summary);
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Success, ok_msg, cx);
                    });
                    if same_repo {
                        ws.refresh_active_repo(cx);
                        if and_push {
                            ws.quick_push(cx);
                        }
                    }
                }
                Err(err) => ws.report_core_error(&err, cx),
            },
            cx,
        );
    }

    /// 1-click Undo Last Commit (`git reset --soft HEAD^`) restoring the commit message into the box.
    pub(crate) fn execute_undo_last_commit(&mut self, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let repo_for_check = repo_path.clone();
        self.spawn_repo_write(
            "Undoing last commit...",
            move || undo_last_commit(&repo_path),
            move |ws, res, cx| match res {
                Ok(undone) => {
                    let same_repo =
                        ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path());
                    if same_repo {
                        ws.commit_composer.update(cx, |composer, cx| {
                            composer.set_message(
                                undone.summary.clone(),
                                undone.description.clone(),
                                cx,
                            );
                        });
                        ws.persist_active_commit_draft(cx);
                    }
                    let msg = if active_locale() == Locale::Tr {
                        format!(
                            "Son commit geri alındı ({}) — mesaj kutuya dolduruldu",
                            &undone.sha[..7.min(undone.sha.len())]
                        )
                    } else {
                        format!(
                            "Undid last commit ({}) — message restored to commit box",
                            &undone.sha[..7.min(undone.sha.len())]
                        )
                    };
                    ws.status_bar
                        .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Success, msg, cx));
                    if same_repo {
                        ws.refresh_active_repo(cx);
                    }
                }
                Err(err) => ws.report_core_error(&err, cx),
            },
            cx,
        );
    }

    /// Handles OS Explorer / Finder drag-and-drop onto the application window asynchronously.
    pub(crate) fn handle_external_paths_drop(
        &mut self,
        paths: &[PathBuf],
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_repository_paths(paths, None, cx);
    }

    pub(crate) fn drop_repository_paths(
        &mut self,
        paths: &[PathBuf],
        target_group: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let registry = self.registry.clone();
        let owned_paths = paths.to_vec();
        self.spawn_repo_write(
            "Importing dropped folder(s)...",
            move || {
                let preview = gitrust_core::repo_ops::preview_dropped_paths(&owned_paths)?;
                let records = registry.register_batch(
                    preview.direct,
                    target_group.map(gitrust_core::registry::BatchGroup::Existing),
                    None,
                )?;
                Ok::<_, gitrust_core::CoreError>((records, preview.containers))
            },
            move |ws, res, cx| match res {
                Ok((records, containers)) => {
                    if !records.is_empty() {
                        ws.reload_registered_repos(None, cx);
                        ws.push_ok_notice(format!("Imported {} repositories", records.len()), cx);
                    }
                    if !containers.is_empty() {
                        let count = containers
                            .iter()
                            .map(|(_, report)| report.discovered.len())
                            .sum();
                        ws.overlay = Some(ActiveOverlay::ContainerImportDialog {
                            containers,
                            selected: vec![true; count],
                            target_group,
                        });
                    } else if records.is_empty() {
                        ws.push_warn_notice("No Git repositories found in the dropped folders", cx);
                    }
                    cx.notify();
                }
                Err(err) => ws.report_core_error(&err, cx),
            },
            cx,
        );
    }

    /// Silent stale-while-revalidate refresh triggered when window regains OS focus.
    pub(crate) fn on_window_focus_return(&mut self, cx: &mut Context<Self>) {
        self.maybe_auto_check_updates(cx);
        if !self.initial_repo_loaded {
            return;
        }
        self.refresh_all_repo_summaries_throttled(cx);
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        if let Ok(decision) = self.focus_guard.check_on_focus(&repo_path)
            && decision != FocusRefreshDecision::UnchangedSkip
        {
            self.refresh_active_repo_coalesced(cx);
        }
    }

    /// Starts or switches the native OS `notify` file watcher for `repo_path`.
    fn ensure_file_watcher(&mut self, repo_path: &Path) {
        if self
            .watched_repo_path
            .as_deref()
            .is_some_and(|p| p == repo_path)
        {
            return;
        }
        self.file_watcher = None;
        self.watched_repo_path = Some(repo_path.to_path_buf());
        if gitrust_core::wsl::is_wsl_repository_path(repo_path) {
            return;
        }
        let watch_wake = self.watch_wake.clone();
        if let Ok(watcher) =
            RepoFileWatcher::start(repo_path, Duration::from_millis(180), move |_kind| {
                watch_wake.notify();
            })
        {
            self.file_watcher = Some(watcher);
        }
    }

    pub(crate) fn set_auto_fetch_pref(
        &mut self,
        interval: AutoFetchInterval,
        scope: AutoFetchScope,
        cx: &mut Context<Self>,
    ) {
        let _ = self.prefs_store.update(|p| {
            p.auto_fetch = interval;
            p.auto_fetch_scope = scope;
        });
        self.reconfigure_auto_fetch_targets();
        cx.notify();
    }

    pub(crate) fn reconfigure_auto_fetch_targets(&self) {
        if let Some(scheduler) = &self.auto_fetch {
            let prefs = self.prefs_store.snapshot();
            let mut targets = Vec::new();
            if let Some(active) = self.active_real_repo_path() {
                targets.push(active);
            }
            for repo in &self.repos {
                if repo.is_real_repo && !repo.is_missing {
                    let p = PathBuf::from(&repo.path);
                    if !targets.contains(&p) {
                        targets.push(p);
                    }
                }
            }
            scheduler.reconfigure(prefs.auto_fetch, prefs.auto_fetch_scope, targets);
        }
    }

    /// Runs a cancellable network Git operation (`fetch`, `pull`, `push`, `clone`) on a background
    /// thread while streaming live `--progress` updates into `sync_activity` and `status_bar`.
    /// Serialized with `write_in_flight` and protected by a monotonic `sync_op` token so concurrent
    /// sync/write calls cannot corrupt `.git/index.lock` or overwrite `active_cancel`.
    pub(crate) fn run_progress_git_op<T, Work, MakeActivity, OnDone>(
        &mut self,
        initial: SyncActivity,
        work: Work,
        make_activity: MakeActivity,
        on_done: OnDone,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        Work: FnOnce(CancellationToken, Box<dyn Fn(GitProgress) + Send + Sync + 'static>) -> T
            + Send
            + 'static,
        MakeActivity: Fn(u8, String) -> SyncActivity + 'static,
        OnDone: FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    {
        if self.is_repo_write_busy() {
            self.warn_repo_write_busy(cx);
            return;
        }
        self.write_in_flight = true;
        let sync_id = AsyncRequestSeqs::bump(&mut self.async_seqs.sync_op);
        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());
        self.active_sync_id = Some(sync_id);
        let progress_slot: Arc<Mutex<Option<GitProgress>>> = Arc::new(Mutex::new(None));
        let progress_writer = Arc::clone(&progress_slot);
        self.sync_activity = initial;
        cx.notify();

        let done_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_writer = Arc::clone(&done_flag);

        cx.spawn(async move |this, cx| {
            let task = cx.background_executor().spawn(async move {
                let on_progress: Box<dyn Fn(GitProgress) + Send + Sync + 'static> =
                    Box::new(move |p: GitProgress| {
                        if let Ok(mut g) = progress_writer.lock() {
                            *g = Some(p);
                        }
                    });
                let res = work(cancel, on_progress);
                done_writer.store(true, Ordering::Release);
                res
            });

            while !done_flag.load(Ordering::Acquire) {
                cx.background_executor()
                    .timer(Duration::from_millis(60))
                    .await;
                if let Ok(mut g) = progress_slot.lock()
                    && let Some(p) = g.take()
                {
                    let pct = p.percent.unwrap_or(50);
                    let msg = p.message.clone();
                    let next_activity = make_activity(pct, msg.clone());
                    let _ = this.update(cx, |ws, cx| {
                        if ws.active_sync_id != Some(sync_id) {
                            return;
                        }
                        ws.sync_activity = next_activity;
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.set_background_activity(1, Some(msg), cx);
                        });
                        cx.notify();
                    });
                }
            }

            let result = task.await;
            let _ = this.update(cx, |ws, cx| {
                ws.write_in_flight = false;
                if ws.active_sync_id == Some(sync_id) {
                    ws.active_sync_id = None;
                    ws.sync_activity = SyncActivity::Idle;
                    ws.active_cancel = None;
                    ws.status_bar
                        .update(cx, |bar, cx| bar.set_background_activity(0, None, cx));
                }
                on_done(ws, result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Starts an asynchronous `git fetch --prune --porcelain --progress` with live % and cancel.
    pub(crate) fn start_async_fetch(&mut self, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            self.status_bar.update(cx, |bar, cx| {
                bar.push_notice(
                    NoticeLevel::Info,
                    "Fetch ready (add a local repo first)",
                    cx,
                );
            });
            return;
        };

        let target = self
            .active_repo()
            .and_then(RepoSummary::target)
            .filter(|target| target.path == repo_path);
        let registry = self.registry.clone();
        let ui_repo = repo_path.clone();
        self.run_progress_git_op(
            SyncActivity::Fetching {
                percent: 0,
                detail: "Fetching...".to_string(),
            },
            move |cancel, on_progress| {
                let started = gitrust_core::current_unix_secs();
                let result = fetch_remote(&repo_path, None, Some(&cancel), on_progress);
                if let Some(target) = target {
                    let summary = result.as_ref().map_or_else(
                        |err| Some(err.to_string()),
                        |summary| {
                            (!summary.warnings.is_empty()).then(|| summary.warnings.join("\n"))
                        },
                    );
                    let _ = registry.record_target_fetch(
                        &target,
                        started,
                        gitrust_core::current_unix_secs(),
                        result
                            .as_ref()
                            .is_ok_and(|summary| summary.remotes_attempted > 0),
                        summary,
                    );
                }
                result
            },
            |percent, detail| SyncActivity::Fetching { percent, detail },
            move |ws, result, cx| match result {
                Ok(summary) => {
                    let msg = format!(
                        "Fetch: +{} / ~{} / -{} branches, +{} tags",
                        summary.new_branches,
                        summary.updated_branches,
                        summary.pruned_branches,
                        summary.new_tags
                    );
                    if let Some(r) = ws.repos.iter_mut().find(|r| Path::new(&r.path) == ui_repo) {
                        r.last_fetched = Some(if active_locale() == Locale::Tr {
                            "Az önce".to_string()
                        } else {
                            "Just now".to_string()
                        });
                    }
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Success, msg, cx);
                    });
                    if !summary.warnings.is_empty() {
                        ws.push_warn_notice(summary.warnings.join("\n"), cx);
                    }
                    if ws.active_real_repo_path().as_deref() == Some(ui_repo.as_path()) {
                        ws.refresh_active_repo(cx);
                    }
                }
                Err(err) => ws.report_core_error(&err, cx),
            },
            cx,
        );
    }

    pub(crate) fn start_async_pull(&mut self, strategy: PullStrategy, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let repo_for_check = repo_path.clone();
        self.run_progress_git_op(
            SyncActivity::Pulling {
                percent: 0,
                detail: "Pulling...".to_string(),
            },
            move |cancel, on_progress| {
                pull_with_strategy(&repo_path, strategy, Some(&cancel), on_progress)
            },
            |percent, detail| SyncActivity::Pulling { percent, detail },
            move |ws, result, cx| match result {
                Ok(PullOutcome::NeedsStrategy { branch, behind }) => {
                    if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path())
                        && ws.overlay.is_none()
                    {
                        ws.overlay = Some(ActiveOverlay::PullStrategyDialog {
                            selected: PullStrategy::FastForwardOnly,
                            behind,
                            branch,
                        });
                    }
                }
                Ok(PullOutcome::UpToDate) => {
                    let msg = if active_locale() == Locale::Tr {
                        "Zaten güncel"
                    } else {
                        "Already up to date"
                    };
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Info, msg, cx);
                    });
                }
                Ok(PullOutcome::Updated { summary }) => {
                    let headline = format_pull_summary(&summary, active_locale());
                    let detail = (!summary.trim().is_empty()).then_some(summary);
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice_with_detail(NoticeLevel::Success, headline, detail, cx);
                    });
                    if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                        ws.refresh_active_repo(cx);
                    }
                }
                Ok(PullOutcome::Conflicts { conflicted_files }) => {
                    let msg = if active_locale() == Locale::Tr {
                        format!(
                            "Pull sırasında {} çakışma oluştu: {}",
                            conflicted_files.len(),
                            conflicted_files.join(", ")
                        )
                    } else {
                        format!(
                            "Pull produced {} conflict(s): {}",
                            conflicted_files.len(),
                            conflicted_files.join(", ")
                        )
                    };
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Warning, msg, cx);
                    });
                    if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                        ws.center_tab = CenterTab::Conflicts;
                        ws.refresh_active_repo(cx);
                    }
                }
                Err(err) => ws.report_core_error(&err, cx),
            },
            cx,
        );
    }

    pub(crate) fn start_async_push(
        &mut self,
        expected_repo: Option<PathBuf>,
        plan: PushPlan,
        force_with_lease: bool,
        up_to_commit: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        if let Some(expected) = expected_repo
            && repo_path != expected
        {
            let msg = if active_locale() == Locale::Tr {
                "Aktif depo değiştiği için önceki push isteği iptal edildi."
            } else {
                "Cancelled stale push request because the active repository changed."
            };
            self.status_bar
                .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Warning, msg, cx));
            return;
        }
        let repo_for_check = repo_path.clone();
        let target_label = format!("{}/{}", plan.push_remote, plan.target_branch);
        self.run_progress_git_op(
            SyncActivity::Pushing {
                percent: 0,
                detail: format!("Pushing to {target_label}..."),
            },
            move |cancel, on_progress| {
                execute_push(
                    &repo_path,
                    &plan,
                    force_with_lease,
                    up_to_commit.as_deref(),
                    Some(&cancel),
                    on_progress,
                )
            },
            |percent, detail| SyncActivity::Pushing { percent, detail },
            move |ws, result, cx| match result {
                Ok(()) => {
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(
                            NoticeLevel::Success,
                            format!("Pushed → {target_label}"),
                            cx,
                        );
                    });
                    if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                        ws.refresh_active_repo(cx);
                    }
                }
                Err(err) => ws.report_core_error(&err, cx),
            },
            cx,
        );
    }

    /// Returns configured remote names sorted longest-first for safe remote-ref prefix matching
    /// (including slashed remote names like `team/origin`).
    pub(crate) fn configured_remote_names_longest_first(&self) -> Vec<String> {
        let mut names: Vec<String> = self.remotes.iter().map(|r| r.name.clone()).collect();
        names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        names
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn perform_branch_checkout(
        &mut self,
        branch_name: &str,
        strategy: CheckoutDirtyStrategy,
        cx: &mut Context<Self>,
    ) {
        enum CheckoutTarget {
            Local(String),
            Remote {
                remote_ref: String,
                local_name: String,
            },
        }

        let locale = active_locale();
        let entry_kind = self
            .branches
            .iter()
            .find(|b| b.name == branch_name && matches!(b.kind, RefKind::Head | RefKind::Local))
            .or_else(|| self.branches.iter().find(|b| b.name == branch_name))
            .map(|b| b.kind);

        // Clicking the already checked-out HEAD branch is a harmless no-op.
        if entry_kind == Some(RefKind::Head) {
            self.center_tab = CenterTab::Log;
            cx.notify();
            return;
        }

        // Clicking a tag never detaches HEAD; jump to the tagged commit in History if visible.
        if entry_kind == Some(RefKind::Tag) {
            if let Some((idx, sha)) = self.history.commits.iter().enumerate().find_map(|(i, c)| {
                let has_tag = c
                    .refs
                    .iter()
                    .any(|(k, name)| *k == RefKind::Tag && name == branch_name)
                    || c.containing_tags.iter().any(|t| t == branch_name);
                has_tag.then(|| (i, c.sha.clone()))
            }) {
                self.center_tab = CenterTab::Log;
                self.select_commit_row(idx, &sha, cx);
            } else {
                let msg = if locale == Locale::Tr {
                    format!(
                        "'{branch_name}' bir etikettir; doğrudan checkout yapılmaz (sağ tıklayarak yönetin)."
                    )
                } else {
                    format!(
                        "'{branch_name}' is a tag and is not checked out on click (right-click to manage)."
                    )
                };
                self.status_bar.update(cx, |bar, cx| {
                    bar.push_notice(NoticeLevel::Info, msg, cx);
                });
            }
            cx.notify();
            return;
        }

        // Clicking a remote branch switches to its matching local branch if one already exists,
        // or creates and checks out a new tracking local branch (`git checkout --track -b`).
        let target = if entry_kind == Some(RefKind::Remote) {
            let remotes = self.configured_remote_names_longest_first();
            let Some((_, suffix)) = split_remote_ref_with_remotes(branch_name, &remotes) else {
                return;
            };
            let existing_local = self
                .branches
                .iter()
                .find(|b| matches!(b.kind, RefKind::Head | RefKind::Local) && b.name == suffix)
                .or_else(|| {
                    self.branches.iter().find(|b| {
                        matches!(b.kind, RefKind::Head | RefKind::Local)
                            && b.upstream.as_deref() == Some(branch_name)
                    })
                });
            if let Some(local) = existing_local {
                if local.kind == RefKind::Head {
                    let local_name = local.name.clone();
                    let msg = if locale == Locale::Tr {
                        format!("Zaten '{local_name}' ({branch_name}) yerel dalındasınız.")
                    } else {
                        format!("Already on local branch '{local_name}' ({branch_name}).")
                    };
                    self.center_tab = CenterTab::Log;
                    self.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Info, msg, cx);
                    });
                    cx.notify();
                    return;
                }
                CheckoutTarget::Local(local.name.clone())
            } else {
                CheckoutTarget::Remote {
                    remote_ref: branch_name.to_string(),
                    local_name: suffix.to_string(),
                }
            }
        } else if entry_kind == Some(RefKind::Local) {
            CheckoutTarget::Local(branch_name.to_string())
        } else {
            let msg = if locale == Locale::Tr {
                format!(
                    "'{branch_name}' adlı dal bulunamadı. Yeni dal açmak için '+ Dal' butonunu kullanın."
                )
            } else {
                format!(
                    "Branch '{branch_name}' does not exist. Use '+ Branch' to create a new branch."
                )
            };
            self.status_bar.update(cx, |bar, cx| {
                bar.push_notice(NoticeLevel::Warning, msg, cx);
            });
            cx.notify();
            return;
        };

        let Some(repo_path) = self.active_real_repo_path() else {
            // Preview mode fallback
            for b in &mut self.branches {
                if b.kind == RefKind::Head {
                    b.kind = RefKind::Local;
                }
            }
            let active_name = match target {
                CheckoutTarget::Local(local) => {
                    for b in &mut self.branches {
                        if b.name == local && b.kind == RefKind::Local {
                            b.kind = RefKind::Head;
                        }
                    }
                    local
                }
                CheckoutTarget::Remote {
                    remote_ref,
                    local_name,
                } => {
                    self.branches.push(BranchEntry {
                        name: local_name.clone(),
                        kind: RefKind::Head,
                        favorite: false,
                        ahead: 0,
                        behind: 0,
                        upstream: Some(remote_ref),
                        upstream_gone: false,
                        worktree_path: None,
                    });
                    local_name
                }
            };
            self.sidebar.bump_branches_rev();
            if let Some(repo) = self.repos.get_mut(self.active_repo_idx) {
                repo.active_branch = active_name;
            }
            cx.notify();
            return;
        };

        // Untracked files simply stay in the working tree when switching (Git refuses only if the
        // target branch would overwrite one), so only staged/unstaged edits need a decision.
        let tracked_edits = self
            .changes
            .status_entries
            .iter()
            .filter(|e| !e.is_untracked)
            .count();
        let strategy = if strategy == CheckoutDirtyStrategy::FailIfDirty && tracked_edits == 0 {
            CheckoutDirtyStrategy::CarryChanges
        } else {
            strategy
        };
        if strategy == CheckoutDirtyStrategy::FailIfDirty {
            let modal_target = match &target {
                CheckoutTarget::Local(local) => local.clone(),
                CheckoutTarget::Remote { remote_ref, .. } => remote_ref.clone(),
            };
            let primary_input = Self::new_modal_input("", "", false, cx);
            let secondary_input = Self::new_modal_input("", "", false, cx);
            self.overlay = Some(ActiveOverlay::BranchDialog {
                mode: BranchDialogMode::DirtyCheckout {
                    target_branch: modal_target,
                    dirty_count: self.changes.working_files.len(),
                },
                primary_input,
                secondary_input,
            });
            cx.notify();
            return;
        }

        let repo_for_check = repo_path.clone();
        match target {
            CheckoutTarget::Local(target_local_branch) => {
                let target_for_bg = target_local_branch.clone();
                let ok_msg = format!("HEAD → {target_local_branch}");
                self.spawn_repo_write(
                    format!("Checking out {target_local_branch}..."),
                    move || checkout_branch(&repo_path, &target_for_bg, strategy).map(|_| ()),
                    move |ws, res, cx| {
                        ws.report_core_result(res, Some(ok_msg), cx);
                        if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                            ws.refresh_active_repo(cx);
                        }
                    },
                    cx,
                );
            }
            CheckoutTarget::Remote {
                remote_ref,
                local_name,
            } => {
                let remote_for_bg = remote_ref.clone();
                let ok_msg = if locale == Locale::Tr {
                    format!("HEAD → {local_name} ({remote_ref} takip ediliyor)")
                } else {
                    format!("HEAD → {local_name} (tracking {remote_ref})")
                };
                self.spawn_repo_write(
                    format!("Checking out {remote_ref}..."),
                    move || {
                        checkout_remote_branch_with_strategy(
                            &repo_path,
                            &remote_for_bg,
                            None,
                            strategy,
                        )
                        .map(|_| ())
                    },
                    move |ws, res, cx| {
                        ws.report_core_result(res, Some(ok_msg), cx);
                        if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                            ws.refresh_active_repo(cx);
                        }
                    },
                    cx,
                );
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn open_repo_dialog(
        &mut self,
        mode: RepoDialogMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let locale = active_locale();
        let (p1, p2) = match mode {
            RepoDialogMode::AddLocal => (
                if locale == Locale::Tr {
                    "Yerel Git deposu klasör yolu (örn. C:/Projects/app)..."
                } else {
                    "Local Git repository folder path (e.g. C:/Projects/app)..."
                },
                "",
            ),
            RepoDialogMode::InitNew => (
                if locale == Locale::Tr {
                    "Yeni depo oluşturulacak klasör yolu..."
                } else {
                    "Folder path for new Git repository..."
                },
                "main",
            ),
            RepoDialogMode::CloneUrl => (
                if locale == Locale::Tr {
                    "Depo URL'si (https://... veya git@...)"
                } else {
                    "Repository URL (https://... or git@...)"
                },
                if locale == Locale::Tr {
                    "Hedef klasör yolu (isteğe bağlı: branch için |branch ekleyin)"
                } else {
                    "Destination folder path (optional: append |branch)"
                },
            ),
            RepoDialogMode::RepairMissing(_) => (
                if locale == Locale::Tr {
                    "Taşınan deponun yeni klasör yolu..."
                } else {
                    "New folder path for moved repository..."
                },
                "",
            ),
        };
        let primary_input = Self::new_modal_input(p1, "", false, cx);
        let initial_dest = if matches!(mode, RepoDialogMode::CloneUrl) {
            self.active_repo()
                .and_then(|r| PathBuf::from(&r.path).parent().map(PathBuf::from))
                .or_else(|| std::env::current_dir().ok())
                .map_or_default(|p| p.to_string_lossy().into_owned())
        } else {
            String::new()
        };
        let secondary_input = Self::new_modal_input(p2, initial_dest, false, cx);
        primary_input.update(cx, |f, cx| {
            f.focus(window, cx);
            cx.notify();
        });

        self.modal_subscriptions.clear();
        if matches!(mode, RepoDialogMode::CloneUrl) {
            let dest_for_url = secondary_input.clone();
            let sub_url = cx.subscribe(&primary_input, move |this, field, event, cx| {
                if matches!(event, crate::text_field::TextFieldEvent::Changed(_)) {
                    let url = field.read(cx).text().to_string();
                    let (prev_inferred, dest_edited) = match this.overlay.as_ref() {
                        Some(ActiveOverlay::RepoDialog {
                            mode: RepoDialogMode::CloneUrl,
                            auto_inferred_dir,
                            dest_edited,
                            ..
                        }) => (auto_inferred_dir.clone(), *dest_edited),
                        _ => return,
                    };
                    if dest_edited {
                        return;
                    }
                    let inferred = gitrust_core::infer_repo_dir_name(&url);
                    let current_dest = dest_for_url.read(cx).text().trim().to_string();
                    let base_dir = if current_dest.is_empty() {
                        this.active_repo()
                            .and_then(|r| PathBuf::from(&r.path).parent().map(PathBuf::from))
                            .or_else(|| std::env::current_dir().ok())
                    } else {
                        let p = PathBuf::from(&current_dest);
                        if prev_inferred.as_deref().is_some_and(|prev| {
                            p.file_name().is_some_and(|leaf| {
                                leaf.to_string_lossy().eq_ignore_ascii_case(prev)
                            })
                        }) {
                            p.parent().map(PathBuf::from)
                        } else {
                            Some(p)
                        }
                    };
                    if let (Some(base), Some(name)) = (base_dir.clone(), inferred) {
                        let next_path = base.join(&name).to_string_lossy().into_owned();
                        if let Some(ActiveOverlay::RepoDialog {
                            ref mut auto_inferred_dir,
                            ..
                        }) = this.overlay
                        {
                            *auto_inferred_dir = Some(name);
                        }
                        dest_for_url.update(cx, |f, cx| f.set_text_silent(next_path, cx));
                    } else if prev_inferred.is_some()
                        && let Some(base) = base_dir
                    {
                        if let Some(ActiveOverlay::RepoDialog {
                            ref mut auto_inferred_dir,
                            ..
                        }) = this.overlay
                        {
                            *auto_inferred_dir = None;
                        }
                        let base_path = base.to_string_lossy().into_owned();
                        dest_for_url.update(cx, |f, cx| f.set_text_silent(base_path, cx));
                    }
                }
            });
            let sub_dest = cx.subscribe(&secondary_input, |this, _, event, _| {
                if matches!(event, crate::text_field::TextFieldEvent::Changed(_))
                    && let Some(ActiveOverlay::RepoDialog {
                        mode: RepoDialogMode::CloneUrl,
                        ref mut dest_edited,
                        ..
                    }) = this.overlay
                {
                    *dest_edited = true;
                }
            });
            self.modal_subscriptions.push(sub_url);
            self.modal_subscriptions.push(sub_dest);
        }

        self.overlay = Some(ActiveOverlay::RepoDialog {
            mode,
            primary_input,
            secondary_input,
            auto_inferred_dir: None,
            dest_edited: false,
        });
        cx.notify();
    }

    /// Launches the native OS directory picker (`cx.prompt_for_paths`) and populates `target_input`.
    /// When `clone_url_input` is provided, resolves the picked parent folder via
    /// [`gitrust_core::resolve_picked_clone_destination`].
    pub(crate) fn pick_native_directory_into(
        prompt: &'static str,
        target_input: gpui::Entity<crate::text_field::TextField>,
        clone_url_input: Option<gpui::Entity<crate::text_field::TextField>>,
        cx: &mut Context<Self>,
    ) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(picked) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |ws, cx| {
                let final_path = if let Some(ref url_field) = clone_url_input {
                    let url = url_field.read(cx).text().to_string();
                    gitrust_core::resolve_picked_clone_destination(&picked, &url)
                } else {
                    picked
                };
                target_input.update(cx, |f, cx| {
                    f.set_text(final_path.to_string_lossy().into_owned(), cx);
                });
                if let Some(ActiveOverlay::RepoDialog {
                    ref mut dest_edited,
                    ..
                }) = ws.overlay
                {
                    *dest_edited = true;
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn submit_repo_dialog(&mut self, mode: RepoDialogMode, cx: &mut Context<Self>) {
        let (primary, secondary) = match self.overlay.as_ref() {
            Some(ActiveOverlay::RepoDialog {
                primary_input,
                secondary_input,
                ..
            }) => (
                primary_input.read(cx).text().trim().to_string(),
                secondary_input.read(cx).text().trim().to_string(),
            ),
            _ => return,
        };
        if primary.is_empty() {
            return;
        }
        self.clear_overlay();

        match mode {
            RepoDialogMode::AddLocal => {
                let path = PathBuf::from(&primary);
                let registry = self.registry.clone();
                self.spawn_repo_write(
                    "Adding local repository...",
                    move || add_local_repo(&registry, &path),
                    |ws, res, cx| match res {
                        Ok(rec) => {
                            ws.status_bar.update(cx, |bar, cx| {
                                bar.push_notice(
                                    NoticeLevel::Success,
                                    format!("Added repository: {}", rec.display_name),
                                    cx,
                                );
                            });
                            ws.reload_registered_repos_then(
                                Some(rec.path),
                                |ws, cx| {
                                    ws.refresh_github_context(cx);
                                    ws.start_async_nested_scan(cx);
                                },
                                cx,
                            );
                        }
                        Err(err) => ws.report_core_error(&err, cx),
                    },
                    cx,
                );
            }
            RepoDialogMode::InitNew => {
                let path = PathBuf::from(&primary);
                let branch = (!secondary.is_empty()).then_some(secondary);
                let registry = self.registry.clone();
                self.spawn_repo_write(
                    "Initializing Git repository...",
                    move || {
                        init_repository(&path, branch.as_deref(), false)?;
                        add_local_repo(&registry, &path)
                    },
                    |ws, res, cx| match res {
                        Ok(rec) => {
                            ws.status_bar.update(cx, |bar, cx| {
                                bar.push_notice(
                                    NoticeLevel::Success,
                                    format!("Initialized & added: {}", rec.display_name),
                                    cx,
                                );
                            });
                            ws.reload_registered_repos_then(
                                Some(rec.path),
                                |ws, cx| {
                                    ws.refresh_github_context(cx);
                                    ws.start_async_nested_scan(cx);
                                },
                                cx,
                            );
                        }
                        Err(err) => ws.report_core_error(&err, cx),
                    },
                    cx,
                );
            }
            RepoDialogMode::RepairMissing(idx) => {
                if let Some(wt_id) = self.repos.get(idx).and_then(|r| r.worktree_id) {
                    let path = PathBuf::from(&primary);
                    let registry = self.registry.clone();
                    self.spawn_repo_write(
                        "Repairing repository path...",
                        move || repair_missing_repo(&registry, wt_id, &path),
                        |ws, res, cx| match res {
                            Ok(rec) => {
                                ws.status_bar.update(cx, |bar, cx| {
                                    bar.push_notice(
                                        NoticeLevel::Success,
                                        format!("Repaired path → {}", rec.path.display()),
                                        cx,
                                    );
                                });
                                ws.reload_registered_repos_then(
                                    Some(rec.path),
                                    |ws, cx| {
                                        ws.refresh_github_context(cx);
                                        ws.start_async_nested_scan(cx);
                                    },
                                    cx,
                                );
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            RepoDialogMode::CloneUrl => {
                let (dest_str, branch_opt) = if let Some((d, b)) = secondary.split_once('|') {
                    (d.trim().to_string(), Some(b.trim().to_string()))
                } else {
                    (secondary, None)
                };
                if dest_str.is_empty() {
                    self.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(
                            NoticeLevel::Warning,
                            "Please enter a destination folder for git clone",
                            cx,
                        );
                    });
                    return;
                }
                self.start_async_clone(primary, PathBuf::from(&dest_str), branch_opt, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn start_async_clone(
        &mut self,
        url: String,
        destination: PathBuf,
        branch: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let opts = CloneOptions {
            url,
            destination,
            branch,
            shallow_depth: None,
        };
        let reg = self.registry.clone();
        self.run_progress_git_op(
            SyncActivity::Cloning {
                percent: 0,
                detail: "Cloning...".to_string(),
            },
            move |cancel, on_progress| {
                let dirs = clone_repository(&opts, Some(&cancel), on_progress)?;
                add_local_repo(&reg, &dirs.worktree_root)
            },
            |percent, detail| SyncActivity::Cloning { percent, detail },
            |ws, res, cx| match res {
                Ok(rec) => {
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(
                            NoticeLevel::Success,
                            format!("Cloned → {}", rec.display_name),
                            cx,
                        );
                    });
                    ws.reload_registered_repos_then(
                        Some(rec.path),
                        Self::refresh_github_context,
                        cx,
                    );
                }
                Err(err) => ws.report_core_error(&err, cx),
            },
            cx,
        );
    }

    pub(crate) fn open_branch_dialog(
        &mut self,
        mode: BranchDialogMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let locale = active_locale();
        let (p1, p2, prefill_1, prefill_2) = match &mode {
            BranchDialogMode::CreateBranch {
                initial_name,
                start_point,
            } => (
                if locale == Locale::Tr {
                    "Yeni branch adı (örn. feature/yeni-ozellik)..."
                } else {
                    "New branch name (e.g. feature/my-feature)..."
                },
                if locale == Locale::Tr {
                    "Başlangıç noktası (boş = HEAD)"
                } else {
                    "Start point (blank = HEAD)"
                },
                initial_name.clone().unwrap_or_default(),
                start_point.clone().unwrap_or_default(),
            ),
            BranchDialogMode::RenameBranch { .. } => (
                if locale == Locale::Tr {
                    "Yeni branch adı..."
                } else {
                    "New branch name..."
                },
                "",
                String::new(),
                String::new(),
            ),
            BranchDialogMode::CreateTag { .. } => (
                if locale == Locale::Tr {
                    "Etiket adı (örn. v0.2.0)..."
                } else {
                    "Tag name (e.g. v0.2.0)..."
                },
                if locale == Locale::Tr {
                    "Açıklama mesajı (boş = lightweight, dolu = annotated)"
                } else {
                    "Annotation message (blank = lightweight, filled = annotated)"
                },
                String::new(),
                String::new(),
            ),
            BranchDialogMode::DirtyCheckout { .. } => ("", "", String::new(), String::new()),
        };
        let primary_input = Self::new_modal_input(p1, prefill_1, false, cx);
        let secondary_input = Self::new_modal_input(p2, prefill_2, false, cx);
        if !p1.is_empty() {
            primary_input.update(cx, |f, cx| {
                f.focus(window, cx);
                cx.notify();
            });
        }
        self.modal_subscriptions.clear();
        self.overlay = Some(ActiveOverlay::BranchDialog {
            mode,
            primary_input,
            secondary_input,
        });
        cx.notify();
    }

    pub(crate) fn submit_branch_dialog(&mut self, mode: BranchDialogMode, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            self.close_overlay(cx);
            return;
        };
        let (primary, secondary) = match self.overlay.as_ref() {
            Some(ActiveOverlay::BranchDialog {
                primary_input,
                secondary_input,
                ..
            }) => (
                primary_input.read(cx).text().trim().to_string(),
                secondary_input.read(cx).text().trim().to_string(),
            ),
            _ => return,
        };
        self.clear_overlay();

        match mode {
            BranchDialogMode::CreateBranch { .. } => {
                let start = (!secondary.is_empty()).then_some(secondary);
                let ok_msg = format!("Created & switched → {primary}");
                let label = format!("Creating branch {primary}...");
                let repo_for_check = repo_path.clone();
                self.spawn_repo_write(
                    label,
                    move || create_branch(&repo_path, &primary, start.as_deref(), true),
                    move |ws, res, cx| {
                        ws.report_core_result(res, Some(ok_msg), cx);
                        if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                            ws.refresh_active_repo(cx);
                        }
                    },
                    cx,
                );
            }
            BranchDialogMode::RenameBranch { old_name } => {
                let ok_msg = format!("Renamed branch {old_name} → {primary}");
                let label = format!("Renaming branch {old_name}...");
                let repo_for_check = repo_path.clone();
                self.spawn_repo_write(
                    label,
                    move || rename_branch(&repo_path, &old_name, &primary),
                    move |ws, res, cx| {
                        ws.report_core_result(res, Some(ok_msg), cx);
                        if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                            ws.refresh_active_repo(cx);
                        }
                    },
                    cx,
                );
            }
            BranchDialogMode::CreateTag { target_sha } => {
                let msg = (!secondary.is_empty()).then_some(secondary);
                let ok_msg = format!("Created tag {primary}");
                let label = format!("Creating tag {primary}...");
                let repo_for_check = repo_path.clone();
                self.spawn_repo_write(
                    label,
                    move || create_tag(&repo_path, &primary, target_sha.as_deref(), msg.as_deref()),
                    move |ws, res, cx| {
                        ws.report_core_result(res, Some(ok_msg), cx);
                        if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                            ws.refresh_active_repo(cx);
                        }
                    },
                    cx,
                );
            }
            BranchDialogMode::DirtyCheckout { .. } => {}
        }
        cx.notify();
    }

    /// Executes local Git workflow [`CommandId`] variants cleanly. Returns `true` if handled.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn handle_git_command(
        &mut self,
        cmd: CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match cmd {
            CommandId::OpenAddRepoDialog => {
                self.open_repo_dialog(RepoDialogMode::AddLocal, window, cx);
            }
            CommandId::OpenInitRepoDialog => {
                self.open_repo_dialog(RepoDialogMode::InitNew, window, cx);
            }
            CommandId::OpenCloneRepoDialog => {
                self.open_repo_dialog(RepoDialogMode::CloneUrl, window, cx);
            }
            CommandId::RepairMissingRepo(idx) => {
                self.open_repo_dialog(RepoDialogMode::RepairMissing(idx), window, cx);
            }
            CommandId::RemoveRepo(idx) => {
                if let Some(wt_id) = self.repos.get(idx).and_then(|r| r.worktree_id) {
                    let _ = remove_registered_repo(&self.registry, wt_id);
                }
                if idx < self.repos.len() {
                    let removed_active = idx == self.active_repo_idx;
                    self.repos.remove(idx);
                    if self.repos.is_empty() {
                        self.clear_active_repo_state(cx);
                        self.reload_repo_groups(cx);
                        cx.notify();
                    } else {
                        if self.active_repo_idx >= self.repos.len() {
                            self.active_repo_idx = 0;
                        } else if idx < self.active_repo_idx {
                            self.active_repo_idx -= 1;
                        }
                        if removed_active {
                            let active_path = self
                                .active_repo()
                                .map_or_else(String::new, |r| r.path.clone());
                            self.status_bar
                                .update(cx, |bar, cx| bar.set_worktree_path(active_path, cx));
                        }
                        self.reconfigure_auto_fetch_targets();
                        self.reload_repo_groups(cx);
                        if removed_active {
                            self.reload_project_files(cx);
                            self.refresh_active_repo(cx);
                            self.refresh_github_context(cx);
                        }
                        cx.notify();
                    }
                }
            }
            CommandId::RevealRepoInExplorer => {
                if let Some(repo) = self.active_repo() {
                    let res = reveal_in_file_manager(Path::new(&repo.path));
                    self.report_core_result(res, None, cx);
                }
            }
            CommandId::OpenRepoInTerminal => {
                if let Some(repo) = self.active_repo() {
                    let prefs = self.prefs_store.snapshot();
                    let res = open_in_terminal(Path::new(&repo.path), &prefs.external_terminal);
                    self.report_core_result(res, None, cx);
                }
            }
            CommandId::OpenRepoInEditor => {
                if let Some(repo) = self.active_repo() {
                    let prefs = self.prefs_store.snapshot();
                    let res = open_in_external_editor(
                        Path::new(&repo.path),
                        prefs.external_editor.as_deref(),
                    );
                    self.report_core_result(res, None, cx);
                }
            }
            CommandId::CopyRepoPath => {
                if let Some(repo) = self.active_repo() {
                    cx.write_to_clipboard(ClipboardItem::new_string(repo.path.clone()));
                    self.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Success, "Copied repository path", cx);
                    });
                }
            }
            CommandId::StageFile(path) => {
                if let Some(repo) = self.active_real_repo_path() {
                    self.spawn_repo_write(
                        format!("Staging {path}..."),
                        move || stage_paths(&repo, &[path]),
                        |ws, res, cx| {
                            ws.report_core_result(res, None, cx);
                            ws.refresh_active_repo(cx);
                        },
                        cx,
                    );
                }
            }
            CommandId::UnstageFile(path) => {
                if let Some(repo) = self.active_real_repo_path() {
                    self.spawn_repo_write(
                        format!("Unstaging {path}..."),
                        move || unstage_paths(&repo, &[path]),
                        |ws, res, cx| {
                            ws.report_core_result(res, None, cx);
                            ws.refresh_active_repo(cx);
                        },
                        cx,
                    );
                }
            }
            CommandId::StageAllUnstaged => {
                if let Some(repo) = self.active_real_repo_path() {
                    let paths: Vec<String> = self
                        .changes
                        .status_entries
                        .iter()
                        .filter(|e| e.has_unstaged() || e.is_untracked)
                        .map(|e| e.path.clone())
                        .collect();
                    if !paths.is_empty() {
                        self.spawn_repo_write(
                            "Staging all changes...",
                            move || stage_paths(&repo, &paths),
                            |ws, res, cx| {
                                ws.report_core_result(res, None, cx);
                                ws.refresh_active_repo(cx);
                            },
                            cx,
                        );
                    }
                }
            }
            CommandId::UnstageAllStaged => {
                if let Some(repo) = self.active_real_repo_path() {
                    let paths: Vec<String> = self
                        .changes
                        .status_entries
                        .iter()
                        .filter(|e| e.has_staged())
                        .map(|e| e.path.clone())
                        .collect();
                    if !paths.is_empty() {
                        self.spawn_repo_write(
                            "Unstaging all changes...",
                            move || unstage_paths(&repo, &paths),
                            |ws, res, cx| {
                                ws.report_core_result(res, None, cx);
                                ws.refresh_active_repo(cx);
                            },
                            cx,
                        );
                    }
                }
            }
            CommandId::CommitOnlyFile(path) => {
                self.execute_commit_with_scope(
                    Some(CommitScope::Unified {
                        include_full: vec![path],
                        include_staged_only: Vec::new(),
                    }),
                    false,
                    cx,
                );
            }
            CommandId::CommitSelectedHunks => {
                if !self.guard_diff_patch_options(cx) {
                    return true;
                }
                if let Some(diff) = self.active_working_diff.clone() {
                    let hunk_indices: Vec<usize> =
                        self.changes.selected_hunks.iter().copied().collect();
                    if !hunk_indices.is_empty() {
                        self.execute_commit_with_scope(
                            Some(CommitScope::SelectedHunks {
                                path: diff.path,
                                hunk_indices,
                            }),
                            false,
                            cx,
                        );
                    }
                }
            }
            CommandId::StageSelectedHunks => {
                self.apply_selected_hunks(true, cx);
            }
            CommandId::UnstageSelectedHunks => {
                self.apply_selected_hunks(false, cx);
            }
            CommandId::DiscardFileConfirm(path) => {
                let locale = active_locale();
                self.overlay = Some(ActiveOverlay::ConfirmDialog(
                    crate::components::overlays::ConfirmDialogSpec {
                        severity: crate::components::overlays::ConfirmSeverity::Danger,
                        title: if locale == Locale::Tr {
                            "Dosya Değişikliklerini Geri Al".to_string()
                        } else {
                            "Discard File Changes".to_string()
                        },
                        message: if locale == Locale::Tr {
                            format!("`{path}` içindeki kaydedilmemiş değişiklikler silinecek.")
                        } else {
                            format!(
                                "Uncommitted changes in `{path}` will be permanently discarded."
                            )
                        },
                        target_summary: Some(path.clone()),
                        safety_note: None,
                        confirm_label: if locale == Locale::Tr {
                            "Geri Al".to_string()
                        } else {
                            "Discard".to_string()
                        },
                        on_confirm: CommandId::ExecuteDiscardFile(path),
                    },
                ));
            }
            CommandId::ExecuteDiscardHunk {
                path,
                hunk_index,
                expected_diff_fingerprint,
            } => {
                self.execute_discard_hunk_with_undo(
                    path,
                    hunk_index,
                    expected_diff_fingerprint,
                    cx,
                );
            }
            CommandId::ExecuteDiscardFile(path) => {
                if let Some(repo) = self.active_real_repo_path()
                    && let Some(entry) = self
                        .changes
                        .status_entries
                        .iter()
                        .find(|e| e.path == path)
                        .cloned()
                {
                    let msg = format!("Discarded {path}");
                    self.spawn_repo_write(
                        format!("Discarding {path}..."),
                        move || discard_paths(&repo, &[entry], true),
                        move |ws, res, cx| {
                            ws.report_core_result(res, Some(msg), cx);
                            ws.refresh_active_repo(cx);
                        },
                        cx,
                    );
                }
            }
            CommandId::AddFileToGitignore { path, by_extension } => {
                if let Some(repo) = self.active_real_repo_path() {
                    let repo_for_check = repo.clone();
                    self.spawn_repo_write(
                        format!("Updating .gitignore for {path}..."),
                        move || add_to_gitignore(&repo, &path, by_extension),
                        move |ws, res, cx| match res {
                            Ok(pattern) => {
                                ws.status_bar.update(cx, |bar, cx| {
                                    bar.push_notice(
                                        NoticeLevel::Success,
                                        format!("Added `{pattern}` to .gitignore"),
                                        cx,
                                    );
                                });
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
            CommandId::ViewFileHistory(path) => {
                self.open_file_history_or_blame(&path, false, cx);
            }
            CommandId::OpenFileInEditor(path) => {
                if let Some(repo) = self.active_real_repo_path() {
                    let prefs = self.prefs_store.snapshot();
                    let res = open_in_external_editor(
                        &repo.join(&path),
                        prefs.external_editor.as_deref(),
                    );
                    self.report_core_result(res, None, cx);
                }
            }
            CommandId::RevealFileInExplorer(path) => {
                if let Some(repo) = self.active_real_repo_path() {
                    let res = reveal_in_file_manager(&repo.join(&path));
                    self.report_core_result(res, None, cx);
                }
            }
            CommandId::CopyFilePath(path) => {
                let full = self
                    .active_real_repo_path()
                    .map_or_else(|| path.clone(), |r| r.join(&path).display().to_string());
                cx.write_to_clipboard(ClipboardItem::new_string(full));
                self.status_bar.update(cx, |bar, cx| {
                    bar.push_notice(NoticeLevel::Success, "Copied file path", cx);
                });
            }
            CommandId::UndoLastCommit => {
                let locale = active_locale();
                let target_summary = self
                    .history
                    .commits
                    .first()
                    .map(|c| format!("{} — {}", c.short_sha, c.summary))
                    .or_else(|| {
                        self.active_head_oid
                            .as_deref()
                            .map(|h| h.chars().take(7).collect())
                    });
                self.overlay = Some(ActiveOverlay::ConfirmDialog(
                    crate::components::overlays::ConfirmDialogSpec {
                        severity: crate::components::overlays::ConfirmSeverity::Warning,
                        title: if locale == Locale::Tr {
                            "Son Commit'i Geri Al".to_string()
                        } else {
                            "Undo Last Commit".to_string()
                        },
                        message: if locale == Locale::Tr {
                            "HEAD bir önceki commit'e yumuşak (soft) olarak sıfırlanacak (`git reset --soft HEAD^`)."
                                .to_string()
                        } else {
                            "Reset HEAD softly to the previous commit (`git reset --soft HEAD^`)."
                                .to_string()
                        },
                        target_summary,
                        safety_note: Some(
                            if locale == Locale::Tr {
                                "Dosya değişiklikleriniz stage edilmiş olarak korunur ve commit mesajı kutuya geri doldurulur."
                            } else {
                                "Your file changes remain staged and the commit message is restored to the commit box."
                            }
                            .to_string(),
                        ),
                        confirm_label: if locale == Locale::Tr {
                            "Commit'i Geri Al".to_string()
                        } else {
                            "Undo Commit".to_string()
                        },
                        on_confirm: CommandId::ExecuteUndoLastCommit,
                    },
                ));
            }
            CommandId::ExecuteUndoLastCommit => {
                self.execute_undo_last_commit(cx);
            }
            CommandId::OpenCreateBranchDialog => {
                self.open_branch_dialog(
                    BranchDialogMode::CreateBranch {
                        initial_name: None,
                        start_point: None,
                    },
                    window,
                    cx,
                );
            }
            CommandId::OpenCreateBranchAtCommit(sha) => {
                self.open_branch_dialog(
                    BranchDialogMode::CreateBranch {
                        initial_name: None,
                        start_point: Some(sha),
                    },
                    window,
                    cx,
                );
            }
            CommandId::OpenCreateBranchFromRemote(remote_ref) => {
                let suggested = remote_ref
                    .split_once('/')
                    .map(|(_, rest)| rest.to_string())
                    .filter(|s| !s.is_empty());
                self.open_branch_dialog(
                    BranchDialogMode::CreateBranch {
                        initial_name: suggested,
                        start_point: Some(remote_ref),
                    },
                    window,
                    cx,
                );
            }
            CommandId::OpenCreateTagDialog => {
                let target_sha = self.selected_commit().map(|c| c.sha.clone());
                self.open_branch_dialog(BranchDialogMode::CreateTag { target_sha }, window, cx);
            }
            CommandId::OpenCreateTagAtCommit(sha) => {
                self.open_branch_dialog(
                    BranchDialogMode::CreateTag {
                        target_sha: Some(sha),
                    },
                    window,
                    cx,
                );
            }
            CommandId::SetBranchUpstream { branch, upstream } => {
                if let Some(repo) = self.active_real_repo_path() {
                    let msg = match &upstream {
                        Some(u) => format!("Upstream for `{branch}` → {u}"),
                        None => format!("Unset upstream for `{branch}`"),
                    };
                    self.spawn_repo_write(
                        format!("Updating upstream for {branch}..."),
                        move || set_branch_upstream(&repo, &branch, upstream.as_deref()),
                        move |ws, res, cx| {
                            ws.report_core_result(res, Some(msg), cx);
                            ws.refresh_active_repo(cx);
                        },
                        cx,
                    );
                }
            }
            CommandId::FastForwardBranchInPlace(branch) => {
                if let Some(repo) = self.active_real_repo_path() {
                    self.spawn_repo_write(
                        format!("Fast-forwarding {branch}..."),
                        move || fast_forward_branch_in_place(&repo, &branch),
                        |ws, res, cx| match res {
                            Ok(msg) => {
                                ws.status_bar.update(cx, |bar, cx| {
                                    bar.push_notice(NoticeLevel::Success, msg, cx);
                                });
                                ws.refresh_active_repo(cx);
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            CommandId::PushBranchInPlace(branch) => {
                if let Some(repo) = self.active_real_repo_path() {
                    let label = branch.clone();
                    self.run_progress_git_op(
                        SyncActivity::Pushing {
                            percent: 0,
                            detail: format!("Pushing {label}..."),
                        },
                        move |cancel, on_progress| {
                            push_branch_in_place(&repo, &branch, None, Some(&cancel), on_progress)
                        },
                        |percent, detail| SyncActivity::Pushing { percent, detail },
                        |ws, res, cx| match res {
                            Ok(msg) => {
                                ws.status_bar.update(cx, |bar, cx| {
                                    bar.push_notice(NoticeLevel::Success, msg, cx);
                                });
                                ws.refresh_active_repo(cx);
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            CommandId::DeleteBranchConfirm(name) => {
                let locale = active_locale();
                self.overlay = Some(ActiveOverlay::ConfirmDialog(
                    crate::components::overlays::ConfirmDialogSpec {
                        severity: crate::components::overlays::ConfirmSeverity::Danger,
                        title: if locale == Locale::Tr {
                            "Branch Sil (-d)".to_string()
                        } else {
                            "Delete Branch (-d)".to_string()
                        },
                        message: format!("Delete local branch `{name}`?"),
                        target_summary: Some(name.clone()),
                        safety_note: None,
                        confirm_label: if locale == Locale::Tr {
                            "Sil".to_string()
                        } else {
                            "Delete".to_string()
                        },
                        on_confirm: CommandId::ExecuteDeleteBranch { name, force: false },
                    },
                ));
            }
            CommandId::DeleteBranchForceConfirm(name) => {
                let locale = active_locale();
                self.overlay = Some(ActiveOverlay::ConfirmDialog(
                    crate::components::overlays::ConfirmDialogSpec {
                        severity: crate::components::overlays::ConfirmSeverity::Danger,
                        title: if locale == Locale::Tr {
                            "Branch Zorla Sil (-D)".to_string()
                        } else {
                            "Force Delete Branch (-D)".to_string()
                        },
                        message: if locale == Locale::Tr {
                            format!(
                                "Birleştirilmemiş olsa bile `{name}` yerel dalı zorla silinecek."
                            )
                        } else {
                            format!("Force delete local branch `{name}` even if unmerged?")
                        },
                        target_summary: Some(name.clone()),
                        safety_note: None,
                        confirm_label: if locale == Locale::Tr {
                            "Zorla Sil (-D)".to_string()
                        } else {
                            "Force Delete".to_string()
                        },
                        on_confirm: CommandId::ExecuteDeleteBranch { name, force: true },
                    },
                ));
            }
            CommandId::ExecuteDeleteBranch { name, force } => {
                if let Some(repo) = self.active_real_repo_path() {
                    let msg = format!("Deleted branch {name}");
                    self.spawn_repo_write(
                        format!("Deleting branch {name}..."),
                        move || delete_branch(&repo, &name, force, None),
                        move |ws, res, cx| {
                            ws.report_core_result(res, Some(msg), cx);
                            ws.refresh_active_repo(cx);
                        },
                        cx,
                    );
                }
            }
            CommandId::DeleteRemoteBranchConfirm(remote_ref) => {
                let locale = active_locale();
                self.overlay = Some(ActiveOverlay::ConfirmDialog(
                    crate::components::overlays::ConfirmDialogSpec {
                        severity: crate::components::overlays::ConfirmSeverity::Danger,
                        title: if locale == Locale::Tr {
                            "Uzak Branch'i Sil".to_string()
                        } else {
                            "Delete Remote Branch".to_string()
                        },
                        message: if locale == Locale::Tr {
                            format!("`{remote_ref}` uzak sunucudan kalıcı olarak silinecek.")
                        } else {
                            format!("Permanently delete `{remote_ref}` from the remote server?")
                        },
                        target_summary: Some(remote_ref.clone()),
                        safety_note: None,
                        confirm_label: if locale == Locale::Tr {
                            "Uzaktan Sil".to_string()
                        } else {
                            "Delete Remote".to_string()
                        },
                        on_confirm: CommandId::ExecuteDeleteRemoteBranch(remote_ref),
                    },
                ));
            }
            CommandId::ExecuteDeleteRemoteBranch(remote_ref) => {
                if let Some(repo) = self.active_real_repo_path() {
                    self.spawn_repo_write(
                        format!("Deleting remote branch {remote_ref}..."),
                        move || delete_remote_branch(&repo, &remote_ref),
                        |ws, res, cx| match res {
                            Ok(msg) => {
                                ws.status_bar.update(cx, |bar, cx| {
                                    bar.push_notice(NoticeLevel::Success, msg, cx);
                                });
                                ws.refresh_active_repo(cx);
                            }
                            Err(err) => ws.report_core_error(&err, cx),
                        },
                        cx,
                    );
                }
            }
            CommandId::DeleteTagConfirm(name) => {
                self.overlay = Some(ActiveOverlay::ConfirmDialog(
                    crate::components::overlays::ConfirmDialogSpec {
                        severity: crate::components::overlays::ConfirmSeverity::Danger,
                        title: "Delete Tag".to_string(),
                        message: format!("Delete local tag `{name}`?"),
                        target_summary: Some(name.clone()),
                        safety_note: None,
                        confirm_label: "Delete".to_string(),
                        on_confirm: CommandId::ExecuteDeleteTag(name),
                    },
                ));
            }
            CommandId::ExecuteDeleteTag(name) => {
                if let Some(repo) = self.active_real_repo_path() {
                    let msg = format!("Deleted tag {name}");
                    self.spawn_repo_write(
                        format!("Deleting tag {name}..."),
                        move || delete_tag(&repo, &name, None),
                        move |ws, res, cx| {
                            ws.report_core_result(res, Some(msg), cx);
                            ws.refresh_active_repo(cx);
                        },
                        cx,
                    );
                }
            }
            CommandId::PushTag(name) => {
                if let Some(repo) = self.active_real_repo_path() {
                    if self.remotes.is_empty() {
                        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.push_tag_probe);
                        let repo_for_check = repo.clone();
                        cx.spawn(async move |this, cx| {
                            let remote_names = cx
                                .background_executor()
                                .spawn(async move { configured_remotes(&repo) })
                                .await;
                            let _ = this.update(cx, |ws, cx| {
                                if ws.async_seqs.push_tag_probe != seq
                                    || ws.active_real_repo_path().as_deref()
                                        != Some(repo_for_check.as_path())
                                {
                                    return;
                                }
                                if remote_names.is_empty() {
                                    ws.status_bar.update(cx, |bar, cx| {
                                        bar.push_notice(
                                            NoticeLevel::Warning,
                                            "No configured Git remote found to push tag",
                                            cx,
                                        );
                                    });
                                } else if remote_names.len() == 1 {
                                    let remote = remote_names[0].clone();
                                    let msg = format!("Pushed tag `{name}` → {remote}");
                                    let repo_for_push = repo_for_check.clone();
                                    ws.spawn_repo_write(
                                        format!("Pushing tag {name} to {remote}..."),
                                        move || push_tag(&repo_for_push, &remote, &name),
                                        move |ws, res, cx| {
                                            ws.report_core_result(res, Some(msg), cx);
                                        },
                                        cx,
                                    );
                                } else {
                                    let default_remote = remote_names
                                        .iter()
                                        .find(|r| r.as_str() == "origin")
                                        .cloned()
                                        .unwrap_or_else(|| remote_names[0].clone());
                                    ws.overlay = Some(ActiveOverlay::PushTagDialog {
                                        tag: name,
                                        remotes: remote_names,
                                        selected_remote: default_remote,
                                    });
                                }
                                cx.notify();
                            });
                        })
                        .detach();
                    } else {
                        let remote_names: Vec<String> =
                            self.remotes.iter().map(|r| r.name.clone()).collect();
                        if remote_names.len() == 1 {
                            let remote = remote_names[0].clone();
                            self.execute_command(
                                CommandId::ExecutePushTag { tag: name, remote },
                                window,
                                cx,
                            );
                        } else {
                            let default_remote = remote_names
                                .iter()
                                .find(|r| r.as_str() == "origin")
                                .cloned()
                                .unwrap_or_else(|| remote_names[0].clone());
                            self.overlay = Some(ActiveOverlay::PushTagDialog {
                                tag: name,
                                remotes: remote_names,
                                selected_remote: default_remote,
                            });
                        }
                    }
                }
            }
            CommandId::ExecutePushTag { tag, remote } => {
                if let Some(repo) = self.active_real_repo_path() {
                    let msg = format!("Pushed tag `{tag}` → {remote}");
                    self.spawn_repo_write(
                        format!("Pushing tag {tag} to {remote}..."),
                        move || push_tag(&repo, &remote, &tag),
                        move |ws, res, cx| {
                            ws.report_core_result(res, Some(msg), cx);
                        },
                        cx,
                    );
                }
            }
            CommandId::SetHistoryScope(scope) => {
                self.history.scope = scope;
                self.reload_commit_history(false, cx);
            }
            CommandId::PullActive => self.start_async_pull(PullStrategy::Automatic, cx),
            CommandId::ExecutePull(strategy) => {
                self.start_async_pull(strategy, cx);
            }
            CommandId::OpenSmartPushDialog(up_to_commit) => {
                self.open_smart_push_dialog(up_to_commit, cx);
            }
            CommandId::ExecuteSmartPush {
                repo_path,
                plan,
                force_with_lease,
                up_to_commit,
            } => {
                self.start_async_push(Some(repo_path), *plan, force_with_lease, up_to_commit, cx);
            }
            CommandId::CancelActiveSync => {
                if let Some(cancel) = self.active_cancel.take() {
                    cancel.cancel();
                    self.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Warning, "Cancelling Git operation...", cx);
                    });
                }
            }
            CommandId::CheckoutDirtyCarry(branch) => {
                self.perform_branch_checkout(&branch, CheckoutDirtyStrategy::CarryChanges, cx);
            }
            CommandId::CheckoutDirtyStash(branch) => {
                self.perform_branch_checkout(&branch, CheckoutDirtyStrategy::StashAndSwitch, cx);
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn report_core_result<T>(
        &self,
        res: gitrust_core::CoreResult<T>,
        success_msg: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match res {
            Ok(_) => {
                if let Some(msg) = success_msg {
                    self.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Success, msg, cx);
                    });
                }
            }
            Err(err) => self.report_core_error(&err, cx),
        }
    }

    pub(crate) fn report_core_error(&self, err: &gitrust_core::CoreError, cx: &mut Context<Self>) {
        let msg = err.user_message(active_locale());
        self.status_bar
            .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Error, msg, cx));
    }

    /// Renders local Git workflow modal dialogs (`RepoDialog`, `PullStrategyDialog`,
    /// `SmartPushDialog`, `BranchDialog`).
    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_git_modal(
        &self,
        overlay: &ActiveOverlay,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let palette = active_palette();
        let locale = active_locale();

        match overlay {
            ActiveOverlay::RepoDialog {
                mode,
                primary_input,
                secondary_input,
                ..
            } => {
                let mode = *mode;
                let primary_input = primary_input.clone();
                let secondary_input = secondary_input.clone();
                let (title, show_second, btn_label) = match mode {
                    RepoDialogMode::AddLocal => (
                        if locale == Locale::Tr {
                            "Yerel Depo Ekle"
                        } else {
                            "Add Local Repository"
                        },
                        false,
                        if locale == Locale::Tr {
                            "Depoyu Ekle"
                        } else {
                            "Add Repo"
                        },
                    ),
                    RepoDialogMode::InitNew => (
                        if locale == Locale::Tr {
                            "Yeni Git Deposu Başlat (git init)"
                        } else {
                            "Initialize New Repository"
                        },
                        true,
                        if locale == Locale::Tr {
                            "Başlat ve Ekle"
                        } else {
                            "Init & Add"
                        },
                    ),
                    RepoDialogMode::CloneUrl => (
                        if locale == Locale::Tr {
                            "URL'den Depo Klonla"
                        } else {
                            "Clone Repository from URL"
                        },
                        true,
                        if locale == Locale::Tr {
                            "Klonla"
                        } else {
                            "Clone"
                        },
                    ),
                    RepoDialogMode::RepairMissing(_) => (
                        if locale == Locale::Tr {
                            "Depo Yolunu Onar / Yeniden Bağla"
                        } else {
                            "Repair / Re-link Repository Path"
                        },
                        false,
                        if locale == Locale::Tr {
                            "Yolu Onar"
                        } else {
                            "Repair Path"
                        },
                    ),
                };

                let browse_label = if locale == Locale::Tr {
                    "Gözat…"
                } else {
                    "Browse…"
                };
                let is_clone = matches!(mode, RepoDialogMode::CloneUrl);
                let primary_for_browse = primary_input.clone();
                let secondary_for_browse = secondary_input.clone();
                let url_for_clone_browse = primary_input.clone();

                Some(
                    modal_backdrop(cx)
                        .child(
                            modal_card(490.0)
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(div().flex_1().min_w_0().child(primary_input))
                                        .when(!is_clone, |el| {
                                            el.child(
                                                div()
                                                    .id("repo-dlg-browse-primary")
                                                    .flex_shrink_0()
                                                    .px(px(9.0))
                                                    .py(px(5.0))
                                                    .rounded(px(5.0))
                                                    .bg(palette.card.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .hover(|s| s.bg(palette.hover.gpui()))
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(move |_this, _, _, cx| {
                                                            Self::pick_native_directory_into(
                                                                "Select Repository Folder",
                                                                primary_for_browse.clone(),
                                                                None,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                    .child(browse_label),
                                            )
                                        }),
                                )
                                .when(show_second, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div().flex_1().min_w_0().child(secondary_input),
                                            )
                                            .when(is_clone, |row| {
                                                row.child(
                                                    div()
                                                        .id("repo-dlg-browse-dest")
                                                        .flex_shrink_0()
                                                        .px(px(9.0))
                                                        .py(px(5.0))
                                                        .rounded(px(5.0))
                                                        .bg(palette.card.gpui())
                                                        .border_1()
                                                        .border_color(palette.border.gpui())
                                                        .hover(|s| s.bg(palette.hover.gpui()))
                                                        .text_xs()
                                                        .text_color(palette.text.gpui())
                                                        .cursor_pointer()
                                                        .on_click(cx.listener(move |_this, _, _, cx| {
                                                                Self::pick_native_directory_into(
                                                                    "Select Clone Destination Folder",
                                                                    secondary_for_browse.clone(),
                                                                    Some(
                                                                        url_for_clone_browse.clone(),
                                                                    ),
                                                                    cx,
                                                                );
                                                            }),
                                                        )
                                                        .child(browse_label),
                                                )
                                            }),
                                    )
                                })
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(modal_cancel_btn(cx))
                                        .child(
                                            div()
                                                .id("repo-dlg-submit")
                                                .px(px(12.0))
                                                .py(px(6.0))
                                                .rounded(px(6.0))
                                                .bg(palette.primary.gpui())
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.submit_repo_dialog(mode, cx);
                                                    }),
                                                )
                                                .child(btn_label),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::PullStrategyDialog {
                selected,
                behind,
                branch,
            } => {
                let selected = *selected;
                let behind = *behind;
                let options = [
                    (
                        PullStrategy::FastForwardOnly,
                        "Fast-Forward Only (--ff-only)",
                        if locale == Locale::Tr {
                            "Varsayılan güvenli mod: ayrışma varsa beklenmedik merge commit oluşturmaz."
                        } else {
                            "Safe default: never creates an unintended merge commit if diverged."
                        },
                    ),
                    (
                        PullStrategy::Merge,
                        "Merge (--no-rebase)",
                        if locale == Locale::Tr {
                            "Uzak değişiklikleri 3 yollu merge ile birleştirir."
                        } else {
                            "Integrates remote commits via a standard 3-way merge."
                        },
                    ),
                    (
                        PullStrategy::RebaseAutostash,
                        "Rebase + Autostash (--rebase --autostash)",
                        if locale == Locale::Tr {
                            "Yerel commit'leri upstream üzerine taşır; kirli çalışma ağacını güvenle stash'ler."
                        } else {
                            "Replays local commits onto upstream while safely auto-stashing dirty edits."
                        },
                    ),
                ];

                let mut opt_col = div().flex().flex_col().gap(px(4.0));
                for (i, (strat, title, desc)) in options.into_iter().enumerate() {
                    let active = strat == selected;
                    let b_clone = branch.clone();
                    opt_col = opt_col.child(
                        div()
                            .id(("pull-strat-opt", i))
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
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.overlay = Some(ActiveOverlay::PullStrategyDialog {
                                    selected: strat,
                                    behind,
                                    branch: b_clone.clone(),
                                });
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.text.gpui())
                                    .child(format!("{} {title}", if active { "●" } else { "○" })),
                            )
                            .child(div().text_xs().text_color(palette.muted.gpui()).child(desc)),
                    );
                }

                Some(
                    modal_backdrop(cx)
                        .child(
                            modal_card(460.0)
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .child(format!(
                                            "{} · {branch} (↓{behind})",
                                            if locale == Locale::Tr {
                                                "Pull Stratejisi"
                                            } else {
                                                "Pull Strategy"
                                            }
                                        )),
                                )
                                .child(opt_col)
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(modal_cancel_btn(cx))
                                        .child(
                                            div()
                                                .id("pull-strat-exec")
                                                .px(px(12.0))
                                                .py(px(6.0))
                                                .rounded(px(6.0))
                                                .bg(palette.primary.gpui())
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.execute_command(
                                                            CommandId::ExecutePull(selected),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                                .child("Pull"),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::SmartPushDialog {
                plan,
                force_with_lease,
                ..
            } => {
                let force_with_lease = *force_with_lease;
                let target_line = format!(
                    "{} → {}/{}",
                    plan.local_branch, plan.push_remote, plan.target_branch
                );
                let mut commits_col = div()
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(palette.chrome.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(3.0));
                if plan.outgoing_commits.is_empty() {
                    commits_col =
                        commits_col.child(div().text_xs().text_color(palette.subtle.gpui()).child(
                            if locale == Locale::Tr {
                                "Gönderilecek yeni commit yok (veya yeni uzak dal)."
                            } else {
                                "No outgoing commits (or publishing a new remote branch)."
                            },
                        ));
                } else {
                    for c in plan.outgoing_commits.iter().take(6) {
                        commits_col = commits_col.child(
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

                Some(
                    modal_backdrop(cx)
                        .child(
                            modal_card(480.0)
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .child(if locale == Locale::Tr {
                                            "Akıllı Push Onayı"
                                        } else {
                                            "Smart Push Confirmation"
                                        }),
                                )
                                .child(
                                    div()
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .rounded(px(6.0))
                                        .bg(palette.card.gpui())
                                        .font_family(crate::theme::active_code_font())
                                        .text_xs()
                                        .text_color(palette.primary.gpui())
                                        .child(target_line),
                                )
                                .when(plan.push_remote_differs_from_pull, |el| {
                                    let pull_up = plan
                                        .pull_upstream
                                        .clone()
                                        .unwrap_or_else(|| "none".to_string());
                                    el.child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(5.0))
                                            .rounded(px(6.0))
                                            .bg(palette.select_soft.gpui())
                                            .border_1()
                                            .border_color(palette.warning.gpui())
                                            .text_xs()
                                            .text_color(palette.warning.gpui())
                                            .child(format!(
                                                "⚠ Fork Push: pushRemote=`{}` ≠ pull upstream=`{pull_up}`",
                                                plan.push_remote
                                            )),
                                    )
                                })
                                .child(commits_col)
                                .child(
                                    div()
                                        .id("smart-push-lease-toggle")
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .rounded(px(6.0))
                                        .bg(if force_with_lease {
                                            palette.select_soft.gpui()
                                        } else {
                                            palette.card.gpui()
                                        })
                                        .border_1()
                                        .border_color(if force_with_lease {
                                            palette.warning.gpui()
                                        } else {
                                            palette.border.gpui()
                                        })
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(ActiveOverlay::SmartPushDialog {
                                                    force_with_lease,
                                                    ..
                                                }) = &mut this.overlay
                                                {
                                                    *force_with_lease = !*force_with_lease;
                                                }
                                                cx.notify();
                                            }),
                                        )
                                        .child(format!(
                                            "{} --force-with-lease (OID-locked: {})",
                                            if force_with_lease { "✓" } else { "○" },
                                            plan.expected_remote_oid
                                                .as_deref()
                                                .map_or("new", |s| &s[..7.min(s.len())])
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(modal_cancel_btn(cx))
                                        .child(
                                            div()
                                                .id("smart-push-confirm")
                                                .px(px(12.0))
                                                .py(px(6.0))
                                                .rounded(px(6.0))
                                                .bg(if force_with_lease {
                                                    palette.warning.gpui()
                                                } else {
                                                    palette.primary.gpui()
                                                })
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                        if let Some(
                                                            ActiveOverlay::SmartPushDialog {
                                                                repo_path,
                                                                plan,
                                                                force_with_lease,
                                                                up_to_commit,
                                                            },
                                                        ) = this.take_overlay()
                                                        {
                                                            this.execute_command(
                                                                CommandId::ExecuteSmartPush {
                                                                    repo_path,
                                                                    plan: Box::new(plan),
                                                                    force_with_lease,
                                                                    up_to_commit,
                                                                },
                                                                window,
                                                                cx,
                                                            );
                                                        }
                                                    }),
                                                )
                                                .child("Push"),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::BranchDialog {
                mode,
                primary_input,
                secondary_input,
            } => {
                let primary_input = primary_input.clone();
                let secondary_input = secondary_input.clone();
                if let BranchDialogMode::DirtyCheckout {
                    target_branch,
                    dirty_count,
                } = &mode
                {
                    let b_carry = target_branch.clone();
                    let b_stash = target_branch.clone();
                    Some(
                        modal_backdrop(cx)
                            .child(
                                modal_card(440.0)
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(palette.warning.gpui())
                                            .child(if locale == Locale::Tr {
                                                "Kirli Çalışma Ağacı — Branch Değiştirme"
                                            } else {
                                                "Uncommitted Changes — Switch Branch"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.text.gpui())
                                            .child(if locale == Locale::Tr {
                                                format!(
                                                    "`{target_branch}` dalına geçmeden önce {dirty_count} değiştirilmiş dosya var."
                                                )
                                            } else {
                                                format!(
                                                    "{dirty_count} file(s) modified before switching to `{target_branch}`."
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .justify_end()
                                            .gap(px(8.0))
                                            .child(modal_cancel_btn(cx))
                                            .child(
                                                div()
                                                    .id("dirty-co-carry")
                                                    .px(px(10.0))
                                                    .py(px(6.0))
                                                    .rounded(px(6.0))
                                                    .bg(palette.card.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(move |this, _, window, cx| {
                                                            this.execute_command(
                                                                CommandId::CheckoutDirtyCarry(
                                                                    b_carry.clone(),
                                                                ),
                                                                window,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                    .child(if locale == Locale::Tr {
                                                        "Değişiklikleri Taşı"
                                                    } else {
                                                        "Carry Changes"
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .id("dirty-co-stash")
                                                    .px(px(10.0))
                                                    .py(px(6.0))
                                                    .rounded(px(6.0))
                                                    .bg(palette.primary.gpui())
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(palette.primary_text.gpui())
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(move |this, _, window, cx| {
                                                            this.execute_command(
                                                                CommandId::CheckoutDirtyStash(
                                                                    b_stash.clone(),
                                                                ),
                                                                window,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                    .child(if locale == Locale::Tr {
                                                        "Stash Al ve Geç"
                                                    } else {
                                                        "Stash & Switch"
                                                    }),
                                            ),
                                    ),
                            )
                            .into_any_element(),
                    )
                } else {
                    let (title, show_second) = match &mode {
                        BranchDialogMode::CreateBranch { .. } => (
                            if locale == Locale::Tr {
                                "Yeni Branch Oluştur"
                            } else {
                                "Create Branch"
                            },
                            true,
                        ),
                        BranchDialogMode::RenameBranch { .. } => (
                            if locale == Locale::Tr {
                                "Branch Yeniden Adlandır"
                            } else {
                                "Rename Branch"
                            },
                            false,
                        ),
                        BranchDialogMode::CreateTag { .. } => (
                            if locale == Locale::Tr {
                                "Yeni Etiket (Tag) Oluştur"
                            } else {
                                "Create Tag"
                            },
                            true,
                        ),
                        BranchDialogMode::DirtyCheckout { .. } => ("", false),
                    };
                    let mode_submit = mode.clone();
                    Some(
                        modal_backdrop(cx)
                            .child(
                                modal_card(440.0)
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(palette.text.gpui())
                                            .child(title),
                                    )
                                    .child(primary_input)
                                    .when(show_second, |el| el.child(secondary_input))
                                    .child(
                                        div()
                                            .flex()
                                            .justify_end()
                                            .gap(px(8.0))
                                            .child(modal_cancel_btn(cx))
                                            .child(
                                                div()
                                                    .id("branch-dlg-submit")
                                                    .px(px(12.0))
                                                    .py(px(6.0))
                                                    .rounded(px(6.0))
                                                    .bg(palette.primary.gpui())
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(palette.primary_text.gpui())
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.submit_branch_dialog(
                                                            mode_submit.clone(),
                                                            cx,
                                                        );
                                                    }))
                                                    .child(if locale == Locale::Tr {
                                                        "Uygula"
                                                    } else {
                                                        "Apply"
                                                    }),
                                            ),
                                    ),
                            )
                            .into_any_element(),
                    )
                }
            }
            ActiveOverlay::CommitReviewDialog {
                preview, and_push, ..
            } => {
                let and_push = *and_push;
                let is_tr = locale == Locale::Tr;
                let mut files_col = div()
                    .id("commit-review-files")
                    .max_h(px(180.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.0));
                if preview.files.is_empty() {
                    files_col =
                        files_col.child(div().text_xs().text_color(palette.subtle.gpui()).child(
                            if is_tr {
                                "Dosya değişikliği yok (yalnızca mesaj güncellemesi)"
                            } else {
                                "No file changes (message-only update)"
                            },
                        ));
                } else {
                    for f in &preview.files {
                        files_col = files_col.child(
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.card.gpui())
                                .font_family(crate::theme::active_code_font())
                                .text_xs()
                                .text_color(palette.text.gpui())
                                .truncate()
                                .child(f.clone()),
                        );
                    }
                }
                Some(
                    modal_backdrop(cx)
                        .child(
                            modal_card(460.0)
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .child(if is_tr {
                                            "Commit Önizleme ve Onay"
                                        } else {
                                            "Pre-Commit Review"
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(6.0))
                                        .text_xs()
                                        .font_family(crate::theme::active_code_font())
                                        .child(
                                            div()
                                                .px(px(6.0))
                                                .py(px(2.0))
                                                .rounded(px(4.0))
                                                .bg(palette.select_soft.gpui())
                                                .text_color(palette.primary.gpui())
                                                .child(format!("⎇ {}", preview.branch)),
                                        )
                                        .child(
                                            div()
                                                .px(px(6.0))
                                                .py(px(2.0))
                                                .rounded(px(4.0))
                                                .bg(palette.card.gpui())
                                                .text_color(palette.muted.gpui())
                                                .child(preview.scope_label.clone()),
                                        )
                                        .when_some(
                                            preview.amend_target_short.as_ref(),
                                            |el, sha| {
                                                el.child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(2.0))
                                                        .rounded(px(4.0))
                                                        .bg(palette.card.gpui())
                                                        .text_color(palette.warning.gpui())
                                                        .child(format!("Amend {sha}")),
                                                )
                                            },
                                        ),
                                )
                                .child(
                                    div()
                                        .p(px(8.0))
                                        .rounded(px(6.0))
                                        .bg(palette.chrome.gpui())
                                        .border_1()
                                        .border_color(palette.border.gpui())
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.text.gpui())
                                        .child(preview.summary.clone()),
                                )
                                .child(files_col)
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .pt(px(4.0))
                                        .child(modal_cancel_btn(cx))
                                        .child(
                                            div()
                                                .id("commit-review-confirm")
                                                .px(px(12.0))
                                                .py(px(5.0))
                                                .rounded(px(5.0))
                                                .bg(palette.primary.gpui())
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(
                                                        ActiveOverlay::CommitReviewDialog {
                                                            repo_path,
                                                            request,
                                                            and_push,
                                                            ..
                                                        },
                                                    ) = this.take_overlay()
                                                    {
                                                        this.execute_commit_request_now(
                                                            *request,
                                                            and_push,
                                                            Some(repo_path),
                                                            cx,
                                                        );
                                                    }
                                                }))
                                                .child(if and_push {
                                                    "Commit & Push"
                                                } else if is_tr {
                                                    "Commit Oluştur"
                                                } else {
                                                    "Create Commit"
                                                }),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::ExtractCommitFileDialog {
                commit_sha,
                path,
                message_input,
            } => {
                let message_input = message_input.clone();
                let is_tr = locale == Locale::Tr;
                let short_sha: String = commit_sha.chars().take(7).collect();
                let sha_submit = commit_sha.clone();
                let path_submit = path.clone();
                let msg_input_submit = message_input.clone();
                Some(
                    modal_backdrop(cx)
                        .child(
                            modal_card(440.0)
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .child(if is_tr {
                                            "Değişikliği Ayrı Commit'e Ayır"
                                        } else {
                                            "Extract Selected Changes to Separate Commit"
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.muted.gpui())
                                        .child(format!("{short_sha} · {path}")),
                                )
                                .child(message_input)
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .pt(px(4.0))
                                        .child(modal_cancel_btn(cx))
                                        .child(
                                            div()
                                                .id("extract-commit-file-confirm")
                                                .px(px(12.0))
                                                .py(px(5.0))
                                                .rounded(px(5.0))
                                                .bg(palette.primary.gpui())
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                        let msg = msg_input_submit
                                                            .read(cx)
                                                            .text()
                                                            .trim()
                                                            .to_string();
                                                        if msg.is_empty() {
                                                            return;
                                                        }
                                                        this.clear_overlay();
                                                        let Some(repo) =
                                                            this.active_real_repo_path()
                                                        else {
                                                            return;
                                                        };
                                                        let sha = sha_submit.clone();
                                                        let p = path_submit.clone();
                                                        this.run_repo_mutation(
                                                            "Extract commit file",
                                                            move || {
                                                                let out = gitrust_core::extract_commit_files_to_new_commit(
                                                                    &repo,
                                                                    &sha,
                                                                    &[p],
                                                                    &msg,
                                                                )?;
                                                                Ok(format!(
                                                                    "Extracted into commit {}",
                                                                    out.extracted_commit_oid
                                                                        .chars()
                                                                        .take(7)
                                                                        .collect::<String>()
                                                                ))
                                                            },
                                                            cx,
                                                        );
                                                    }),
                                                )
                                                .child(if is_tr { "Ayır" } else { "Extract" }),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::PushTagDialog {
                tag,
                remotes,
                selected_remote,
            } => {
                let fallback_remotes: Vec<String>;
                let remote_names: &[String] = if remotes.is_empty() {
                    fallback_remotes = self.remotes.iter().map(|r| r.name.clone()).collect();
                    &fallback_remotes
                } else {
                    remotes
                };
                let mut rows = div().flex().flex_col().gap(px(4.0));
                for (i, rname) in remote_names.iter().enumerate() {
                    let active = rname == selected_remote;
                    let r_click = rname.clone();
                    rows = rows.child(
                        div()
                            .id(("push-tag-remote-opt", i))
                            .px(px(8.0))
                            .py(px(5.0))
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
                            .text_xs()
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ActiveOverlay::PushTagDialog {
                                    selected_remote, ..
                                }) = &mut this.overlay
                                {
                                    selected_remote.clone_from(&r_click);
                                    cx.notify();
                                }
                            }))
                            .child(rname.clone()),
                    );
                }
                let tag_submit = tag.clone();
                let remote_submit = selected_remote.clone();
                Some(
                    modal_backdrop(cx)
                        .child(
                            modal_card(380.0)
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .child(if locale == Locale::Tr {
                                            format!("Etiketi Push Et: {tag}")
                                        } else {
                                            format!("Push Tag: {tag}")
                                        }),
                                )
                                .child(rows)
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .pt(px(4.0))
                                        .child(modal_cancel_btn(cx))
                                        .child(
                                            div()
                                                .id("push-tag-confirm-btn")
                                                .px(px(12.0))
                                                .py(px(5.0))
                                                .rounded(px(5.0))
                                                .bg(palette.primary.gpui())
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.execute_command(
                                                            CommandId::ExecutePushTag {
                                                                tag: tag_submit.clone(),
                                                                remote: remote_submit.clone(),
                                                            },
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                                .child("Push"),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            _ => None,
        }
    }
}

#[cfg(feature = "gui")]
fn modal_backdrop(cx: &mut Context<CockpitWorkspace>) -> gpui::Stateful<gpui::Div> {
    crate::components::modal::modal_backdrop("git-modal-backdrop", cx)
}

#[cfg(feature = "gui")]
fn modal_card(width: f32) -> gpui::Stateful<gpui::Div> {
    crate::components::modal::modal_card("git-modal-card", width)
}

#[cfg(feature = "gui")]
fn modal_cancel_btn(cx: &mut Context<CockpitWorkspace>) -> impl IntoElement + use<> {
    crate::components::modal::modal_cancel_button(
        "git-modal-cancel",
        active_locale() == Locale::Tr,
        cx,
    )
}

#[cfg(any(feature = "gui", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClassicDirectoryTogglePlan {
    Stage(Vec<String>),
    Unstage(Vec<String>),
}

#[cfg(any(feature = "gui", test))]
pub(crate) fn plan_classic_directory_toggle(
    entries: &[gitrust_core::StatusEntry],
    dir_prefix: &str,
    classic_section_staged: Option<bool>,
) -> Option<ClassicDirectoryTogglePlan> {
    let prefix = format!("{dir_prefix}/");
    match classic_section_staged {
        Some(true) => {
            let paths: Vec<String> = entries
                .iter()
                .filter(|e| e.path.starts_with(&prefix) && e.has_staged())
                .map(|e| e.path.clone())
                .collect();
            (!paths.is_empty()).then_some(ClassicDirectoryTogglePlan::Unstage(paths))
        }
        Some(false) => {
            let paths: Vec<String> = entries
                .iter()
                .filter(|e| e.path.starts_with(&prefix) && e.has_unstaged())
                .map(|e| e.path.clone())
                .collect();
            (!paths.is_empty()).then_some(ClassicDirectoryTogglePlan::Stage(paths))
        }
        None => {
            let matching: Vec<_> = entries
                .iter()
                .filter(|e| e.path.starts_with(&prefix))
                .collect();
            if matching.is_empty() {
                return None;
            }
            let all_staged = matching.iter().all(|e| e.has_staged() && !e.has_unstaged());
            let paths = matching.into_iter().map(|e| e.path.clone()).collect();
            Some(if all_staged {
                ClassicDirectoryTogglePlan::Unstage(paths)
            } else {
                ClassicDirectoryTogglePlan::Stage(paths)
            })
        }
    }
}

/// Pure commit scope builder shared by `CockpitWorkspace::build_commit_request` and unit tests.
#[cfg(any(feature = "gui", test))]
pub(crate) fn build_commit_scope(
    staging_mode: StagingMode,
    unified_selection: &UnifiedSelection,
    status_entries: &[StatusEntry],
    scope_override: Option<CommitScope>,
) -> CommitScope {
    scope_override.unwrap_or_else(|| match staging_mode {
        StagingMode::Classic => CommitScope::AllStaged,
        StagingMode::Unified => {
            let selected = unified_selection.selected_paths();
            let mut include_full = Vec::new();
            let mut include_staged_only = Vec::new();
            for path in selected {
                let is_partial = status_entries
                    .iter()
                    .find(|e| e.path == path)
                    .is_some_and(|e| e.has_staged() && e.has_unstaged());
                if is_partial {
                    include_staged_only.push(path);
                } else {
                    include_full.push(path);
                }
            }
            CommitScope::Unified {
                include_full,
                include_staged_only,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use gitrust_core::{CommitScope, FileStatusKind, StagingMode, StatusEntry, UnifiedSelection};

    use super::{ClassicDirectoryTogglePlan, build_commit_scope, plan_classic_directory_toggle};

    fn entry(
        path: &str,
        index_status: Option<FileStatusKind>,
        worktree_status: Option<FileStatusKind>,
        is_untracked: bool,
    ) -> StatusEntry {
        StatusEntry {
            path: path.to_string(),
            orig_path: None,
            index_status,
            worktree_status,
            is_untracked,
            is_conflicted: false,
        }
    }

    #[test]
    fn classic_staged_section_unstages_partially_staged_directory() {
        let entries = vec![
            entry(
                "src/lib.rs",
                Some(FileStatusKind::Modified),
                Some(FileStatusKind::Modified),
                false,
            ),
            entry("src/new.rs", None, None, true),
            entry(
                "docs/readme.md",
                Some(FileStatusKind::Modified),
                None,
                false,
            ),
        ];

        assert_eq!(
            plan_classic_directory_toggle(&entries, "src", Some(true)),
            Some(ClassicDirectoryTogglePlan::Unstage(vec![
                "src/lib.rs".to_string()
            ]))
        );
        assert_eq!(
            plan_classic_directory_toggle(&entries, "src", Some(false)),
            Some(ClassicDirectoryTogglePlan::Stage(vec![
                "src/lib.rs".to_string(),
                "src/new.rs".to_string()
            ]))
        );
    }

    #[test]
    fn build_commit_scope_respects_override_and_classic_mode() {
        let entries = vec![entry(
            "src/a.rs",
            Some(FileStatusKind::Modified),
            None,
            false,
        )];
        let sel = UnifiedSelection::select_all_from(&entries);

        let override_scope = CommitScope::SelectedHunks {
            path: "src/a.rs".to_string(),
            hunk_indices: vec![0, 2],
        };
        assert_eq!(
            build_commit_scope(
                StagingMode::Unified,
                &sel,
                &entries,
                Some(override_scope.clone()),
            ),
            override_scope
        );

        assert_eq!(
            build_commit_scope(StagingMode::Classic, &sel, &entries, None),
            CommitScope::AllStaged
        );
    }

    #[test]
    fn build_commit_scope_unified_splits_partially_staged_from_full_paths() {
        let entries = vec![
            entry(
                "src/partial.rs",
                Some(FileStatusKind::Modified),
                Some(FileStatusKind::Modified),
                false,
            ),
            entry("src/staged.rs", Some(FileStatusKind::Added), None, false),
            entry(
                "src/unstaged.rs",
                None,
                Some(FileStatusKind::Modified),
                false,
            ),
            entry("src/untracked.rs", None, None, true),
            entry(
                "src/ignored_sel.rs",
                None,
                Some(FileStatusKind::Modified),
                false,
            ),
        ];
        let mut sel = UnifiedSelection::select_all_from(&entries);
        sel.toggle_file("src/ignored_sel.rs");

        assert_eq!(
            build_commit_scope(StagingMode::Unified, &sel, &entries, None),
            CommitScope::Unified {
                include_full: vec![
                    "src/staged.rs".to_string(),
                    "src/unstaged.rs".to_string(),
                    "src/untracked.rs".to_string(),
                ],
                include_staged_only: vec!["src/partial.rs".to_string()],
            }
        );
    }
}
