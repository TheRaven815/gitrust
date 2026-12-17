//! Inline multi-repository Fetch / Pull / Push.
//!
//! Bulk syncs run in the background and report progress directly on the repository board rows
//! (spinner while running, a warning or error marker when a repository was skipped or failed)
//! instead of opening a modal results window.

#![cfg(feature = "gui")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use gitrust_core::{
    Locale, PullOutcome, PullStrategy, active_locale, configured_remotes, execute_push,
    fetch_remote, prepare_push_plan, pull_with_strategy, read_working_tree_status,
};
use gpui::Context;

use super::CockpitWorkspace;
use crate::components::status_bar::NoticeLevel;
use crate::workspace::model::{BulkOp, BulkScope, RepoSyncMark};
use crate::workspace::state::AsyncRequestSeqs;

/// Parallel network workers used by one bulk sync.
const BULK_WORKERS: usize = 4;

/// What happened to one repository during a bulk sync.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ItemOutcome {
    /// Nothing changed locally (already up to date, nothing to push, no remote…).
    Unchanged,
    /// The checkout or its remote was updated.
    Updated,
    /// Deliberately left alone; the reason is shown on the row.
    Skipped(String),
    Failed(String),
}

/// Fresh local status read after the operation, used to update the sidebar row live.
#[derive(Debug, Clone)]
struct StatusSnapshot {
    branch: Option<String>,
    detached: bool,
    upstream: Option<String>,
    ahead: u32,
    behind: u32,
    dirty: usize,
}

#[derive(Debug)]
struct ItemReport {
    path: String,
    outcome: ItemOutcome,
    status: Option<StatusSnapshot>,
}

fn read_snapshot(path: &Path) -> Option<StatusSnapshot> {
    let status = read_working_tree_status(path).ok()?;
    Some(StatusSnapshot {
        branch: status.branch,
        detached: status.is_detached,
        upstream: status.upstream,
        ahead: status.counts.ahead,
        behind: status.counts.behind,
        dirty: status.entries.len(),
    })
}

fn run_item(op: BulkOp, path: &Path, tr: bool) -> ItemOutcome {
    if !path.exists() {
        return ItemOutcome::Failed(if tr {
            "Klasör bulunamadı".into()
        } else {
            "Folder not found".into()
        });
    }
    let locale = if tr { Locale::Tr } else { Locale::En };
    let fail = |err: &gitrust_core::CoreError| ItemOutcome::Failed(err.user_message(locale));
    match op {
        BulkOp::Fetch => {
            if configured_remotes(path).is_empty() {
                return ItemOutcome::Unchanged;
            }
            match fetch_remote(path, None, None, |_| {}) {
                Ok(summary) if !summary.warnings.is_empty() => {
                    ItemOutcome::Failed(summary.warnings.join("\n"))
                }
                Ok(summary) if summary.changed_refs.is_empty() => ItemOutcome::Unchanged,
                Ok(_) => ItemOutcome::Updated,
                Err(err) => fail(&err),
            }
        }
        BulkOp::Pull => {
            let Ok(status) = read_working_tree_status(path) else {
                return ItemOutcome::Failed(if tr {
                    "Depo durumu okunamadı".into()
                } else {
                    "Could not read repository status".into()
                });
            };
            if status.is_detached || status.upstream.is_none() {
                return ItemOutcome::Unchanged;
            }
            match pull_with_strategy(path, PullStrategy::FastForwardOrSkip, None, |_| {}) {
                Ok(PullOutcome::UpToDate) => ItemOutcome::Unchanged,
                Ok(PullOutcome::Updated { .. }) => ItemOutcome::Updated,
                Ok(PullOutcome::NeedsStrategy { .. }) => ItemOutcome::Skipped(if tr {
                    "Yerel ve uzak geçmiş ayrışmış: depoyu açıp Pull'a tıklayın".into()
                } else {
                    "Local and remote history diverged: open the repository and click Pull".into()
                }),
                Ok(PullOutcome::Conflicts { conflicted_files }) => ItemOutcome::Failed(if tr {
                    format!("{} dosyada çakışma var", conflicted_files.len())
                } else {
                    format!("{} file(s) have conflicts", conflicted_files.len())
                }),
                Err(err) => fail(&err),
            }
        }
        BulkOp::Push => {
            let Ok(status) = read_working_tree_status(path) else {
                return ItemOutcome::Unchanged;
            };
            // Only push branches that already track a remote and carry committed work.
            if status.is_detached || status.upstream.is_none() || status.counts.ahead == 0 {
                return ItemOutcome::Unchanged;
            }
            if status.counts.behind > 0 {
                return ItemOutcome::Skipped(if tr {
                    "Uzakta yeni commit'ler var: önce Pull yapın".into()
                } else {
                    "Remote has new commits: pull first".into()
                });
            }
            let plan = match prepare_push_plan(path, None) {
                Ok(plan) => plan,
                Err(err) => return fail(&err),
            };
            if plan.behind_remote > 0 || plan.push_remote_differs_from_pull {
                return ItemOutcome::Skipped(if tr {
                    "Bu dal için push hedefini gözden geçirin: depoyu açıp Push'a tıklayın".into()
                } else {
                    "Review this branch's push target: open the repository and click Push".into()
                });
            }
            if plan.outgoing_commits.is_empty() {
                return ItemOutcome::Unchanged;
            }
            match execute_push(path, &plan, false, None, None, |_| {}) {
                Ok(()) => ItemOutcome::Updated,
                Err(err) => fail(&err),
            }
        }
    }
}

