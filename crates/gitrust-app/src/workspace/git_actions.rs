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
    ClipboardItem, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Styled,
    Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    AutoFetchInterval, AutoFetchScope, CancellationToken, CheckoutDirtyStrategy, CloneOptions,
    CommitDraft, CommitRequest, DEFAULT_HISTORY_PAGE_SIZE, FocusRefreshDecision, GitCommand,
    GitProgress, HistoryQuery, Locale, PullOutcome, PullStrategy, PushPlan, RepoFileWatcher,
    StagingMode, SyntaxHighlightConfig, UnifiedSelection, active_locale, add_local_repo,
    add_to_gitignore, audit_registered_repos, checkout_branch, clone_repository, create_branch,
    create_commit, create_tag, delete_branch, delete_tag, discard_block, discard_hunk,
    discard_paths, execute_push, fetch_remote, highlight_computed_diff, import_dropped_paths,
    init_repository, list_branches_and_tags, load_commit_detail, load_commit_file_diff,
    load_commit_history, load_working_diff,
    platform::{open_in_external_editor, open_in_terminal, reveal_in_file_manager},
    prepare_push_plan, pull_with_strategy, push_tag, read_working_tree_status,
    recent_commit_messages, remove_registered_repo, rename_branch, repair_missing_repo,
    stage_block, stage_hunk, stage_paths, undo_last_commit, unstage_block, unstage_hunk,
    unstage_paths,
};

#[cfg(feature = "gui")]
use crate::components::overlays::{ActiveOverlay, BranchDialogMode, CommandId, RepoDialogMode};
#[cfg(feature = "gui")]
use crate::components::status_bar::NoticeLevel;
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
impl CockpitWorkspace {
    /// Returns the filesystem path of the active real Git repository (or active linked worktree
    /// context override when switched into a linked worktree via the Worktrees tab).
    pub(crate) fn active_real_repo_path(&self) -> Option<PathBuf> {
        if let Some((_, ref wt_path)) = self.active_worktree_override {
            return wt_path.exists().then(|| wt_path.clone());
        }
        let repo = self.active_repo()?;
        if !repo.is_real_repo || repo.is_missing {
            return None;
        }
        let path = PathBuf::from(&repo.path);
        path.exists().then_some(path)
    }

    /// Saves the active worktree's commit box draft into [`CommitDraftStore`] so switching repos
    /// never loses typed commit messages.
    pub(crate) fn persist_active_commit_draft(&self, cx: &Context<Self>) {
        if let Some(wt_id) = self.active_repo().and_then(|r| r.worktree_id) {
            let draft = CommitDraft {
                summary: self.commit_summary_input.read(cx).text().to_string(),
                description: self.commit_body_input.read(cx).text().to_string(),
                amend: self.commit_amend,
                signoff: self.commit_signoff,
                no_verify: self.commit_no_verify,
            };
            self.draft_store.set(wt_id, draft);
        }
    }

    /// Restores the saved commit draft for the newly activated worktree.
    pub(crate) fn restore_active_commit_draft(&mut self, cx: &mut Context<Self>) {
        let draft = self
            .active_repo()
            .and_then(|r| r.worktree_id)
            .map(|id| self.draft_store.get(id))
            .unwrap_or_default();
        self.commit_summary_input
            .update(cx, |f, cx| f.set_text(draft.summary, cx));
        self.commit_body_input
            .update(cx, |f, cx| f.set_text(draft.description, cx));
        self.commit_amend = draft.amend;
        self.commit_signoff = draft.signoff;
        self.commit_no_verify = draft.no_verify;
    }

    /// Reloads the registered repository list from SQLite and audits on-disk path health.
    pub(crate) fn reload_registered_repos(
        &mut self,
        select_path: Option<&Path>,
        cx: &mut Context<Self>,
    ) {
        if let Ok(audited) = audit_registered_repos(&self.registry) {
            self.repos = audited
                .into_iter()
                .map(|(rec, _)| RepoSummary::from_worktree_record(&rec))
                .collect();
            if self.repos.is_empty() {
                self.active_repo_idx = 0;
                self.branches.clear();
                self.commits.clear();
                self.working_files.clear();
                self.status_entries.clear();
                self.real_worktrees.clear();
                self.real_stashes.clear();
                self.active_working_diff = None;
                self.active_commit_diff = None;
                self.active_diff_highlight = None;
                self.log_list_state.selected_index = None;
                self.status_bar
                    .update(cx, |bar, cx| bar.set_worktree_path("", cx));
                cx.notify();
                return;
            }
            if let Some(target) = select_path {
                let target_str = target.to_string_lossy();
                if let Some(pos) = self
                    .repos
                    .iter()
                    .position(|r| r.path.eq_ignore_ascii_case(&target_str))
                {
                    self.active_repo_idx = pos;
                }
            }
            if self.active_repo_idx >= self.repos.len() {
                self.active_repo_idx = 0;
            }
            let active_path = self
                .active_repo()
                .map_or_else(String::new, |r| r.path.clone());
            self.status_bar
                .update(cx, |bar, cx| bar.set_worktree_path(active_path, cx));
            self.reconfigure_auto_fetch_targets();
            self.reload_repo_groups(cx);
            self.refresh_active_repo(cx);
        }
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
            self.refresh_in_flight = false;
            self.refresh_pending = false;
            return;
        };

        self.ensure_file_watcher(&repo_path);
        self.refresh_generation = self.refresh_generation.wrapping_add(1);
        self.refresh_in_flight = true;
        self.refresh_pending = false;
        let generation = self.refresh_generation;
        let search_raw = self.history_search_input.read(cx).text().to_string();
        let locale = active_locale();
        let favs: BTreeSet<String> = self
            .branches
            .iter()
            .filter(|b| b.favorite)
            .map(|b| b.name.clone())
            .collect();
        let target_path = repo_path.clone();
        let target_path_extra = repo_path.clone();

