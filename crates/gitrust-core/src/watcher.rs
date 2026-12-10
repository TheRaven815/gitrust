//! Native OS filesystem watcher (`notify` — `ReadDirectoryChangesW` on Windows, `FSEvents` on
//! macOS, `inotify` on Linux) with debouncing & noisy-path filtering, focus-return
//! `RepoStateStamp` stale-while-revalidate refresh, and configurable background Auto-Fetch
//! scheduler.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

use crate::error::{CoreError, CoreResult};
use crate::platform::normalize_prefix_key;
use crate::preferences::AutoFetchInterval;
use crate::remote_sync::auto_fetch;
use crate::runtime::{CoreRuntime, PoolKind, TaskOptions};
use crate::state_stamp::{RepoStateStamp, StampProbe};
use crate::worktree::resolve_git_dirs;

/// High-level filesystem watch signal emitted after debouncing bursts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchEventKind {
    /// Files inside the working tree changed (external editor save, build script, etc.).
    WorktreeChanged,
    /// Git metadata changed (`.git/HEAD`, `.git/index`, `.git/refs`, `.git/packed-refs`).
    GitMetadataChanged,
    /// Both working tree and Git metadata changed within the debounce window.
    Both,
}

impl WatchEventKind {
    const fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::WorktreeChanged, Self::WorktreeChanged) => Self::WorktreeChanged,
            (Self::GitMetadataChanged, Self::GitMetadataChanged) => Self::GitMetadataChanged,
            _ => Self::Both,
        }
    }
}

/// Returns `true` for high-churn paths that must NEVER trigger UI/Git refreshes.
pub fn should_ignore_watch_path(path: &Path) -> bool {
    let mut prev_was_dot_git = false;
    for comp in path.components() {
        let name = comp.as_os_str().to_string_lossy();
        if prev_was_dot_git {
            if name.eq_ignore_ascii_case("objects") || name.eq_ignore_ascii_case("logs") {
                return true;
            }
            if name.starts_with("gitrust-scratch-index")
                || name.starts_with("gitrust-commit-index")
                || name.ends_with(".lock")
            {
                return true;
            }
        }
        prev_was_dot_git = name.eq_ignore_ascii_case(".git");

        if matches!(
            name.to_ascii_lowercase().as_str(),
            "target" | "node_modules" | ".next" | "dist" | "build" | "__pycache__" | ".cargo"
        ) {
            return true;
        }
    }
    false
}

/// Classifies a non-ignored changed path into worktree vs `.git` metadata.
pub fn classify_watch_path(path: &Path) -> WatchEventKind {
    for comp in path.components() {
        if comp
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(".git")
        {
            return WatchEventKind::GitMetadataChanged;
        }
    }
    WatchEventKind::WorktreeChanged
}

/// Debounced native OS filesystem watcher for a Git repository/worktree.
///
/// Automatically stops watching and joins its debouncer thread cleanly when dropped.
pub struct RepoFileWatcher {
    _watcher: RecommendedWatcher,
    shutdown_tx: mpsc::Sender<WatcherSignal>,
    debounce_handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for RepoFileWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepoFileWatcher").finish_non_exhaustive()
    }
}

enum WatcherSignal {
    Event(WatchEventKind),
    Shutdown,
}