impl CockpitWorkspace {
    /// Repository paths a bulk sync targets, in board order, skipping missing folders and
    /// non-Git placeholder entries.
    fn bulk_targets(&self, scope: BulkScope) -> Vec<String> {
        let include = |id: Option<gitrust_core::WorktreeId>| -> bool {
            match scope {
                BulkScope::All => true,
                BulkScope::Group(group_id) => id.is_some_and(|id| {
                    self.group_memberships
                        .get(&group_id)
                        .is_some_and(|members| members.contains(&id))
                }),
                BulkScope::ParentAndNested(parent) => id.is_some_and(|id| {
                    id == parent
                        || self.nested_repos.get(&parent).is_some_and(|children| {
                            children.iter().any(|c| c.child_worktree_id == id)
                        })
                }),
            }
        };
        let mut seen = std::collections::HashSet::new();
        self.repos
            .iter()
            .filter(|r| r.is_real_repo && !r.is_missing && include(r.worktree_id))
            .filter(|r| seen.insert(r.path.clone()))
            .map(|r| r.path.clone())
            .collect()
    }

    /// Number of repositories whose cached counts show incoming / outgoing commits.
    pub(crate) fn bulk_pending_counts(&self) -> (usize, usize) {
        self.repos
            .iter()
            .filter(|r| r.is_real_repo && !r.is_missing)
            .fold((0, 0), |(behind, ahead), r| {
                (
                    behind + usize::from(r.behind > 0),
                    ahead + usize::from(r.ahead > 0 && r.upstream.is_some()),
                )
            })
    }