        cx.spawn(async move |this, cx| {
            // Phase 1 (fast): status, branches/tags, commit history & HEAD detail so the UI
            // populates immediately without waiting for slower `git lfs` / submodule probes.
            let core_snapshot = cx
                .background_executor()
                .spawn(async move {
                    let status = read_working_tree_status(&target_path);
                    let refs = list_branches_and_tags(&target_path);
                    let recent = recent_commit_messages(&target_path, 8).unwrap_or_default();

                    let mut query = HistoryQuery::parse_search_bar(&search_raw);
                    query.limit = DEFAULT_HISTORY_PAGE_SIZE;
                    query.skip = 0;
                    let history = load_commit_history(&target_path, &query);
                    let first_detail = history
                        .as_ref()
                        .ok()
                        .and_then(|p| p.commits.first())
                        .and_then(|c| load_commit_detail(&target_path, &c.sha).ok());

                    (status, refs, recent, history, first_detail)
                })
                .await;

            let still_current = this
                .update(cx, |ws, cx| {
                    if ws.refresh_generation != generation
                        || ws.active_real_repo_path().as_deref() != Some(repo_path.as_path())
                    {
                        return false;
                    }

                    let (status_res, refs_res, recent, history_res, first_detail) = core_snapshot;
                    let mut first_error: Option<gitrust_core::CoreError> = None;

                    match status_res {
                        Ok(status) => {
                            let prev_paths: BTreeSet<String> =
                                ws.status_entries.iter().map(|e| e.path.clone()).collect();
                            if ws.status_entries.is_empty() && ws.unified_selection.is_empty() {
                                ws.unified_selection =
                                    UnifiedSelection::select_all_from(&status.entries);
                            } else {
                                ws.unified_selection.reconcile(&status.entries, &prev_paths);
                            }

                            ws.working_files = status
                                .entries
                                .iter()
                                .map(ChangedFileEntry::from_status_entry)
                                .collect();
                            ws.status_entries = status.entries;

                            if let Some(repo) = ws.repos.get_mut(ws.active_repo_idx) {
                                if let Some(b) = status.branch.clone() {
                                    repo.active_branch = b;
                                } else if status.is_detached {
                                    repo.active_branch = "HEAD (detached)".to_string();
                                }
                                repo.upstream.clone_from(&status.upstream);
                                repo.ahead = status.counts.ahead;
                                repo.behind = status.counts.behind;
                                repo.dirty_count = ws.working_files.len();
                            }

                            if ws.selected_change_idx >= ws.working_files.len() {
                                ws.selected_change_idx = 0;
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
                                });
                            }
                            for b in refs.remote_branches {
                                list.push(BranchEntry {
                                    favorite: favs.contains(&b.name),
                                    kind: RefKind::Remote,
                                    name: b.name,
                                    ahead: 0,
                                    behind: 0,
                                });
                            }
                            for t in refs.tags {
                                list.push(BranchEntry {
                                    favorite: favs.contains(&t.name),
                                    kind: RefKind::Tag,
                                    name: t.name,
                                    ahead: 0,
                                    behind: 0,
                                });
                            }
                            ws.branches = list;
                        }
                        Err(err) => {
                            first_error.get_or_insert(err);
                        }
                    }

                    ws.recent_commit_messages = recent;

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
                            }
                            ws.commits = mapped;
                            ws.log_list_state.selected_index =
                                if ws.commits.is_empty() { None } else { Some(0) };
                            ws.history_has_more = page.has_more;
                            ws.history_next_skip = page.next_skip;
                        }
                        Err(err) => {
                            first_error.get_or_insert(err);
                            ws.commits.clear();
                            ws.log_list_state.selected_index = None;
                            ws.history_has_more = false;
                            ws.history_next_skip = 0;
                        }
                    }

                    if let Some(err) = first_error {
                        ws.report_core_error(&err, cx);
                    }

                    if !ws.initial_repo_loaded {
                        ws.initial_repo_loaded = true;
                        let _ = ws.focus_guard.check_on_focus(&repo_path);
                        if ws.commits.is_empty() && !ws.working_files.is_empty() {
                            ws.sidebar_tab = crate::workspace::model::SidebarTab::Changes;
                            ws.center_tab = CenterTab::Changes;
                        }
                    }

                    ws.reload_active_diff(false, cx);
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
                    let worktrees = Self::load_real_worktrees(&target_path_extra);
                    let stashes = Self::load_real_stashes(&target_path_extra);
                    let repo_snap = Self::collect_repo_snapshot(&target_path_extra);
                    (worktrees, stashes, repo_snap)
                })
                .await;

            let _ = this.update(cx, |ws, cx| {
                if ws.refresh_generation != generation
                    || ws.active_real_repo_path().as_deref() != Some(repo_path.as_path())
                {
                    return;
                }
                let (worktrees, stashes, repo_snap) = extra_snapshot;
                ws.real_worktrees = worktrees;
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

    fn load_real_worktrees(repo_path: &Path) -> Vec<WorktreeItem> {
        let Ok(out) = GitCommand::new(Some(repo_path))
            .args(["worktree", "list", "--porcelain"])
            .run_checked()
        else {
            return Vec::new();
        };
        let mut items = Vec::new();
        let mut cur_path: Option<String> = None;
        let mut cur_head = String::new();
        let mut cur_branch = String::new();
        let mut cur_bare = false;
        let flush = |items: &mut Vec<WorktreeItem>,
                     path: &mut Option<String>,
                     head: &mut String,
                     branch: &mut String,
                     bare: &mut bool| {
            if let Some(p) = path.take() {
                let is_main = items.is_empty();
                let short_head: String = head.chars().take(7).collect();
                items.push(WorktreeItem {
                    path: p,
                    branch: if branch.is_empty() {
                        if *bare {
                            "bare".to_string()
                        } else if short_head.is_empty() {
                            "HEAD".to_string()
                        } else {
                            format!("detached @ {short_head}")
                        }
                    } else {
                        std::mem::take(branch)
                    },
                    head_sha: short_head,
                    is_main,
                    is_bare: *bare,
                });
            }
            head.clear();
            branch.clear();
            *bare = false;
        };

        for line in out.stdout_lossy().lines() {
            if line.trim().is_empty() {
                flush(
                    &mut items,
                    &mut cur_path,
                    &mut cur_head,
                    &mut cur_branch,
                    &mut cur_bare,
                );
                continue;
            }
            if let Some(p) = line.strip_prefix("worktree ") {
                flush(
                    &mut items,
                    &mut cur_path,
                    &mut cur_head,
                    &mut cur_branch,
                    &mut cur_bare,
                );
                cur_path = Some(p.trim().to_string());
            } else if let Some(h) = line.strip_prefix("HEAD ") {
                cur_head = h.trim().to_string();
            } else if let Some(b) = line.strip_prefix("branch ") {
                cur_branch = b
                    .trim()
                    .strip_prefix("refs/heads/")
                    .unwrap_or(b.trim())
                    .to_string();
            } else if line.trim() == "bare" {
                cur_bare = true;
            }
        }
        flush(
            &mut items,
            &mut cur_path,
            &mut cur_head,
            &mut cur_branch,
            &mut cur_bare,
        );
        items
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

    /// Loads or appends a 200-commit page of history honoring the structured search bar query.
    pub(crate) fn reload_commit_history(&mut self, append: bool, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let search_raw = self.history_search_input.read(cx).text().to_string();
        let mut query = HistoryQuery::parse_search_bar(&search_raw);
        query.limit = DEFAULT_HISTORY_PAGE_SIZE;
        query.skip = if append { self.history_next_skip } else { 0 };

        match load_commit_history(&repo_path, &query) {
            Ok(page) => {
                let locale = active_locale();
                let mapped: Vec<CommitEntry> = page
                    .commits
                    .iter()
                    .zip(page.graph_rows)
                    .map(|(rec, graph)| CommitEntry::from_core(rec, graph, locale))
                    .collect();

                if append {
                    self.commits.extend(mapped);
                } else {
                    self.commits = mapped;
                    if self.commits.is_empty() {
                        self.log_list_state.selected_index = None;
                    } else {
                        self.log_list_state.selected_index = Some(0);
                        let first_sha = self.commits[0].sha.clone();
                        self.load_commit_detail_into_slot(0, &first_sha);
                    }
                }
                self.history_has_more = page.has_more;
                self.history_next_skip = page.next_skip;
            }
            Err(_) if !append => {
                self.commits.clear();
                self.log_list_state.selected_index = None;
                self.history_has_more = false;
                self.history_next_skip = 0;
            }
            Err(_) => {}
        }
        cx.notify();
    }

    pub(crate) fn select_commit_row(&mut self, idx: usize, sha: &str, cx: &mut Context<Self>) {
        self.log_list_state.select(idx, self.commits.len());
        self.selected_commit_file_idx = 0;
        self.load_commit_detail_into_slot(idx, sha);
        cx.notify();
    }

    fn load_commit_detail_into_slot(&mut self, idx: usize, sha: &str) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        if let Ok(detail) = load_commit_detail(&repo_path, sha)
            && let Some(commit) = self.commits.get_mut(idx)
        {
            commit.body = detail.body;
            commit.containing_branches = detail.containing_branches;
            commit.containing_tags = detail.containing_tags;
            commit.changed_files = detail
                .changed_files
                .iter()
                .map(ChangedFileEntry::from_commit_file)
                .collect();
        }
    }

    pub(crate) fn open_commit_file_diff(
        &mut self,
        file_idx: usize,
        _focus_full_tab: bool,
        cx: &mut Context<Self>,
    ) {
        self.selected_commit_file_idx = file_idx;
        self.center_tab = CenterTab::CommitDiff;
        self.reload_active_diff(true, cx);
    }

    pub(crate) fn step_commit_diff_file(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.selected_commit().map_or(0, |c| c.changed_files.len());
        if len == 0 {
            return;
        }
        let next =
            (self.selected_commit_file_idx as isize + delta).clamp(0, (len - 1) as isize) as usize;
        self.selected_commit_file_idx = next;
        self.reload_active_diff(true, cx);
    }

    pub(crate) fn select_working_change(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.selected_change_idx = idx;
        self.center_tab = CenterTab::Changes;
        if let Some(file) = self.working_files.get(idx) {
            self.viewing_staged_diff = file.staged && !file.unstaged;
        }
        self.reload_active_diff(false, cx);
    }

    /// Loads diff asynchronously on the background executor (never blocking the UI message loop).
    /// Standard diffs (`<= 1,500` rows) arrive with `syntect` syntax highlighting in a single UI
    /// update (zero pop-in), while huge diffs render immediately and stream colors afterward.
    pub(crate) fn reload_active_diff(&mut self, is_commit_diff: bool, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let diff_options = self.diff_options;
        let dark_mode = active_palette().resolved.is_dark();

        let job = if is_commit_diff {
            let Some(commit) = self.selected_commit().cloned() else {
                return;
            };
            let Some(file) = commit.changed_files.get(self.selected_commit_file_idx) else {
                return;
            };
            let sha = commit.sha;
            let path = file.path.clone();
            Ok((sha, path))
        } else {
            let Some(file) = self.working_files.get(self.selected_change_idx).cloned() else {
                self.active_working_diff = None;
                self.active_diff_highlight = None;
                cx.notify();
                return;
            };
            Err((file.path, file.status.to_core(), self.viewing_staged_diff))
        };

        self.diff_load_seq = self.diff_load_seq.wrapping_add(1);
        let load_seq = self.diff_load_seq;

        cx.spawn(async move |this, cx| {
            const INLINE_HIGHLIGHT_ROW_LIMIT: usize = 1_500;
            let computed = cx
                .background_executor()
                .spawn(async move {
                    let diff = match job {
                        Ok((sha, path)) => {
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
                return;
            };

            let need_deferred_hl = inline_hl.is_none() && !diff.is_binary;
            let diff_for_hl = need_deferred_hl.then(|| diff.clone());
            let mut applied = false;
            let updated = this.update(cx, |ws, cx| {
                if ws.diff_load_seq != load_seq {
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
                if ws.diff_load_seq != load_seq {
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
        match self.staging_mode {
            StagingMode::Unified => {
                self.unified_selection.toggle_file(path);
                cx.notify();
            }
            StagingMode::Classic => {
                let Some(repo_path) = self.active_real_repo_path() else {
                    return;
                };
                let is_fully_staged = self
                    .working_files
                    .iter()
                    .find(|f| f.path == path)
                    .is_some_and(|f| f.staged && !f.unstaged);
                let res = if is_fully_staged {
                    unstage_paths(&repo_path, &[path.to_string()])
                } else {
                    stage_paths(&repo_path, &[path.to_string()])
                };
                self.report_core_result(res, None, cx);
                self.refresh_active_repo(cx);
            }
        }
    }

    pub(crate) fn toggle_directory_check(&mut self, dir_prefix: &str, cx: &mut Context<Self>) {
        match self.staging_mode {
            StagingMode::Unified => {
                self.unified_selection
                    .toggle_directory(dir_prefix, &self.status_entries);
                cx.notify();
            }
            StagingMode::Classic => {
                let Some(repo_path) = self.active_real_repo_path() else {
                    return;
                };
                let prefix = format!("{dir_prefix}/");
                let matching: Vec<_> = self
                    .status_entries
                    .iter()
                    .filter(|e| e.path.starts_with(&prefix))
                    .collect();
                let all_staged = !matching.is_empty()
                    && matching.iter().all(|e| e.has_staged() && !e.has_unstaged());
                let paths: Vec<String> = matching.into_iter().map(|e| e.path.clone()).collect();
                let res = if all_staged {
                    unstage_paths(&repo_path, &paths)
                } else {
                    stage_paths(&repo_path, &paths)
                };
                self.report_core_result(res, None, cx);
                self.refresh_active_repo(cx);
            }
        }
    }

    pub(crate) fn apply_hunk_action(
        &mut self,
        hunk_index: usize,
        is_staged_view: bool,
        discard: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let Some(diff) = self.active_working_diff.clone() else {
            return;
        };
        let res = if discard {
            discard_hunk(&repo_path, &diff.path, hunk_index, None)
        } else if is_staged_view {
            unstage_hunk(&repo_path, &diff.path, hunk_index, None, None)
        } else {
            stage_hunk(&repo_path, &diff.path, hunk_index, None, None)
        };
        self.report_core_result(res, None, cx);
        self.refresh_active_repo(cx);
    }

    pub(crate) fn apply_block_action(
        &mut self,
        hunk_index: usize,
        block_index: usize,
        is_staged_view: bool,
        discard: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let Some(diff) = self.active_working_diff.clone() else {
            return;
        };
        let res = if discard {
            discard_block(&repo_path, &diff.path, hunk_index, block_index, None)
        } else if is_staged_view {
            unstage_block(&repo_path, &diff.path, hunk_index, block_index, None, None)
        } else {
            stage_block(&repo_path, &diff.path, hunk_index, block_index, None, None)
        };
        self.report_core_result(res, None, cx);
        self.refresh_active_repo(cx);
    }

    /// Executes a real `git commit` (atomic Unified scratch-index commit or Classic staged commit)
    /// and optionally opens the Smart Push confirmation dialog if `and_push` is `true`.
    pub(crate) fn execute_real_commit(
        &mut self,
        and_push: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let locale = active_locale();
        let summary = self.commit_summary_input.read(cx).text().trim().to_string();
        if summary.is_empty() {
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
            self.status_bar.update(cx, |bar, cx| {
                bar.push_notice(
                    NoticeLevel::Info,
                    format!("Preview mode — add a local Git repo to commit: {summary}"),
                    cx,
                );
            });
            return;
        };

        let description = self.commit_body_input.read(cx).text().to_string();
        let co_author = self.co_author_input.read(cx).text().trim().to_string();
        let co_authors = if co_author.is_empty() {
            Vec::new()
        } else {
            vec![co_author]
        };
        let unified_selected_paths = match self.staging_mode {
            StagingMode::Unified => Some(self.unified_selection.selected_paths()),
            StagingMode::Classic => None,
        };

        let req = CommitRequest {
            summary,
            description,
            amend: self.commit_amend,
            signoff: self.commit_signoff,
            no_verify: self.commit_no_verify,
            co_authors,
            unified_selected_paths,
        };

        match create_commit(&repo_path, &req) {
            Ok(res) => {
                self.commit_summary_input
                    .update(cx, crate::text_field::TextField::clear);
                self.commit_body_input
                    .update(cx, crate::text_field::TextField::clear);
                self.commit_amend = false;
                if let Some(wt_id) = self.active_repo().and_then(|r| r.worktree_id) {
                    self.draft_store.clear(wt_id);
                }
                let ok_msg = format!("Committed {} — {}", res.short_sha, res.summary);
                self.status_bar.update(cx, |bar, cx| {
                    bar.push_notice(NoticeLevel::Success, ok_msg, cx);
                });
                self.refresh_active_repo(cx);
                if and_push && let Some(win) = window {
                    self.execute_command(CommandId::OpenSmartPushDialog(None), win, cx);
                }
            }
            Err(err) => self.report_core_error(&err, cx),
        }
    }

    /// 1-click Undo Last Commit (`git reset --soft HEAD^`) restoring the commit message into the box.
    pub(crate) fn execute_undo_last_commit(&mut self, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        match undo_last_commit(&repo_path) {
            Ok(undone) => {
                self.commit_summary_input
                    .update(cx, |f, cx| f.set_text(undone.summary.clone(), cx));
                self.commit_body_input
                    .update(cx, |f, cx| f.set_text(undone.description.clone(), cx));
                self.persist_active_commit_draft(cx);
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
                self.status_bar
                    .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Success, msg, cx));
                self.refresh_active_repo(cx);
            }
            Err(err) => self.report_core_error(&err, cx),
        }
    }

    /// Handles OS Explorer / Finder drag-and-drop onto the application window.
    pub(crate) fn handle_external_paths_drop(
        &mut self,
        paths: &[PathBuf],
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        match import_dropped_paths(&self.registry, paths) {
            Ok(report) => {
                let first_path = report.registered.first().map(|r| r.path.clone());
                let msg = if active_locale() == Locale::Tr {
                    format!(
                        "{} depo eklendi ({} grup oluşturuldu)",
                        report.registered.len(),
                        report.created_groups.len()
                    )
                } else {
                    format!(
                        "Imported {} repository(ies) ({} group(s) created)",
                        report.registered.len(),
                        report.created_groups.len()
                    )
                };
                self.status_bar
                    .update(cx, |bar, cx| bar.push_notice(NoticeLevel::Success, msg, cx));
                self.reload_registered_repos(first_path.as_deref(), cx);
            }
            Err(err) => self.report_core_error(&err, cx),
        }
    }

    /// Silent stale-while-revalidate refresh triggered when window regains OS focus.
    pub(crate) fn on_window_focus_return(&mut self, cx: &mut Context<Self>) {
        if !self.initial_repo_loaded {
            return;
        }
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
        let dirty_flag = Arc::clone(&self.watch_dirty);
        if let Ok(watcher) =
            RepoFileWatcher::start(repo_path, Duration::from_millis(180), move |_kind| {
                dirty_flag.store(true, Ordering::Release);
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

        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());
        let progress_slot: Arc<Mutex<Option<GitProgress>>> = Arc::new(Mutex::new(None));
        let progress_writer = Arc::clone(&progress_slot);
        self.sync_activity = SyncActivity::Fetching {
            percent: 0,
            detail: "Fetching...".to_string(),
        };
        cx.notify();

        let done_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_writer = Arc::clone(&done_flag);

        cx.spawn(async move |this, cx| {
            let task = cx.background_executor().spawn(async move {
                let res = fetch_remote(&repo_path, None, Some(&cancel), move |p| {
                    if let Ok(mut g) = progress_writer.lock() {
                        *g = Some(p);
                    }
                });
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
                    let _ = this.update(cx, |ws, cx| {
                        ws.sync_activity = SyncActivity::Fetching {
                            percent: pct,
                            detail: msg.clone(),
                        };
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.set_background_activity(1, Some(msg), cx);
                        });
                        cx.notify();
                    });
                }
            }

            let result = task.await;
            let _ = this.update(cx, |ws, cx| {
                ws.sync_activity = SyncActivity::Idle;
                ws.active_cancel = None;
                ws.status_bar
                    .update(cx, |bar, cx| bar.set_background_activity(0, None, cx));
                match result {
                    Ok(summary) => {
                        let msg = format!(
                            "Fetch: +{} / ~{} / -{} branches, +{} tags",
                            summary.new_branches,
                            summary.updated_branches,
                            summary.pruned_branches,
                            summary.new_tags
                        );
                        if let Some(r) = ws.repos.get_mut(ws.active_repo_idx) {
                            r.last_fetched = Some(if active_locale() == Locale::Tr {
                                "Az önce".to_string()
                            } else {
                                "Just now".to_string()
                            });
                        }
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(NoticeLevel::Success, msg, cx);
                        });
                        ws.refresh_active_repo(cx);
                    }
                    Err(err) => ws.report_core_error(&err, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_async_pull(&mut self, strategy: PullStrategy, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());
        self.sync_activity = SyncActivity::Pulling {
            percent: 0,
            detail: "Pulling...".to_string(),
        };
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { pull_with_strategy(&repo_path, strategy, Some(&cancel), |_| {}) },
                )
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.sync_activity = SyncActivity::Idle;
                ws.active_cancel = None;
                match result {
                    Ok(PullOutcome::UpToDate) => {
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(NoticeLevel::Info, "Already up to date", cx);
                        });
                    }
                    Ok(PullOutcome::Updated { summary }) => {
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Success,
                                if summary.is_empty() {
                                    "Pull completed".to_string()
                                } else {
                                    summary
                                },
                                cx,
                            );
                        });
                        ws.refresh_active_repo(cx);
                    }
                    Ok(PullOutcome::Conflicts { conflicted_files }) => {
                        let msg = format!(
                            "Pull produced {} conflict(s): {}",
                            conflicted_files.len(),
                            conflicted_files.join(", ")
                        );
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(NoticeLevel::Warning, msg, cx);
                        });
                        ws.center_tab = CenterTab::Conflicts;
                        ws.refresh_active_repo(cx);
                    }
                    Err(err) => ws.report_core_error(&err, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_async_push(
        &mut self,
        plan: PushPlan,
        force_with_lease: bool,
        up_to_commit: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());
        self.sync_activity = SyncActivity::Pushing {
            percent: 0,
            detail: format!("Pushing to {}/{}...", plan.push_remote, plan.target_branch),
        };
        cx.notify();

        let target_label = format!("{}/{}", plan.push_remote, plan.target_branch);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    execute_push(
                        &repo_path,
                        &plan,
                        force_with_lease,
                        up_to_commit.as_deref(),
                        Some(&cancel),
                        |_| {},
                    )
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.sync_activity = SyncActivity::Idle;
                ws.active_cancel = None;
                match result {
                    Ok(()) => {
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Success,
                                format!("Pushed → {target_label}"),
                                cx,
                            );
                        });
                        ws.refresh_active_repo(cx);
                    }
                    Err(err) => ws.report_core_error(&err, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn perform_branch_checkout(
        &mut self,
        branch_name: &str,
        strategy: CheckoutDirtyStrategy,
        cx: &mut Context<Self>,
    ) {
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
            if let Some((idx, sha)) = self.commits.iter().enumerate().find_map(|(i, c)| {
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

        // Clicking a remote branch (e.g. `origin/main` or `origin/feature`) must NEVER
        // automatically create a new local branch unless the user explicitly creates one.
        let target_local_branch = if entry_kind == Some(RefKind::Remote) {
            let suffix = branch_name.split_once('/').map_or("", |(_, rest)| rest);
            if suffix.is_empty() {
                return;
            }
            if self
                .branches
                .iter()
                .any(|b| b.name == suffix && b.kind == RefKind::Head)
            {
                let msg = if locale == Locale::Tr {
                    format!("Zaten '{suffix}' ({branch_name}) yerel dalındasınız.")
                } else {
                    format!("Already on local branch '{suffix}' ({branch_name}).")
                };
                self.center_tab = CenterTab::Log;
                self.status_bar.update(cx, |bar, cx| {
                    bar.push_notice(NoticeLevel::Info, msg, cx);
                });
                cx.notify();
                return;
            }
            if self
                .branches
                .iter()
                .any(|b| b.name == suffix && b.kind == RefKind::Local)
            {
                suffix.to_string()
            } else {
                let msg = if locale == Locale::Tr {
                    format!(
                        "'{branch_name}' yalnızca uzak sunucuda var; otomatik yerel dal oluşturulmadı. Açmak için sağ tıklayın veya '+ Dal' kullanın."
                    )
                } else {
                    format!(
                        "'{branch_name}' exists only on remote; no local branch was auto-created. Right-click or use '+ Branch' to create one."
                    )
                };
                self.status_bar.update(cx, |bar, cx| {
                    bar.push_notice(NoticeLevel::Info, msg, cx);
                });
                cx.notify();
                return;
            }
        } else if entry_kind == Some(RefKind::Local) {
            branch_name.to_string()
        } else {
            let msg = if locale == Locale::Tr {
                format!(
                    "'{branch_name}' adlı yerel dal bulunamadı. Yeni dal açmak için '+ Dal' butonunu kullanın."
                )
            } else {
                format!(
                    "Local branch '{branch_name}' does not exist. Use '+ Branch' to create a new branch."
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
                if b.name == target_local_branch && b.kind == RefKind::Local {
                    b.kind = RefKind::Head;
                }
            }
            if let Some(repo) = self.repos.get_mut(self.active_repo_idx) {
                repo.active_branch = target_local_branch;
            }
            cx.notify();
            return;
        };

        if strategy == CheckoutDirtyStrategy::FailIfDirty && !self.working_files.is_empty() {
            self.overlay = Some(ActiveOverlay::BranchDialog {
                mode: BranchDialogMode::DirtyCheckout {
                    target_branch: target_local_branch,
                    dirty_count: self.working_files.len(),
                },
            });
            cx.notify();
            return;
        }

        let res = checkout_branch(&repo_path, &target_local_branch, strategy).map(|_| ());
        self.report_core_result(res, Some(format!("HEAD → {target_local_branch}")), cx);
        self.refresh_active_repo(cx);
    }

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
        self.dialog_primary_input.update(cx, |f, cx| {
            f.set_placeholder(p1, cx);
            f.clear(cx);
            f.focus(window);
        });
        self.dialog_secondary_input.update(cx, |f, cx| {
            f.set_placeholder(p2, cx);
            f.clear(cx);
        });
        self.overlay = Some(ActiveOverlay::RepoDialog { mode });
        cx.notify();
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn submit_repo_dialog(&mut self, mode: RepoDialogMode, cx: &mut Context<Self>) {
        let primary = self.dialog_primary_input.read(cx).text().trim().to_string();
        let secondary = self
            .dialog_secondary_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        if primary.is_empty() {
            return;
        }
        self.overlay = None;

        match mode {
            RepoDialogMode::AddLocal => {
                let path = PathBuf::from(&primary);
                match add_local_repo(&self.registry, &path) {
                    Ok(rec) => {
                        self.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Success,
                                format!("Added repository: {}", rec.display_name),
                                cx,
                            );
                        });
                        self.reload_registered_repos(Some(&rec.path), cx);
                        self.start_async_nested_scan(cx);
                    }
                    Err(err) => self.report_core_error(&err, cx),
                }
            }
            RepoDialogMode::InitNew => {
                let path = PathBuf::from(&primary);
                let branch = (!secondary.is_empty()).then_some(secondary.as_str());
                match init_repository(&path, branch, false)
                    .and_then(|_| add_local_repo(&self.registry, &path))
                {
                    Ok(rec) => {
                        self.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Success,
                                format!("Initialized & added: {}", rec.display_name),
                                cx,
                            );
                        });
                        self.reload_registered_repos(Some(&rec.path), cx);
                        self.start_async_nested_scan(cx);
                    }
                    Err(err) => self.report_core_error(&err, cx),
                }
            }
            RepoDialogMode::RepairMissing(idx) => {
                if let Some(wt_id) = self.repos.get(idx).and_then(|r| r.worktree_id) {
                    let path = PathBuf::from(&primary);
                    match repair_missing_repo(&self.registry, wt_id, &path) {
                        Ok(rec) => {
                            self.status_bar.update(cx, |bar, cx| {
                                bar.push_notice(
                                    NoticeLevel::Success,
                                    format!("Repaired path → {}", rec.path.display()),
                                    cx,
                                );
                            });
                            self.reload_registered_repos(Some(&rec.path), cx);
                            self.start_async_nested_scan(cx);
                        }
                        Err(err) => self.report_core_error(&err, cx),
                    }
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
        let cancel = CancellationToken::new();
        self.active_cancel = Some(cancel.clone());
        self.sync_activity = SyncActivity::Cloning {
            percent: 0,
            detail: "Cloning...".to_string(),
        };
        let reg = self.registry.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let dirs = clone_repository(&opts, Some(&cancel), |_| {})?;
                    add_local_repo(&reg, &dirs.worktree_root)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.sync_activity = SyncActivity::Idle;
                ws.active_cancel = None;
                match res {
                    Ok(rec) => {
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Success,
                                format!("Cloned → {}", rec.display_name),
                                cx,
                            );
                        });
                        ws.reload_registered_repos(Some(&rec.path), cx);
                        ws.refresh_github_context(cx);
                    }
                    Err(err) => ws.report_core_error(&err, cx),
                }
                cx.notify();
            });
        })
        .detach();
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
        self.dialog_primary_input.update(cx, |f, cx| {
            f.set_placeholder(p1, cx);
            f.set_text(prefill_1, cx);
            if !p1.is_empty() {
                f.focus(window);
            }
        });
        self.dialog_secondary_input.update(cx, |f, cx| {
            f.set_placeholder(p2, cx);
            f.set_text(prefill_2, cx);
        });
        self.overlay = Some(ActiveOverlay::BranchDialog { mode });
        cx.notify();
    }

    pub(crate) fn submit_branch_dialog(&mut self, mode: BranchDialogMode, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            self.overlay = None;
            return;
        };
        let primary = self.dialog_primary_input.read(cx).text().trim().to_string();
        let secondary = self
            .dialog_secondary_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        self.overlay = None;

        match mode {
            BranchDialogMode::CreateBranch { .. } => {
                let start = (!secondary.is_empty()).then_some(secondary.as_str());
                let res = create_branch(&repo_path, &primary, start, true);
                self.report_core_result(res, Some(format!("Created & switched → {primary}")), cx);
                self.refresh_active_repo(cx);
            }
            BranchDialogMode::RenameBranch { old_name } => {
                let res = rename_branch(&repo_path, &old_name, &primary);
                self.report_core_result(
                    res,
                    Some(format!("Renamed branch {old_name} → {primary}")),
                    cx,
                );
                self.refresh_active_repo(cx);
            }
            BranchDialogMode::CreateTag { target_sha } => {
                let msg = (!secondary.is_empty()).then_some(secondary.as_str());
                let res = create_tag(&repo_path, &primary, target_sha.as_deref(), msg);
                self.report_core_result(res, Some(format!("Created tag {primary}")), cx);
                self.refresh_active_repo(cx);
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
                    self.repos.remove(idx);
                    if self.active_repo_idx >= self.repos.len() {
                        self.active_repo_idx = 0;
                    }
                    self.refresh_active_repo(cx);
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
                    let res = stage_paths(&repo, &[path]);
                    self.report_core_result(res, None, cx);
                    self.refresh_active_repo(cx);
                }
            }
            CommandId::UnstageFile(path) => {
                if let Some(repo) = self.active_real_repo_path() {
                    let res = unstage_paths(&repo, &[path]);
                    self.report_core_result(res, None, cx);
                    self.refresh_active_repo(cx);
                }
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
            CommandId::ExecuteDiscardFile(path) => {
                if let Some(repo) = self.active_real_repo_path()
                    && let Some(entry) =
                        self.status_entries.iter().find(|e| e.path == path).cloned()
                {
                    let res = discard_paths(&repo, &[entry], true);
                    self.report_core_result(res, Some(format!("Discarded {path}")), cx);
                    self.refresh_active_repo(cx);
                }
            }
            CommandId::AddFileToGitignore { path, by_extension } => {
                if let Some(repo) = self.active_real_repo_path() {
                    match add_to_gitignore(&repo, &path, by_extension) {
                        Ok(pattern) => {
                            self.status_bar.update(cx, |bar, cx| {
                                bar.push_notice(
                                    NoticeLevel::Success,
                                    format!("Added `{pattern}` to .gitignore"),
                                    cx,
                                );
                            });
                            self.refresh_active_repo(cx);
                        }
                        Err(err) => self.report_core_error(&err, cx),
                    }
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
            CommandId::DeleteBranchConfirm(name) => {
                let locale = active_locale();
                self.overlay = Some(ActiveOverlay::ConfirmDialog(
                    crate::components::overlays::ConfirmDialogSpec {
                        severity: crate::components::overlays::ConfirmSeverity::Danger,
                        title: if locale == Locale::Tr {
                            "Branch Sil".to_string()
                        } else {
                            "Delete Branch".to_string()
                        },
                        message: format!("Delete local branch `{name}`?"),
                        target_summary: Some(name.clone()),
                        safety_note: None,
                        confirm_label: if locale == Locale::Tr {
                            "Sil".to_string()
                        } else {
                            "Delete".to_string()
                        },
                        on_confirm: CommandId::ExecuteDeleteBranch(name),
                    },
                ));
            }
            CommandId::ExecuteDeleteBranch(name) => {
                if let Some(repo) = self.active_real_repo_path() {
                    let res = delete_branch(&repo, &name, false, None);
                    self.report_core_result(res, Some(format!("Deleted branch {name}")), cx);
                    self.refresh_active_repo(cx);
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
                    let res = delete_tag(&repo, &name, None);
                    self.report_core_result(res, Some(format!("Deleted tag {name}")), cx);
                    self.refresh_active_repo(cx);
                }
            }
            CommandId::PushTag(name) => {
                if let Some(repo) = self.active_real_repo_path() {
                    let res = push_tag(&repo, "origin", &name);
                    self.report_core_result(res, Some(format!("Pushed tag {name}")), cx);
                }
            }
            CommandId::OpenPullStrategyDialog => {
                let behind = self.active_repo().map_or(0, |r| r.behind);
                let branch = self
                    .active_repo()
                    .map_or_else(|| "main".to_string(), |r| r.active_branch.clone());
                self.overlay = Some(ActiveOverlay::PullStrategyDialog {
                    selected: PullStrategy::FastForwardOnly,
                    behind,
                    branch,
                });
            }
            CommandId::ExecutePull(strategy) => {
                self.start_async_pull(strategy, cx);
            }
            CommandId::OpenSmartPushDialog(up_to_commit) => {
                if let Some(repo) = self.active_real_repo_path() {
                    match prepare_push_plan(&repo, up_to_commit.as_deref()) {
                        Ok(plan) => {
                            let needs_lease = plan.behind_remote > 0;
                            self.overlay = Some(ActiveOverlay::SmartPushDialog {
                                plan,
                                force_with_lease: needs_lease,
                                up_to_commit,
                            });
                        }
                        Err(err) => self.report_core_error(&err, cx),
                    }
                } else {
                    self.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(
                            NoticeLevel::Info,
                            "Smart Push ready (add a local Git repo first)",
                            cx,
                        );
                    });
                }
            }
            CommandId::ExecuteSmartPush {
                force_with_lease,
                up_to_commit,
            } => {
                if let Some(repo) = self.active_real_repo_path()
                    && let Ok(plan) = prepare_push_plan(&repo, up_to_commit.as_deref())
                {
                    self.start_async_push(plan, force_with_lease, up_to_commit, cx);
                }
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
        &mut self,
        overlay: ActiveOverlay,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let palette = active_palette();
        let locale = active_locale();

        match overlay {
            ActiveOverlay::RepoDialog { mode } => {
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

                Some(
                    modal_backdrop(cx)
                        .child(
                            modal_card(460.0)
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .child(title),
                                )
                                .child(self.dialog_primary_input.clone())
                                .when(show_second, |el| {
                                    el.child(self.dialog_secondary_input.clone())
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
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.overlay = Some(ActiveOverlay::PullStrategyDialog {
                                        selected: strat,
                                        behind,
                                        branch: b_clone.clone(),
                                    });
                                    cx.notify();
                                }),
                            )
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
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.execute_command(
                                                            CommandId::ExecutePull(selected),
                                                            window,
                                                            cx,
                                                        );
                                                    }),
                                                )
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
                up_to_commit,
            } => {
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

                let plan_toggle = plan.clone();
                let up_to_toggle = up_to_commit.clone();
                let up_to_exec = up_to_commit.clone();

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
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.overlay = Some(ActiveOverlay::SmartPushDialog {
                                                    plan: plan_toggle.clone(),
                                                    force_with_lease: !force_with_lease,
                                                    up_to_commit: up_to_toggle.clone(),
                                                });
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
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.execute_command(
                                                            CommandId::ExecuteSmartPush {
                                                                force_with_lease,
                                                                up_to_commit: up_to_exec.clone(),
                                                            },
                                                            window,
                                                            cx,
                                                        );
                                                    }),
                                                )
                                                .child("Push"),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::BranchDialog { mode } => {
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
                                            .child(format!(
                                                "{dirty_count} file(s) modified before switching to `{target_branch}`."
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
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, window, cx| {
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
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, window, cx| {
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
                                    .child(self.dialog_primary_input.clone())
                                    .when(show_second, |el| {
                                        el.child(self.dialog_secondary_input.clone())
                                    })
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
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.submit_branch_dialog(
                                                                mode_submit.clone(),
                                                                cx,
                                                            );
                                                        }),
                                                    )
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
            _ => None,
        }
    }
}

#[cfg(feature = "gui")]
fn modal_backdrop(cx: &mut Context<CockpitWorkspace>) -> gpui::Stateful<gpui::Div> {
    div()
        .id("git-modal-backdrop")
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
}

#[cfg(feature = "gui")]
fn modal_card(width: f32) -> gpui::Stateful<gpui::Div> {
    let palette = active_palette();
    div()
        .id("git-modal-card")
        .w(px(width))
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

#[cfg(feature = "gui")]
fn modal_cancel_btn(cx: &mut Context<CockpitWorkspace>) -> impl IntoElement + use<> {
    let palette = active_palette();
    div()
        .id("git-modal-cancel")
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(5.0))
        .bg(palette.card.gpui())
        .border_1()
        .border_color(palette.border.gpui())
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
        .child(if active_locale() == Locale::Tr {
            "Vazgeç"
        } else {
            "Cancel"
        })
}