impl RepoFileWatcher {
    /// Starts watching `repo_root` (and its shared `common_dir` when it is a linked worktree)
    /// with a `debounce_window` (typically `150–250 ms`).
    pub fn start<F>(repo_root: &Path, debounce_window: Duration, on_change: F) -> CoreResult<Self>
    where
        F: Fn(WatchEventKind) + Send + 'static,
    {
        let dirs = resolve_git_dirs(repo_root)?;
        let (tx, rx) = mpsc::channel::<WatcherSignal>();
        let event_tx = tx.clone();

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(event) = res else {
                return;
            };
            // Ignore pure read/access notifications so read-only Git probes never self-trigger.
            if matches!(event.kind, notify::EventKind::Access(_)) {
                return;
            }
            let mut merged: Option<WatchEventKind> = None;
            for path in &event.paths {
                if should_ignore_watch_path(path) {
                    continue;
                }
                let kind = classify_watch_path(path);
                merged = Some(match merged {
                    Some(prev) => prev.merge(kind),
                    None => kind,
                });
            }
            if let Some(kind) = merged {
                let _ = event_tx.send(WatcherSignal::Event(kind));
            }
        })
        .map_err(|e| CoreError::Runtime {
            context: "initializing OS file watcher".to_string(),
            detail: e.to_string(),
        })?;

        watcher
            .watch(&dirs.worktree_root, RecursiveMode::Recursive)
            .map_err(|e| CoreError::Runtime {
                context: format!("watching worktree {}", dirs.worktree_root.display()),
                detail: e.to_string(),
            })?;

        if dirs.is_linked_worktree && dirs.common_dir.is_dir() {
            let _ = watcher.watch(&dirs.common_dir, RecursiveMode::Recursive);
        }

        let debounce_handle = thread::Builder::new()
            .name("gitrust-fs-debounce".to_string())
            .spawn(move || debounce_loop(&rx, debounce_window, &on_change))
            .map_err(|e| CoreError::io("spawning file watcher debounce thread", e))?;

        Ok(Self {
            _watcher: watcher,
            shutdown_tx: tx,
            debounce_handle: Some(debounce_handle),
        })
    }
}

impl Drop for RepoFileWatcher {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(WatcherSignal::Shutdown);
        if let Some(handle) = self.debounce_handle.take() {
            let _ = handle.join();
        }
    }
}

fn debounce_loop<F>(rx: &mpsc::Receiver<WatcherSignal>, window: Duration, on_change: &F)
where
    F: Fn(WatchEventKind),
{
    let mut pending: Option<WatchEventKind> = None;
    let mut deadline = Instant::now();

    loop {
        if let Some(kind) = pending {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining) {
                Ok(WatcherSignal::Event(next)) => {
                    pending = Some(kind.merge(next));
                    deadline = Instant::now() + window;
                }
                Ok(WatcherSignal::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    on_change(kind);
                    pending = None;
                }
            }
        } else {
            match rx.recv() {
                Ok(WatcherSignal::Event(kind)) => {
                    pending = Some(kind);
                    deadline = Instant::now() + window;
                }
                Ok(WatcherSignal::Shutdown) | Err(_) => break,
            }
        }
    }
}

/// Decision returned by [`FocusRefreshGuard`] when the application window regains focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusRefreshDecision {
    /// `.git` metadata stamp is unchanged — skip unnecessary `git` subprocess spawns.
    UnchangedSkip,
    /// `.git` metadata changed externally — trigger stale-while-revalidate refresh.
    RefreshNeeded,
    /// Repository uses `reftable` backend — always refresh via native `git`.
    ReftableFallbackRefresh,
}

/// Tracks last-seen [`RepoStateStamp`] per repository so window focus-return performs silent
/// stale-while-revalidate checks without redundant subprocess work.
#[derive(Debug, Default)]
pub struct FocusRefreshGuard {
    stamps: Mutex<HashMap<String, RepoStateStamp>>,
}

impl FocusRefreshGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Probes `repo_root` on focus return and compares against the cached [`RepoStateStamp`].
    pub fn check_on_focus(&self, repo_root: &Path) -> CoreResult<FocusRefreshDecision> {
        if crate::wsl::for_repo(repo_root).is_some() {
            return Ok(FocusRefreshDecision::UnchangedSkip);
        }
        let dirs = resolve_git_dirs(repo_root)?;
        let key = normalize_prefix_key(&dirs.worktree_root);
        match RepoStateStamp::probe(&dirs)? {
            StampProbe::UnsupportedReftable => Ok(FocusRefreshDecision::ReftableFallbackRefresh),
            StampProbe::UnsupportedWsl => Ok(FocusRefreshDecision::UnchangedSkip),
            StampProbe::ComplexConfig => Ok(FocusRefreshDecision::RefreshNeeded),
            StampProbe::Ready(stamp) => {
                let mut map = self
                    .stamps
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(prev) = map.get(&key)
                    && stamp.is_unchanged_since(prev)
                {
                    return Ok(FocusRefreshDecision::UnchangedSkip);
                }
                map.insert(key, *stamp);
                Ok(FocusRefreshDecision::RefreshNeeded)
            }
        }
    }
}

