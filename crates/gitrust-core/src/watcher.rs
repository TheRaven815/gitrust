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
use crate::platform::{normalize_prefix_key, strip_verbatim_prefix};
use crate::preferences::AutoFetchInterval;
use crate::remote_sync::auto_fetch;
use crate::runtime::{CoreRuntime, PoolKind, TaskOptions};
use crate::state_stamp::{RepoStateStamp, StampProbe};
use crate::worktree::{ResolvedGitDirs, resolve_git_dirs};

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

fn is_noisy_worktree_dir(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "target" | "node_modules" | ".next" | "dist" | "build" | "__pycache__" | ".cargo"
    )
}

fn is_ignored_git_internal_rel(rel: &Path) -> bool {
    let mut first_was_worktrees = false;
    for (comp_idx, comp) in rel.components().enumerate() {
        let os_name = comp.as_os_str();
        let name = os_name.to_string_lossy();
        let lower = name.to_ascii_lowercase();
        let is_lock = Path::new(os_name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lock"));
        if is_lock || (lower.starts_with("gitrust-") && lower.contains("-index")) {
            return true;
        }
        if comp_idx == 0 {
            if lower == "objects" || lower == "logs" {
                return true;
            }
            first_was_worktrees = lower == "worktrees";
        } else if comp_idx == 2 && first_was_worktrees && (lower == "objects" || lower == "logs") {
            return true;
        }
    }
    false
}

fn is_ignored_worktree_rel(rel: &Path) -> bool {
    let mut comps = rel.components();
    while let Some(comp) = comps.next() {
        let name = comp.as_os_str().to_string_lossy();
        if name.eq_ignore_ascii_case(".git") {
            return is_ignored_git_internal_rel(comps.as_path());
        }
        if is_noisy_worktree_dir(&name) {
            return true;
        }
    }
    false
}

fn strip_root_prefix(path: &Path, root: &Path) -> Option<PathBuf> {
    let clean_path = strip_verbatim_prefix(path);
    let clean_root = strip_verbatim_prefix(root);
    if let Ok(rel) = clean_path.strip_prefix(&clean_root) {
        return Some(rel.to_path_buf());
    }
    #[cfg(windows)]
    {
        let mut p_comps = clean_path.components();
        for r_comp in clean_root.components() {
            let p_comp = p_comps.next()?;
            let r_s = r_comp.as_os_str().to_string_lossy();
            let p_s = p_comp.as_os_str().to_string_lossy();
            if !r_s.eq_ignore_ascii_case(&p_s) {
                return None;
            }
        }
        Some(p_comps.as_path().to_path_buf())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

struct WatchRootScope {
    git_dirs: Vec<PathBuf>,
    common_dirs: Vec<PathBuf>,
    worktree_roots: Vec<PathBuf>,
}

impl WatchRootScope {
    fn from_dirs(dirs: &ResolvedGitDirs) -> Self {
        let collect_variants = |p: &Path| -> Vec<PathBuf> {
            let clean = strip_verbatim_prefix(p);
            let mut out = vec![clean.clone()];
            if let Ok(canon) = std::fs::canonicalize(&clean) {
                let canon_clean = strip_verbatim_prefix(&canon);
                if canon_clean != clean {
                    out.push(canon_clean);
                }
            }
            out
        };
        Self {
            git_dirs: collect_variants(&dirs.git_dir),
            common_dirs: collect_variants(&dirs.common_dir),
            worktree_roots: collect_variants(&dirs.worktree_root),
        }
    }

    fn strip_any(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
        roots.iter().find_map(|root| strip_root_prefix(path, root))
    }

    fn evaluate(&self, path: &Path) -> Option<WatchEventKind> {
        // Check git_dir / common_dir first so metadata paths inside `<worktree>/.git` or
        // `<common_dir>/worktrees/<wt>` are filtered strictly with Git-internal rules.
        if let Some(rel) = Self::strip_any(path, &self.git_dirs) {
            return (!is_ignored_git_internal_rel(&rel))
                .then_some(WatchEventKind::GitMetadataChanged);
        }
        if let Some(rel) = Self::strip_any(path, &self.common_dirs) {
            return (!is_ignored_git_internal_rel(&rel))
                .then_some(WatchEventKind::GitMetadataChanged);
        }
        if let Some(rel) = Self::strip_any(path, &self.worktree_roots) {
            if is_ignored_worktree_rel(&rel) {
                return None;
            }
            return Some(classify_watch_path(&rel));
        }
        if should_ignore_watch_path(path) {
            return None;
        }
        Some(classify_watch_path(path))
    }
}

/// Returns `true` for high-churn paths that must NEVER trigger UI/Git refreshes.
///
/// When a repository's [`ResolvedGitDirs`] is available, prefer [`should_ignore_watch_path_in_repo`]
/// so ancestor directory names outside the repository (e.g. `C:\Users\dev\build\myrepo`) are not
/// mistaken for in-repo build output folders.
pub fn should_ignore_watch_path(path: &Path) -> bool {
    is_ignored_worktree_rel(path)
}

/// Strips `dirs.worktree_root` / `dirs.git_dir` / `dirs.common_dir` before checking whether a
/// filesystem event path should be ignored.
pub fn should_ignore_watch_path_in_repo(path: &Path, dirs: &ResolvedGitDirs) -> bool {
    WatchRootScope::from_dirs(dirs).evaluate(path).is_none()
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

/// Classifies a path relative to a repository's resolved `worktree_root`, `git_dir`, and
/// `common_dir` (handling linked worktrees whose `git_dir`/`common_dir` live outside the worktree).
pub fn classify_watch_path_in_repo(path: &Path, dirs: &ResolvedGitDirs) -> WatchEventKind {
    let scope = WatchRootScope::from_dirs(dirs);
    if WatchRootScope::strip_any(path, &scope.git_dirs).is_some()
        || WatchRootScope::strip_any(path, &scope.common_dirs).is_some()
    {
        return WatchEventKind::GitMetadataChanged;
    }
    if let Some(rel) = WatchRootScope::strip_any(path, &scope.worktree_roots) {
        return classify_watch_path(&rel);
    }
    classify_watch_path(path)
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
        let root_scope = WatchRootScope::from_dirs(&dirs);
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
                let Some(kind) = root_scope.evaluate(path) else {
                    continue;
                };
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
        if dirs.git_dir.is_dir()
            && strip_root_prefix(&dirs.git_dir, &dirs.worktree_root).is_none()
            && strip_root_prefix(&dirs.git_dir, &dirs.common_dir).is_none()
        {
            let _ = watcher.watch(&dirs.git_dir, RecursiveMode::Recursive);
        }

        let max_wait = debounce_window.saturating_mul(4).max(debounce_window);
        let debounce_handle = thread::Builder::new()
            .name("gitrust-fs-debounce".to_string())
            .spawn(move || debounce_loop(&rx, debounce_window, max_wait, &on_change))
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

fn debounce_loop<F>(
    rx: &mpsc::Receiver<WatcherSignal>,
    window: Duration,
    max_wait: Duration,
    on_change: &F,
) where
    F: Fn(WatchEventKind),
{
    let effective_max_wait = max_wait.max(window);
    let mut pending: Option<WatchEventKind> = None;
    let mut deadline = Instant::now();
    let mut max_deadline = Instant::now();

    loop {
        if let Some(kind) = pending {
            let now = Instant::now();
            let effective_deadline = deadline.min(max_deadline);
            if now >= effective_deadline {
                on_change(kind);
                pending = None;
                continue;
            }
            let remaining = effective_deadline.saturating_duration_since(now);
            match rx.recv_timeout(remaining) {
                Ok(WatcherSignal::Event(next)) => {
                    let merged = kind.merge(next);
                    let now = Instant::now();
                    if now >= max_deadline {
                        on_change(merged);
                        pending = None;
                    } else {
                        pending = Some(merged);
                        deadline = (now + window).min(max_deadline);
                    }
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
                    let now = Instant::now();
                    pending = Some(kind);
                    deadline = now + window;
                    max_deadline = now + effective_max_wait;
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
        // WSL UNC paths cannot be cheaply fingerprinted via Windows metadata; always trigger
        // a refresh on focus return so external changes made in WSL terminals are observed.
        if crate::wsl::for_repo(repo_root).is_some() {
            return Ok(FocusRefreshDecision::RefreshNeeded);
        }
        let dirs = resolve_git_dirs(repo_root)?;
        let key = normalize_prefix_key(&dirs.worktree_root);
        match RepoStateStamp::probe(&dirs)? {
            StampProbe::UnsupportedReftable => Ok(FocusRefreshDecision::ReftableFallbackRefresh),
            StampProbe::UnsupportedWsl | StampProbe::ComplexConfig => {
                Ok(FocusRefreshDecision::RefreshNeeded)
            }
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
    #[cfg(test)]
    interval_override: Option<Duration>,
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
                #[cfg(test)]
                interval_override: None,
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

fn wait_for_next_auto_fetch_tick(
    shared: &(Mutex<AutoFetchConfigState>, Condvar),
    next_tick: &mut Option<Instant>,
    scheduled_interval: &mut Option<Duration>,
) -> Option<(Vec<PathBuf>, Duration)> {
    let (lock, cvar) = shared;
    let mut guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    loop {
        if guard.shutdown {
            return None;
        }
        let effective_dur = {
            #[cfg(test)]
            {
                guard
                    .interval_override
                    .or_else(|| guard.interval.as_duration())
            }
            #[cfg(not(test))]
            {
                guard.interval.as_duration()
            }
        };
        let Some(dur) = effective_dur else {
            *next_tick = None;
            *scheduled_interval = None;
            guard = cvar
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            continue;
        };

        // Preserve `next_tick` across repo switches (`reconfigure`) and spurious wakeups
        // so changing the active repo never resets the countdown back to zero.
        let now = Instant::now();
        let tick = match (*scheduled_interval, *next_tick) {
            (Some(prev_dur), Some(prev_tick)) if prev_dur == dur => prev_tick,
            (Some(prev_dur), Some(prev_tick)) if dur < prev_dur => {
                let clamped = prev_tick.min(now + dur);
                *scheduled_interval = Some(dur);
                *next_tick = Some(clamped);
                clamped
            }
            _ => {
                let fresh = now + dur;
                *scheduled_interval = Some(dur);
                *next_tick = Some(fresh);
                fresh
            }
        };

        if now >= tick {
            *next_tick = Some(now + dur);
            let targets: Vec<PathBuf> = match guard.scope {
                AutoFetchScope::ActiveRepoOnly => {
                    guard.targets.first().cloned().into_iter().collect()
                }
                AutoFetchScope::AllInGroup => guard.targets.clone(),
            };
            #[cfg(test)]
            let backoff_base = if guard.interval_override.is_some() {
                dur
            } else {
                dur.max(Duration::from_secs(15))
            };
            #[cfg(not(test))]
            let backoff_base = dur.max(Duration::from_secs(15));
            return Some((targets, backoff_base));
        }

        let remaining = tick.saturating_duration_since(now);
        let (after_wait, _) = cvar
            .wait_timeout(guard, remaining)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard = after_wait;
    }
}

fn auto_fetch_loop<F>(
    shared: &(Mutex<AutoFetchConfigState>, Condvar),
    runtime: &Arc<CoreRuntime>,
    on_fetched: &Arc<F>,
) where
    F: Fn(PathBuf, bool) + Send + Sync + 'static,
{
    let records = Arc::new(Mutex::new(HashMap::<String, AutoFetchRecord>::new()));
    let mut next_tick: Option<Instant> = None;
    let mut scheduled_interval: Option<Duration> = None;
    while let Some((targets_to_fetch, interval)) =
        wait_for_next_auto_fetch_tick(shared, &mut next_tick, &mut scheduled_interval)
    {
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
                        Duration::from_hours(1)
                    } else if failures > 0 {
                        (interval * 2_u32.pow(failures)).min(Duration::from_hours(1))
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

    #[test]
    fn repo_under_build_ancestor_is_not_ignored_and_git_locks_are_filtered() {
        let base = std::env::temp_dir()
            .join(format!("gitrust_watch_build_{}", std::process::id()))
            .join("build")
            .join("myrepo");
        let _ = std::fs::remove_dir_all(base.parent().unwrap().parent().unwrap());
        std::fs::create_dir_all(&base).expect("mkdir");
        GitCommand::in_repo(&base)
            .args(["init", "-b", "main"])
            .run_checked()
            .expect("init");

        let dirs = resolve_git_dirs(&base).expect("resolve dirs");

        // Ancestor `build` folder must NOT drop in-repo source or git metadata events.
        assert!(!should_ignore_watch_path_in_repo(
            &dirs.worktree_root.join("src").join("main.rs"),
            &dirs
        ));
        assert_eq!(
            classify_watch_path_in_repo(&dirs.worktree_root.join("src").join("main.rs"), &dirs),
            WatchEventKind::WorktreeChanged
        );
        assert!(!should_ignore_watch_path_in_repo(
            &dirs.git_dir.join("HEAD"),
            &dirs
        ));
        assert!(!should_ignore_watch_path_in_repo(
            &dirs.git_dir.join("refs").join("heads").join("build"),
            &dirs
        ));
        assert_eq!(
            classify_watch_path_in_repo(&dirs.git_dir.join("HEAD"), &dirs),
            WatchEventKind::GitMetadataChanged
        );

        // In-repo build output folders and nested `.git` lock/log/scratch files MUST be ignored.
        assert!(should_ignore_watch_path_in_repo(
            &dirs
                .worktree_root
                .join("target")
                .join("debug")
                .join("app.exe"),
            &dirs
        ));
        assert!(should_ignore_watch_path_in_repo(
            &dirs.worktree_root.join("build").join("bundle.js"),
            &dirs
        ));
        assert!(should_ignore_watch_path_in_repo(
            &dirs.git_dir.join("refs").join("heads").join("main.lock"),
            &dirs
        ));
        assert!(should_ignore_watch_path_in_repo(
            &dirs
                .git_dir
                .join("worktrees")
                .join("wt1")
                .join("index.lock"),
            &dirs
        ));
        assert!(should_ignore_watch_path_in_repo(
            &dirs
                .git_dir
                .join("worktrees")
                .join("wt1")
                .join("logs")
                .join("HEAD"),
            &dirs
        ));
        assert!(should_ignore_watch_path_in_repo(
            &dirs.git_dir.join("gitrust-commit-index-42"),
            &dirs
        ));
        assert!(should_ignore_watch_path(Path::new(
            "/repo/.git/refs/heads/main.lock"
        )));
        assert!(should_ignore_watch_path(Path::new(
            "/repo/.git/worktrees/wt1/index.lock"
        )));

        // End-to-end watch delivery for a repo nested under a `build` ancestor directory.
        let (tx, rx) = mpsc::channel();
        let _watcher = RepoFileWatcher::start(&base, Duration::from_millis(50), move |kind| {
            let _ = tx.send(kind);
        })
        .expect("start watcher");
        std::fs::write(base.join("app.rs"), "fn main() {}\n").expect("write");
        assert!(
            rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "repo under ancestor `build` directory must still emit watch events"
        );

        let _ = std::fs::remove_dir_all(base.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn debounce_loop_flushes_under_continuous_events_without_starvation() {
        let (tx, rx) = mpsc::channel::<WatcherSignal>();
        let (out_tx, out_rx) = mpsc::channel::<WatchEventKind>();
        let handle = thread::spawn(move || {
            debounce_loop(
                &rx,
                Duration::from_millis(50),
                Duration::from_millis(120),
                &move |kind| {
                    let _ = out_tx.send(kind);
                },
            );
        });

        let start = Instant::now();
        let mut flushed_during_stream = false;
        while start.elapsed() < Duration::from_millis(320) {
            tx.send(WatcherSignal::Event(WatchEventKind::WorktreeChanged))
                .expect("send event");
            if out_rx.try_recv().is_ok() {
                flushed_during_stream = true;
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }

        let _ = tx.send(WatcherSignal::Shutdown);
        handle.join().expect("join debounce thread");
        assert!(
            flushed_during_stream,
            "debounce_loop must flush via max_wait even during continuous writes"
        );
    }

    #[test]
    fn auto_fetch_scheduler_preserves_next_tick_across_reconfigure() {
        let base =
            std::env::temp_dir().join(format!("gitrust_autofetch_tick_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let remote_dir = base.join("remote.git");
        let repo = base.join("work");
        std::fs::create_dir_all(&remote_dir).expect("mkdir bare");
        GitCommand::in_repo(&remote_dir)
            .args(["init", "--bare", "-b", "main"])
            .run_checked()
            .expect("init bare");

        std::fs::create_dir_all(&repo).expect("mkdir repo");
        GitCommand::in_repo(&repo)
            .args(["init", "-b", "main"])
            .run_checked()
            .expect("init repo");
        GitCommand::in_repo(&repo)
            .args(["config", "user.email", "test@gitrust.dev"])
            .run_checked()
            .expect("email");
        GitCommand::in_repo(&repo)
            .args(["config", "user.name", "GitRust Test"])
            .run_checked()
            .expect("name");
        GitCommand::in_repo(&repo)
            .args(["remote", "add", "origin", &remote_dir.to_string_lossy()])
            .run_checked()
            .expect("add remote");
        std::fs::write(repo.join("f.txt"), "hello\n").expect("write");
        GitCommand::in_repo(&repo)
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&repo)
            .args(["commit", "-m", "init"])
            .run_checked()
            .expect("commit");
        GitCommand::in_repo(&repo)
            .args(["push", "-u", "origin", "main"])
            .run_checked()
            .expect("push");

        let runtime = Arc::new(CoreRuntime::with_defaults());
        let (tx, rx) = mpsc::channel::<PathBuf>();
        let state = Arc::new((
            Mutex::new(AutoFetchConfigState {
                interval: AutoFetchInterval::Every5Min,
                interval_override: Some(Duration::from_millis(160)),
                scope: AutoFetchScope::ActiveRepoOnly,
                targets: vec![repo.clone()],
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let shared = Arc::clone(&state);
        let rt_clone = Arc::clone(&runtime);
        let cb = Arc::new(move |p: PathBuf, _ok: bool| {
            let _ = tx.send(p);
        });
        let handle = thread::spawn(move || auto_fetch_loop(&shared, &rt_clone, &cb));
        let scheduler = AutoFetchScheduler {
            state,
            handle: Some(handle),
        };

        // Call `reconfigure` repeatedly much faster than the 160ms interval; previously each
        // `reconfigure` reset the countdown so auto-fetch could starve indefinitely.
        for _ in 0..8 {
            thread::sleep(Duration::from_millis(35));
            scheduler.reconfigure(
                AutoFetchInterval::Every5Min,
                AutoFetchScope::ActiveRepoOnly,
                vec![repo.clone()],
            );
        }

        let fetched = rx.recv_timeout(Duration::from_secs(3));
        drop(scheduler);
        assert!(
            fetched.is_ok(),
            "auto-fetch tick must still fire even when reconfigure() is called frequently"
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