    /// Runs Fetch / Pull / Push across many repositories without a dialog. Rows in the
    /// repository board update live as each repository finishes. `quiet` (used on startup)
    /// suppresses the success notice and per-row failure markers.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn start_bulk_sync(
        &mut self,
        op: BulkOp,
        scope: BulkScope,
        quiet: bool,
        cx: &mut Context<Self>,
    ) {
        let tr = active_locale() == Locale::Tr;
        if self.bulk_running.is_some() {
            if !quiet {
                self.push_warn_notice(
                    if tr {
                        "Toplu işlem zaten çalışıyor"
                    } else {
                        "A bulk sync is already running"
                    },
                    cx,
                );
            }
            return;
        }
        let targets = self.bulk_targets(scope);
        if targets.is_empty() {
            if !quiet {
                self.push_warn_notice(
                    if tr {
                        "Senkronize edilecek depo yok"
                    } else {
                        "No repositories to sync"
                    },
                    cx,
                );
            }
            return;
        }

        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.batch_fetch);
        self.bulk_running = Some(op);
        for path in &targets {
            self.repo_sync_marks
                .insert(path.clone(), RepoSyncMark::Running(op));
        }
        self.invalidate_repository_board();
        cx.notify();

        let total = targets.len();
        cx.spawn(async move |this, cx| {
            let (sender, receiver) = mpsc::channel::<ItemReport>();
            let worker_targets: Vec<PathBuf> = targets.iter().map(PathBuf::from).collect();
            let task = cx.background_executor().spawn(async move {
                let next = AtomicUsize::new(0);
                let workers = BULK_WORKERS.min(worker_targets.len()).max(1);
                std::thread::scope(|scope| {
                    for _ in 0..workers {
                        let sender = sender.clone();
                        let next = &next;
                        let worker_targets = &worker_targets;
                        scope.spawn(move || {
                            while let Some(path) =
                                worker_targets.get(next.fetch_add(1, Ordering::Relaxed))
                            {
                                let outcome = run_item(op, path, tr);
                                let _ = sender.send(ItemReport {
                                    path: path.to_string_lossy().into_owned(),
                                    outcome,
                                    status: read_snapshot(path),
                                });
                            }
                        });
                    }
                });
            });

            let mut updated = 0_usize;
            let mut skipped = 0_usize;
            let mut failed = 0_usize;
            let mut touched: Vec<String> = Vec::new();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let mut batch = Vec::new();
                let done = loop {
                    match receiver.try_recv() {
                        Ok(item) => batch.push(item),
                        Err(mpsc::TryRecvError::Empty) => break false,
                        Err(mpsc::TryRecvError::Disconnected) => break true,
                    }
                };
                if !batch.is_empty() {
                    for item in &batch {
                        match item.outcome {
                            ItemOutcome::Updated => updated += 1,
                            ItemOutcome::Skipped(_) => skipped += 1,
                            ItemOutcome::Failed(_) => failed += 1,
                            ItemOutcome::Unchanged => {}
                        }
                        touched.push(item.path.clone());
                    }
                    let alive = this.update(cx, |ws, cx| {
                        if ws.async_seqs.batch_fetch != seq {
                            return;
                        }
                        for item in batch {
                            ws.apply_bulk_report(item, quiet);
                        }
                        ws.invalidate_repository_board();
                        cx.notify();
                    });
                    if alive.is_err() {
                        return;
                    }
                }
                if done {
                    break;
                }
            }
            task.await;

            let _ = this.update(cx, |ws, cx| {
                if ws.async_seqs.batch_fetch != seq {
                    return;
                }
                ws.bulk_running = None;
                ws.repo_sync_marks
                    .retain(|_, mark| !matches!(mark, RepoSyncMark::Running(_)));
                ws.invalidate_repository_board();
                if let Some(active) = ws.active_real_repo_path()
                    && touched
                        .iter()
                        .any(|p| Path::new(p) == active.as_path())
                {
                    ws.refresh_active_repo(cx);
                }
                let label = match op {
                    BulkOp::Fetch => "Fetch",
                    BulkOp::Pull => "Pull",
                    BulkOp::Push => "Push",
                };
                let (level, text) = if failed > 0 {
                    (
                        NoticeLevel::Warning,
                        if tr {
                            format!(
                                "Toplu {label}: {total} depodan {updated} güncellendi, {skipped} atlandı, {failed} hata"
                            )
                        } else {
                            format!(
                                "Bulk {label}: {updated} of {total} updated, {skipped} skipped, {failed} failed"
                            )
                        },
                    )
                } else if skipped > 0 {
                    (
                        NoticeLevel::Warning,
                        if tr {
                            format!(
                                "Toplu {label}: {updated} depo güncellendi, {skipped} depo atlandı (ayrıntı için satırın üzerine gelin)"
                            )
                        } else {
                            format!(
                                "Bulk {label}: {updated} updated, {skipped} skipped (hover a row for details)"
                            )
                        },
                    )
                } else if tr {
                    (
                        NoticeLevel::Success,
                        format!("Toplu {label}: {total} depo tamam, {updated} güncellendi"),
                    )
                } else {
                    (
                        NoticeLevel::Success,
                        format!("Bulk {label}: {total} repositories done, {updated} updated"),
                    )
                };
                if !quiet || level != NoticeLevel::Success {
                    ws.status_bar
                        .update(cx, |bar, cx| bar.push_notice(level, text, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_bulk_report(&mut self, item: ItemReport, quiet: bool) {
        match item.outcome {
            ItemOutcome::Skipped(reason) if !quiet => {
                self.repo_sync_marks
                    .insert(item.path.clone(), RepoSyncMark::Skipped(reason));
            }
            ItemOutcome::Failed(reason) if !quiet => {
                self.repo_sync_marks
                    .insert(item.path.clone(), RepoSyncMark::Failed(reason));
            }
            _ => {
                self.repo_sync_marks.remove(&item.path);
            }
        }
        if let Some(status) = item.status {
            self.apply_repo_status(&item.path, &status);
        }
    }

    fn apply_repo_status(&mut self, path: &str, status: &StatusSnapshot) {
        for repo in self.repos.iter_mut().filter(|r| r.path == path) {
            if let Some(branch) = &status.branch {
                repo.active_branch.clone_from(branch);
            } else if status.detached {
                repo.active_branch = "HEAD (detached)".to_string();
            }
            repo.upstream.clone_from(&status.upstream);
            repo.ahead = status.ahead;
            repo.behind = status.behind;
            repo.dirty_count = status.dirty;
        }
    }

    /// Like [`Self::refresh_all_repo_summaries`] but at most every 30 seconds and never while a
    /// bulk sync is running (used when the window regains focus).
    pub(crate) fn refresh_all_repo_summaries_throttled(&mut self, cx: &mut Context<Self>) {
        let fresh = self
            .last_summaries_refresh
            .is_some_and(|at| at.elapsed() < Duration::from_secs(30));
        if !fresh && self.bulk_running.is_none() {
            self.refresh_all_repo_summaries(cx);
        }
    }

    /// Reads local status for every registered repository in the background so the board
    /// shows real dirty / ahead / behind badges for all repositories, not only the active one.
    pub(crate) fn refresh_all_repo_summaries(&mut self, cx: &mut Context<Self>) {
        self.last_summaries_refresh = Some(std::time::Instant::now());
        let paths: Vec<String> = self.bulk_targets(BulkScope::All);
        if paths.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let reports = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .filter_map(|path| {
                            let status = read_snapshot(Path::new(&path))?;
                            Some((path, status))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                for (path, status) in reports {
                    // Never clobber a row a running bulk sync is about to report on.
                    if matches!(
                        ws.repo_sync_marks.get(&path),
                        Some(RepoSyncMark::Running(_))
                    ) {
                        continue;
                    }
                    ws.apply_repo_status(&path, &status);
                }
                ws.invalidate_repository_board();
                cx.notify();
            });
        })
        .detach();
    }
}