/// Scope of scheduled background automatic `git fetch`.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AutoFetchScope {
    #[default]
    ActiveRepoOnly,
    AllInGroup,
}

struct AutoFetchConfigState {
    interval: AutoFetchInterval,
    scope: AutoFetchScope,
    targets: Vec<PathBuf>,
    shutdown: bool,
}

struct AutoFetchRecord {
    next_attempt: Instant,
    failures: u32,
}

/// Background automatic `git fetch` scheduler submitting work strictly into [`PoolKind::AutoFetch`]
/// so periodic fetches never stall manual user fetches or interactive diffs.
pub struct AutoFetchScheduler {
    state: Arc<(Mutex<AutoFetchConfigState>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for AutoFetchScheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutoFetchScheduler").finish_non_exhaustive()
    }
}

impl AutoFetchScheduler {
    /// Starts the background auto-fetch scheduler wired to `runtime`.
    pub fn start<F>(
        runtime: Arc<CoreRuntime>,
        interval: AutoFetchInterval,
        scope: AutoFetchScope,
        on_fetched: F,
    ) -> CoreResult<Self>
    where
        F: Fn(PathBuf, bool) + Send + Sync + 'static,
    {
        let state = Arc::new((
            Mutex::new(AutoFetchConfigState {
                interval,
                scope,
                targets: Vec::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));

        let shared = Arc::clone(&state);
        let cb = Arc::new(on_fetched);
        let handle = thread::Builder::new()
            .name("gitrust-autofetch-timer".to_string())
            .spawn(move || auto_fetch_loop(&shared, &runtime, &cb))
            .map_err(|e| CoreError::io("spawning auto-fetch scheduler", e))?;

        Ok(Self {
            state,
            handle: Some(handle),
        })
    }

    /// Updates cadence, scope, and current target repository path(s) live without restarting.
    pub fn reconfigure(
        &self,
        interval: AutoFetchInterval,
        scope: AutoFetchScope,
        targets: Vec<PathBuf>,
    ) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.interval = interval;
        guard.scope = scope;
        guard.targets = targets;
        cvar.notify_all();
    }
}

impl Drop for AutoFetchScheduler {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        {
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.shutdown = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn auto_fetch_loop<F>(
    shared: &(Mutex<AutoFetchConfigState>, Condvar),
    runtime: &Arc<CoreRuntime>,
    on_fetched: &Arc<F>,
) where
    F: Fn(PathBuf, bool) + Send + Sync + 'static,
{
    let (lock, cvar) = shared;
    let records = Arc::new(Mutex::new(HashMap::<String, AutoFetchRecord>::new()));
    loop {
        let (targets_to_fetch, interval) = {
            let guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.shutdown {
                break;
            }
            let Some(dur) = guard.interval.as_duration() else {
                drop(cvar.wait(guard));
                continue;
            };
            let (after_wait, timeout_res) = cvar
                .wait_timeout(guard, dur)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if after_wait.shutdown {
                break;
            }
            if !timeout_res.timed_out() {
                continue;
            }
            let targets: Vec<PathBuf> = match after_wait.scope {
                AutoFetchScope::ActiveRepoOnly => {
                    after_wait.targets.first().cloned().into_iter().collect()
                }
                AutoFetchScope::AllInGroup => after_wait.targets.clone(),
            };
            (targets, dur.max(Duration::from_secs(15)))
        };

        let mut seen = HashSet::new();
        for repo in targets_to_fetch {
            // Periodic work must not start a stopped distribution through WSL UNC access.
            if crate::wsl::for_repo(&repo).is_some() {
                continue;
            }
            let Ok(dirs) = resolve_git_dirs(&repo) else {
                continue;
            };
            let key = normalize_prefix_key(&dirs.common_dir);
            if !seen.insert(key.clone()) {
                continue;
            }
            if records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&key)
                .is_some_and(|record| record.next_attempt > Instant::now())
            {
                continue;
            }
            let records = Arc::clone(&records);
            let dedup_key = format!("autofetch:{key}");
            let cb = Arc::clone(on_fetched);
            let _ = runtime.submit(
                PoolKind::AutoFetch,
                TaskOptions {
                    dedup_key: Some(dedup_key),
                    ..TaskOptions::default()
                },
                move || {
                    let Some(result) = auto_fetch(&dirs) else {
                        return;
                    };
                    let no_remotes = result
                        .as_ref()
                        .is_ok_and(|summary| summary.remotes_attempted == 0);
                    let ok = result.is_ok_and(|summary| summary.warnings.is_empty());
                    let mut records = records
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let previous_failures = records.get(&key).map_or(0, |record| record.failures);
                    let failures = if ok {
                        0
                    } else {
                        previous_failures.saturating_add(1).min(12)
                    };
                    let delay = if no_remotes {
                        Duration::from_secs(60 * 60)
                    } else if failures > 0 {
                        (interval * 2_u32.pow(failures)).min(Duration::from_secs(60 * 60))
                    } else {
                        interval
                    };
                    records.insert(
                        key,
                        AutoFetchRecord {
                            next_attempt: Instant::now() + delay,
                            failures,
                        },
                    );
                    drop(records);
                    if !no_remotes {
                        cb(repo, ok);
                    }
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_cli::GitCommand;

    #[test]
    fn filters_noisy_watch_paths_and_detects_worktree_edits_with_debounce() {
        assert!(should_ignore_watch_path(Path::new(
            "/repo/.git/objects/ab/123"
        )));
        assert!(should_ignore_watch_path(Path::new(
            "/repo/target/debug/app.exe"
        )));
        assert!(should_ignore_watch_path(Path::new(
            "/repo/node_modules/pkg/index.js"
        )));
        assert!(!should_ignore_watch_path(Path::new("/repo/src/main.rs")));
        assert!(!should_ignore_watch_path(Path::new("/repo/.git/HEAD")));
        assert_eq!(
            classify_watch_path(Path::new("/repo/.git/HEAD")),
            WatchEventKind::GitMetadataChanged
        );
        assert_eq!(
            classify_watch_path(Path::new("/repo/src/main.rs")),
            WatchEventKind::WorktreeChanged
        );

        let dir = std::env::temp_dir().join(format!("gitrust_watch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        GitCommand::in_repo(&dir)
            .args(["init", "-b", "main"])
            .run_checked()
            .expect("init");

        let (tx, rx) = mpsc::channel();
        let _watcher = RepoFileWatcher::start(&dir, Duration::from_millis(60), move |kind| {
            let _ = tx.send(kind);
        })
        .expect("start watcher");

        std::fs::write(dir.join("hello.txt"), "watched\n").expect("write");
        let received = rx.recv_timeout(Duration::from_secs(3));
        assert!(received.is_ok(), "expected debounced watch notification");

        // Focus refresh guard skips unchanged stamps and detects external commits
        let guard = FocusRefreshGuard::new();
        assert_eq!(
            guard.check_on_focus(&dir).expect("first focus"),
            FocusRefreshDecision::RefreshNeeded
        );
        assert_eq!(
            guard.check_on_focus(&dir).expect("second focus unchanged"),
            FocusRefreshDecision::UnchangedSkip
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
