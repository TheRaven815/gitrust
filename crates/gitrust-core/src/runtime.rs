//! Priority-isolated multi-pool background runtime preventing head-of-line blocking, with
//! per-repository (`git-common-dir`) write locking, request deduplication, debouncing, and
//! generation-based stale-task skipping.

use std::cmp::{Ordering as CmpOrdering, Reverse};
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::ownership::{OwnershipToken, OwnershipTracker};
use crate::platform::normalize_prefix_key;

/// Distinct isolated worker pools to prevent slow or bulk tasks from stalling interactive views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PoolKind {
    /// Local branch, upstream, and ahead/behind status reads.
    Status,
    /// Low-concurrency lightweight dirty count scans for sidebar rows.
    Dirty,
    /// High-priority visible commit graph, changed file list, and diff loads.
    Detail,
    /// Low-priority background prefetching (branch tree, stash/shelf counts, branch badges).
    Prefetch,
    /// User-initiated network fetch operations.
    Fetch,
    /// Scheduled background auto-fetch operations (strictly isolated from manual [`Self::Fetch`]).
    AutoFetch,
    /// Mutating Git operations (commit, pull, push, checkout, stage) serialized per `git-common-dir`.
    Write,
    /// Single-threaded strict FIFO pool for file save/rename/delete operations.
    FileIo,
    /// Folder and nested-repository discovery scans.
    Scan,
}

impl PoolKind {
    const fn thread_name_prefix(self) -> &'static str {
        match self {
            Self::Status => "gitrust-status",
            Self::Dirty => "gitrust-dirty",
            Self::Detail => "gitrust-detail",
            Self::Prefetch => "gitrust-prefetch",
            Self::Fetch => "gitrust-fetch",
            Self::AutoFetch => "gitrust-autofetch",
            Self::Write => "gitrust-write",
            Self::FileIo => "gitrust-fileio",
            Self::Scan => "gitrust-scan",
        }
    }
}

/// Configurable thread counts per isolated pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeConfig {
    pub status_workers: usize,
    pub dirty_workers: usize,
    pub detail_workers: usize,
    pub prefetch_workers: usize,
    pub fetch_workers: usize,
    pub auto_fetch_workers: usize,
    pub write_workers: usize,
    pub scan_workers: usize,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        let cores = thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
        Self {
            status_workers: (cores / 2).clamp(4, 8),
            dirty_workers: (cores / 4).clamp(2, 3),
            detail_workers: (cores / 3).clamp(3, 4),
            prefetch_workers: (cores / 4).clamp(1, 2),
            fetch_workers: (cores / 2).clamp(4, 6),
            auto_fetch_workers: 2,
            write_workers: (cores / 2).clamp(3, 4),
            scan_workers: (cores / 4).clamp(2, 3),
        }
    }
}

/// Strategy used when a task with the same `dedup_key` arrives while one is already in-flight.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CoalesceMode {
    /// Skip the incoming duplicate while an identical task is already in-flight.
    #[default]
    DropDuplicate,
    /// Retain the newest incoming task and automatically run it once the in-flight task finishes,
    /// ensuring trailing filesystem/status updates are never dropped.
    RerunLatest,
}

/// Outcome returned when submitting a task into [`CoreRuntime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitOutcome {
    /// Task was accepted and queued for execution.
    Queued,
    /// An identical in-flight or queued task already exists; skipped cleanly.
    Deduplicated,
    /// An identical task is in-flight; this newest submission was coalesced to run immediately
    /// after the current execution completes (`CoalesceMode::RerunLatest`).
    Coalesced,
    /// Task's ownership token was already stale at submission time.
    SkippedStale,
    /// Runtime is shutting down and no longer accepting work.
    Shutdown,
}

/// Optional metadata governing deduplication, debouncing, and staleness checks for a task.
#[derive(Clone, Default)]
pub struct TaskOptions {
    /// Deduplication key: prevents queueing duplicate identical read/scan requests.
    pub dedup_key: Option<String>,
    /// Coalescing behavior when `dedup_key` is already in-flight.
    pub coalesce_mode: CoalesceMode,
    /// Debounce key + window: rapid repeated submissions with the same key supersede older ones.
    pub debounce: Option<(String, Duration)>,
    /// Ownership guard: if superseded before execution, the task is skipped without running.
    pub ownership: Option<(Arc<OwnershipTracker>, OwnershipToken)>,
}

impl std::fmt::Debug for TaskOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskOptions")
            .field("dedup_key", &self.dedup_key)
            .field("coalesce_mode", &self.coalesce_mode)
            .field("debounce", &self.debounce)
            .field("has_ownership", &self.ownership.is_some())
            .finish()
    }
}

type BoxedTask = Box<dyn FnOnce() + Send + 'static>;

struct PoolQueue {
    tasks: VecDeque<BoxedTask>,
    closed: bool,
    spawned: usize,
    spawning: usize,
    idle: usize,
}

struct PoolShared {
    kind: PoolKind,
    max_workers: usize,
    queue: Mutex<PoolQueue>,
    cvar: Condvar,
    handles: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Clone)]
struct PoolHandle {
    shared: Arc<PoolShared>,
}

impl PoolHandle {
    fn enqueue(&self, task: BoxedTask) -> bool {
        let spawn_idx = {
            let mut queue = match self.shared.queue.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if queue.closed {
                return false;
            }
            queue.tasks.push_back(task);
            if queue.idle > 0 {
                self.shared.cvar.notify_one();
                None
            } else if queue.spawned < self.shared.max_workers {
                let idx = queue.spawned;
                queue.spawned += 1;
                queue.spawning += 1;
                Some(idx)
            } else {
                self.shared.cvar.notify_one();
                None
            }
        };

        if let Some(idx) = spawn_idx {
            let shared_for_thread = Arc::clone(&self.shared);
            let name = format!("{}-{idx}", self.shared.kind.thread_name_prefix());
            let spawn_res = thread::Builder::new()
                .name(name)
                .spawn(move || worker_loop(&shared_for_thread));
            if let Ok(handle) = spawn_res {
                let mut handles = match self.shared.handles.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                handles.push(handle);
                drop(handles);
                let mut queue = match self.shared.queue.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                queue.spawning = queue.spawning.saturating_sub(1);
                if queue.closed && queue.spawning == 0 {
                    self.shared.cvar.notify_all();
                }
            } else {
                let mut queue = match self.shared.queue.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                queue.spawned = queue.spawned.saturating_sub(1);
                queue.spawning = queue.spawning.saturating_sub(1);
                self.shared.cvar.notify_all();
            }
        }
        true
    }
}

struct WorkerPool {
    shared: Arc<PoolShared>,
}

impl WorkerPool {
    /// Creates a lazy worker pool that spawns up to `worker_count` OS threads on demand.
    fn new(kind: PoolKind, worker_count: usize) -> Self {
        let max_workers = worker_count.max(1);
        let shared = Arc::new(PoolShared {
            kind,
            max_workers,
            queue: Mutex::new(PoolQueue {
                tasks: VecDeque::new(),
                closed: false,
                spawned: 0,
                spawning: 0,
                idle: 0,
            }),
            cvar: Condvar::new(),
            handles: Mutex::new(Vec::new()),
        });
        Self { shared }
    }

    fn handle(&self) -> PoolHandle {
        PoolHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    #[cfg(test)]
    fn spawned_worker_count(&self) -> usize {
        let queue = match self.shared.queue.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        queue.spawned
    }

    fn close(&self, discard_pending: bool) {
        let mut queue = match self.shared.queue.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        queue.closed = true;
        if discard_pending {
            queue.tasks.clear();
        }
        self.shared.cvar.notify_all();
    }

    fn join(&mut self) {
        // Wait for any in-flight lazy thread spawn to register its JoinHandle.
        {
            let mut queue = match self.shared.queue.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            while queue.spawning > 0 {
                queue = match self.shared.cvar.wait(queue) {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
        }
        let drained: Vec<JoinHandle<()>> = {
            let mut handles = match self.shared.handles.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            handles.drain(..).collect()
        };
        for handle in drained {
            let _ = handle.join();
        }
    }
}

fn worker_loop(shared: &PoolShared) {
    loop {
        let next_task = {
            let mut queue = match shared.queue.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            loop {
                if let Some(task) = queue.tasks.pop_front() {
                    break Some(task);
                }
                if queue.closed {
                    break None;
                }
                queue.idle += 1;
                queue = match shared.cvar.wait(queue) {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                queue.idle = queue.idle.saturating_sub(1);
            }
        };

        let Some(task) = next_task else {
            break;
        };
        // Catch panics inside individual tasks so one faulty task never kills a worker thread.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
    }
}

/// Per-repository (`git-common-dir`) lock table enabling parallel writes across distinct repos
/// while strictly serializing concurrent mutations targeting the same repo or linked worktrees.
///
/// Entries are held via [`Weak`] references so removed/inactive repositories release their mutexes
/// automatically instead of accumulating indefinitely.
#[derive(Debug, Default)]
pub struct RepoLockTable {
    locks: Mutex<HashMap<String, Weak<Mutex<()>>>>,
}

impl RepoLockTable {
    pub fn lock_for(&self, repo_or_common_dir: &Path) -> Arc<Mutex<()>> {
        let key = normalize_prefix_key(repo_or_common_dir);
        let mut map = match self.locks.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
            return existing;
        }
        if map.len() >= 64 {
            map.retain(|_, weak| weak.strong_count() > 0);
        }
        let arc = Arc::new(Mutex::new(()));
        map.insert(key, Arc::downgrade(&arc));
        arc
    }

    #[cfg(test)]
    fn entry_count(&self) -> usize {
        let map = match self.locks.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        map.len()
    }
}

fn global_repo_locks() -> &'static Arc<RepoLockTable> {
    static LOCKS: OnceLock<Arc<RepoLockTable>> = OnceLock::new();
    LOCKS.get_or_init(|| Arc::new(RepoLockTable::default()))
}

/// Acquires the process-wide per-repository mutex keyed by `git-common-dir` (or repository root).
///
/// Shared by [`CoreRuntime::submit_write`] and direct synchronous mutation engines (such as
/// scratch-index staging and commits) so linked worktrees never race on `.git/index` or refs.
pub fn repo_write_lock(repo_or_common_dir: &Path) -> Arc<Mutex<()>> {
    global_repo_locks().lock_for(repo_or_common_dir)
}

/// Resolves `repo_path`'s Git directories, acquires the shared per-repository write lock on
/// `common_dir`, and runs `op` while holding the lock.
pub(crate) fn with_repo_write_lock<T>(
    repo_path: &Path,
    op: impl FnOnce(&crate::worktree::ResolvedGitDirs) -> crate::error::CoreResult<T>,
) -> crate::error::CoreResult<T> {
    let dirs = crate::worktree::resolve_git_dirs(repo_path)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    op(&dirs)
}

#[derive(Default)]
struct DedupState {
    in_flight: HashSet<(PoolKind, String)>,
    pending_rerun: HashMap<(PoolKind, String), (PoolHandle, BoxedTask)>,
}

struct DedupGuard {
    state: Arc<Mutex<DedupState>>,
    entry: (PoolKind, String),
}

impl Drop for DedupGuard {
    fn drop(&mut self) {
        let next = {
            let mut state = match self.state.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some((pool, task)) = state.pending_rerun.remove(&self.entry) {
                Some((pool, task))
            } else {
                state.in_flight.remove(&self.entry);
                None
            }
        };

        if let Some((pool, task)) = next {
            let next_guard = Self {
                state: Arc::clone(&self.state),
                entry: self.entry.clone(),
            };
            let enqueued = pool.enqueue(Box::new(move || {
                let _guard = next_guard;
                task();
            }));
            if !enqueued {
                let mut state = match self.state.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                state.in_flight.remove(&self.entry);
            }
        }
    }
}

struct ScheduledDebounce {
    deadline: Instant,
    seq: u64,
    key: String,
    dispatch: BoxedTask,
    ownership: Option<(Arc<OwnershipTracker>, OwnershipToken)>,
}

impl PartialEq for ScheduledDebounce {
    fn eq(&self, other: &Self) -> bool {
        self.deadline == other.deadline && self.seq == other.seq
    }
}

impl Eq for ScheduledDebounce {}

impl PartialOrd for ScheduledDebounce {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for ScheduledDebounce {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.deadline
            .cmp(&other.deadline)
            .then_with(|| self.seq.cmp(&other.seq))
    }
}

struct DebounceState {
    heap: BinaryHeap<Reverse<ScheduledDebounce>>,
    latest_seq: HashMap<String, u64>,
    draining: bool,
    spawned: bool,
}

/// Dedicated single-thread timer wheel for debounced tasks so worker pool threads are never
/// occupied by sleep loops. The timer thread is spawned lazily on the first debounced task.
struct DebounceScheduler {
    state: Arc<(Mutex<DebounceState>, Condvar)>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl DebounceScheduler {
    fn new() -> Self {
        let state = Arc::new((
            Mutex::new(DebounceState {
                heap: BinaryHeap::new(),
                latest_seq: HashMap::new(),
                draining: false,
                spawned: false,
            }),
            Condvar::new(),
        ));

        Self {
            state,
            handle: Mutex::new(None),
        }
    }

    fn schedule(
        &self,
        key: String,
        seq: u64,
        delay: Duration,
        ownership: Option<(Arc<OwnershipTracker>, OwnershipToken)>,
        dispatch: BoxedTask,
    ) -> bool {
        let (lock, cvar) = &*self.state;
        let should_spawn = {
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if st.draining {
                return false;
            }
            st.latest_seq.insert(key.clone(), seq);
            st.heap.push(Reverse(ScheduledDebounce {
                deadline: Instant::now() + delay,
                seq,
                key,
                dispatch,
                ownership,
            }));
            cvar.notify_one();
            if st.spawned {
                false
            } else {
                st.spawned = true;
                true
            }
        };
        if should_spawn {
            let shared = Arc::clone(&self.state);
            if let Ok(handle) = thread::Builder::new()
                .name("gitrust-debounce".to_string())
                .spawn(move || debounce_loop(&shared))
            {
                let mut slot = match self.handle.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                *slot = Some(handle);
            } else {
                let mut st = match lock.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                st.spawned = false;
                return false;
            }
        }
        true
    }

    fn shutdown(&mut self) {
        let (lock, cvar) = &*self.state;
        {
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            st.draining = true;
            st.heap.clear();
            st.latest_seq.clear();
            cvar.notify_all();
        }
        let handle = {
            let mut slot = match self.handle.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            slot.take()
        };
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

fn debounce_loop(shared: &(Mutex<DebounceState>, Condvar)) {
    let (lock, cvar) = shared;
    loop {
        let ready: Option<ScheduledDebounce> = {
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            loop {
                if st.draining {
                    return;
                }
                // Pop any superseded entries eagerly so they don't delay shutdown or leak memory.
                while let Some(Reverse(top)) = st.heap.peek() {
                    if st.latest_seq.get(&top.key) == Some(&top.seq) {
                        break;
                    }
                    let _ = st.heap.pop();
                }

                let Some(Reverse(top)) = st.heap.peek() else {
                    st = match cvar.wait(st) {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    continue;
                };

                let now = Instant::now();
                if top.deadline <= now {
                    let Reverse(entry) = st.heap.pop().expect("peeked entry exists");
                    // Evict completed key so `latest_seq` never grows unboundedly.
                    if st.latest_seq.get(&entry.key) == Some(&entry.seq) {
                        st.latest_seq.remove(&entry.key);
                        break Some(entry);
                    }
                    continue;
                }

                let wait = top.deadline.saturating_duration_since(now);
                st = match cvar.wait_timeout(st, wait) {
                    Ok((g, _)) => g,
                    Err(poisoned) => poisoned.into_inner().0,
                };
            }
        };

        if let Some(entry) = ready {
            if let Some((tracker, token)) = &entry.ownership
                && !tracker.is_current(token)
            {
                continue;
            }
            (entry.dispatch)();
        }
    }
}

fn dispatch_with_dedup(
    dedup: &Arc<Mutex<DedupState>>,
    pool: PoolKind,
    pool_handle: PoolHandle,
    dedup_key: Option<String>,
    coalesce_mode: CoalesceMode,
    ownership: Option<(Arc<OwnershipTracker>, OwnershipToken)>,
    task: BoxedTask,
) -> SubmitOutcome {
    if let Some((tracker, token)) = &ownership
        && !tracker.is_current(token)
    {
        return SubmitOutcome::SkippedStale;
    }

    let dedup_guard = if let Some(key) = dedup_key {
        let entry = (pool, key);
        let mut state = match dedup.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !state.in_flight.insert(entry.clone()) {
            match coalesce_mode {
                CoalesceMode::DropDuplicate => return SubmitOutcome::Deduplicated,
                CoalesceMode::RerunLatest => {
                    let own = ownership;
                    let coalesced_task: BoxedTask = Box::new(move || {
                        if let Some((tracker, token)) = &own
                            && !tracker.is_current(token)
                        {
                            return;
                        }
                        task();
                    });
                    state
                        .pending_rerun
                        .insert(entry, (pool_handle, coalesced_task));
                    return SubmitOutcome::Coalesced;
                }
            }
        }
        Some(DedupGuard {
            state: Arc::clone(dedup),
            entry,
        })
    } else {
        None
    };

    let wrapped: BoxedTask = Box::new(move || {
        let _dedup = dedup_guard;
        if let Some((tracker, token)) = &ownership
            && !tracker.is_current(token)
        {
            return;
        }
        task();
    });

    if pool_handle.enqueue(wrapped) {
        SubmitOutcome::Queued
    } else {
        SubmitOutcome::Shutdown
    }
}

/// Priority-isolated multi-pool background execution runtime for `GitRust`.
pub struct CoreRuntime {
    status: WorkerPool,
    dirty: WorkerPool,
    detail: WorkerPool,
    prefetch: WorkerPool,
    fetch: WorkerPool,
    auto_fetch: WorkerPool,
    write: WorkerPool,
    file_io: WorkerPool,
    scan: WorkerPool,

    debounce: DebounceScheduler,
    repo_locks: Arc<RepoLockTable>,
    dedup: Arc<Mutex<DedupState>>,
    next_debounce_seq: AtomicU64,
    shutting_down: AtomicBool,
}

impl std::fmt::Debug for CoreRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreRuntime")
            .field("shutting_down", &self.shutting_down.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl CoreRuntime {
    /// Initializes all 9 priority-isolated worker pools with the given [`RuntimeConfig`].
    pub fn new(config: RuntimeConfig) -> Self {
        Self {
            status: WorkerPool::new(PoolKind::Status, config.status_workers),
            dirty: WorkerPool::new(PoolKind::Dirty, config.dirty_workers),
            detail: WorkerPool::new(PoolKind::Detail, config.detail_workers),
            prefetch: WorkerPool::new(PoolKind::Prefetch, config.prefetch_workers),
            fetch: WorkerPool::new(PoolKind::Fetch, config.fetch_workers),
            auto_fetch: WorkerPool::new(PoolKind::AutoFetch, config.auto_fetch_workers),
            write: WorkerPool::new(PoolKind::Write, config.write_workers),
            // File I/O is strictly single-threaded FIFO to preserve save/rename/delete ordering.
            file_io: WorkerPool::new(PoolKind::FileIo, 1),
            scan: WorkerPool::new(PoolKind::Scan, config.scan_workers),
            debounce: DebounceScheduler::new(),
            repo_locks: Arc::clone(global_repo_locks()),
            dedup: Arc::new(Mutex::new(DedupState::default())),
            next_debounce_seq: AtomicU64::new(1),
            shutting_down: AtomicBool::new(false),
        }
    }

    /// Initializes the runtime with recommended desktop defaults.
    pub fn with_defaults() -> Self {
        Self::new(RuntimeConfig::default())
    }

    /// Submits a task into the specified isolated pool.
    pub fn submit<F>(&self, pool: PoolKind, options: TaskOptions, task: F) -> SubmitOutcome
    where
        F: FnOnce() + Send + 'static,
    {
        if self.shutting_down.load(Ordering::Acquire) {
            return SubmitOutcome::Shutdown;
        }

        if let Some((tracker, token)) = &options.ownership
            && !tracker.is_current(token)
        {
            return SubmitOutcome::SkippedStale;
        }

        let ownership = options.ownership;
        let pool_handle = self.pool_ref(pool).handle();
        let dedup_key = options.dedup_key;
        let coalesce_mode = options.coalesce_mode;

        if let Some((key, delay)) = options.debounce {
            // Defer `dedup_key` registration until the debounce timer actually fires so
            // subsequent bursts extend the debounce window instead of being dropped or double-run.
            let seq = self.next_debounce_seq.fetch_add(1, Ordering::AcqRel);
            let dedup = Arc::clone(&self.dedup);
            let ownership_for_dispatch = ownership.clone();
            let dispatch: BoxedTask = Box::new(move || {
                let _ = dispatch_with_dedup(
                    &dedup,
                    pool,
                    pool_handle,
                    dedup_key,
                    coalesce_mode,
                    ownership_for_dispatch,
                    Box::new(task),
                );
            });
            if self.debounce.schedule(key, seq, delay, ownership, dispatch) {
                SubmitOutcome::Queued
            } else {
                SubmitOutcome::Shutdown
            }
        } else {
            dispatch_with_dedup(
                &self.dedup,
                pool,
                pool_handle,
                dedup_key,
                coalesce_mode,
                ownership,
                Box::new(task),
            )
        }
    }

    /// Submits a mutating Git task into the [`PoolKind::Write`] pool while holding an exclusive
    /// per-repository lock keyed by `repo_or_common_dir`.
    ///
    /// Tasks targeting *different* repositories run concurrently, whereas tasks targeting the
    /// *same* worktree or linked worktrees sharing the same `git-common-dir` execute strictly
    /// one at a time.
    pub fn submit_write<F>(
        &self,
        repo_or_common_dir: PathBuf,
        options: TaskOptions,
        task: F,
    ) -> SubmitOutcome
    where
        F: FnOnce() + Send + 'static,
    {
        let locks = Arc::clone(&self.repo_locks);
        self.submit(PoolKind::Write, options, move || {
            let repo_mutex = locks.lock_for(&repo_or_common_dir);
            let _guard = match repo_mutex.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            task();
        })
    }

    /// Submits a file mutation into the strictly single-threaded FIFO [`PoolKind::FileIo`] pool.
    pub fn submit_file_io<F>(&self, task: F) -> SubmitOutcome
    where
        F: FnOnce() + Send + 'static,
    {
        self.submit(PoolKind::FileIo, TaskOptions::default(), task)
    }

    /// Stops the debounce scheduler and all worker pools promptly: pending future debounce timers
    /// and queued cancellable read/prefetch/fetch/scan tasks are discarded, while already-queued
    /// mutating `Write` and `FileIo` tasks drain cleanly before workers exit.
    pub fn shutdown(&mut self) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        // Discard un-fired future debounce timers immediately so shutdown never stalls.
        self.debounce.shutdown();

        // Drop pending coalesced reruns for cancellable non-mutating pools.
        {
            let mut dedup = match self.dedup.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            dedup
                .pending_rerun
                .retain(|(kind, _), _| matches!(kind, PoolKind::Write | PoolKind::FileIo));
        }

        // Close all queues first (discarding queued work on cancellable pools) before joining.
        self.status.close(true);
        self.dirty.close(true);
        self.detail.close(true);
        self.prefetch.close(true);
        self.fetch.close(true);
        self.auto_fetch.close(true);
        self.scan.close(true);
        self.write.close(false);
        self.file_io.close(false);

        self.status.join();
        self.dirty.join();
        self.detail.join();
        self.prefetch.join();
        self.fetch.join();
        self.auto_fetch.join();
        self.scan.join();
        self.write.join();
        self.file_io.join();
    }

    fn pool_ref(&self, kind: PoolKind) -> &WorkerPool {
        match kind {
            PoolKind::Status => &self.status,
            PoolKind::Dirty => &self.dirty,
            PoolKind::Detail => &self.detail,
            PoolKind::Prefetch => &self.prefetch,
            PoolKind::Fetch => &self.fetch,
            PoolKind::AutoFetch => &self.auto_fetch,
            PoolKind::Write => &self.write,
            PoolKind::FileIo => &self.file_io,
            PoolKind::Scan => &self.scan,
        }
    }
}

impl Drop for CoreRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;
    use crate::worktree::{PathRevision, WorktreeId};

    #[test]
    fn write_pool_serializes_same_repo_and_parallelizes_different_repos() {
        let mut runtime = CoreRuntime::with_defaults();

        // 1. Same common_dir must NOT overlap.
        let active_same = Arc::new(AtomicU64::new(0));
        let max_concurrent_same = Arc::new(AtomicU64::new(0));
        let done_same = Arc::new(Mutex::new(0usize));
        let done_cvar = Arc::new(Condvar::new());

        for _ in 0..4 {
            let active = Arc::clone(&active_same);
            let max_c = Arc::clone(&max_concurrent_same);
            let done = Arc::clone(&done_same);
            let cvar = Arc::clone(&done_cvar);
            let outcome = runtime.submit_write(
                PathBuf::from(r"C:\repos\shared\.git"),
                TaskOptions::default(),
                move || {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_c.fetch_max(now, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(15));
                    active.fetch_sub(1, Ordering::SeqCst);
                    let mut count = done.lock().unwrap();
                    *count += 1;
                    cvar.notify_all();
                },
            );
            assert_eq!(outcome, SubmitOutcome::Queued);
        }

        {
            let mut count = done_same.lock().unwrap();
            while *count < 4 {
                count = done_cvar.wait(count).unwrap();
            }
        }
        assert_eq!(max_concurrent_same.load(Ordering::SeqCst), 1);

        // 2. Two distinct repos MUST be able to meet concurrently on a Barrier.
        let barrier = Arc::new(Barrier::new(2));
        for repo in [r"C:\repos\repo_a\.git", r"C:\repos\repo_b\.git"] {
            let b = Arc::clone(&barrier);
            runtime.submit_write(PathBuf::from(repo), TaskOptions::default(), move || {
                b.wait();
            });
        }

        runtime.shutdown();
    }

    #[test]
    fn file_io_pool_preserves_strict_fifo_order() {
        let mut runtime = CoreRuntime::with_defaults();
        let order = Arc::new(Mutex::new(Vec::new()));

        for idx in 0..25u32 {
            let log = Arc::clone(&order);
            runtime.submit_file_io(move || {
                log.lock().unwrap().push(idx);
            });
        }

        runtime.shutdown();
        let recorded: Vec<u32> = order.lock().unwrap().clone();
        let expected: Vec<u32> = (0..25u32).collect();
        assert_eq!(recorded, expected);
    }

    #[test]
    fn deduplication_skips_in_flight_duplicate_requests() {
        let mut runtime = CoreRuntime::with_defaults();
        let gate = Arc::new(Barrier::new(2));
        let gate_worker = Arc::clone(&gate);

        let first = runtime.submit(
            PoolKind::Status,
            TaskOptions {
                dedup_key: Some("status:wt#1".into()),
                ..TaskOptions::default()
            },
            move || {
                gate_worker.wait();
            },
        );
        assert_eq!(first, SubmitOutcome::Queued);

        let second = runtime.submit(
            PoolKind::Status,
            TaskOptions {
                dedup_key: Some("status:wt#1".into()),
                ..TaskOptions::default()
            },
            || {},
        );
        assert_eq!(second, SubmitOutcome::Deduplicated);

        // Release worker and shut down cleanly.
        gate.wait();
        runtime.shutdown();
    }

    #[test]
    fn stale_ownership_and_debounce_skip_obsolete_work() {
        let mut runtime = CoreRuntime::with_defaults();
        let tracker = Arc::new(OwnershipTracker::new());
        let old_token = tracker.activate(WorktreeId(1), PathRevision::INITIAL, Some("main".into()));
        let new_token = tracker.activate(WorktreeId(2), PathRevision::INITIAL, Some("dev".into()));

        // Submitting with stale token is immediately rejected.
        let skipped = runtime.submit(
            PoolKind::Detail,
            TaskOptions {
                ownership: Some((Arc::clone(&tracker), old_token)),
                ..TaskOptions::default()
            },
            || panic!("stale task must never run"),
        );
        assert_eq!(skipped, SubmitOutcome::SkippedStale);

        // Debounced rapid selection: only the final value should run.
        let ran_values = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        for val in 1..=3u32 {
            let log = Arc::clone(&ran_values);
            runtime.submit(
                PoolKind::Detail,
                TaskOptions {
                    debounce: Some(("commit_select".into(), Duration::from_millis(35))),
                    ownership: Some((Arc::clone(&tracker), new_token.clone())),
                    ..TaskOptions::default()
                },
                move || {
                    let (lock, cvar) = &*log;
                    lock.lock().unwrap().push(val);
                    cvar.notify_all();
                },
            );
        }

        let (lock, cvar) = &*ran_values;
        let mut executed = lock.lock().unwrap();
        while executed.is_empty() {
            let (g, timeout) = cvar.wait_timeout(executed, Duration::from_secs(2)).unwrap();
            executed = g;
            assert!(!timeout.timed_out(), "debounced task did not execute");
        }
        let recorded = executed.clone();
        drop(executed);
        runtime.shutdown();
        assert_eq!(recorded, vec![3]);
    }

    #[test]
    fn debounce_does_not_starve_single_worker_pool() {
        let cfg = RuntimeConfig {
            detail_workers: 1,
            ..RuntimeConfig::default()
        };
        let mut runtime = CoreRuntime::new(cfg);

        // Schedule 5 long-debounced tasks on a 1-worker Detail pool.
        for idx in 0..5 {
            runtime.submit(
                PoolKind::Detail,
                TaskOptions {
                    debounce: Some((format!("slow_{idx}"), Duration::from_millis(400))),
                    ..TaskOptions::default()
                },
                || {},
            );
        }

        // An immediate task on the same 1-worker pool must run promptly without waiting 400ms.
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let done_worker = Arc::clone(&done);
        let start = Instant::now();
        runtime.submit(PoolKind::Detail, TaskOptions::default(), move || {
            let (lock, cvar) = &*done_worker;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        });

        let (lock, cvar) = &*done;
        let mut finished = lock.lock().unwrap();
        while !*finished {
            let (g, timeout) = cvar
                .wait_timeout(finished, Duration::from_millis(250))
                .unwrap();
            finished = g;
            assert!(
                !timeout.timed_out(),
                "immediate task was starved by pending debounced tasks"
            );
        }
        assert!(start.elapsed() < Duration::from_millis(300));
        runtime.shutdown();
    }

    #[test]
    fn rerun_latest_coalesces_trailing_updates_without_dropping_them() {
        let mut runtime = CoreRuntime::with_defaults();
        let gate = Arc::new(Barrier::new(2));
        let gate_worker = Arc::clone(&gate);
        let log = Arc::new((Mutex::new(Vec::new()), Condvar::new()));

        let log1 = Arc::clone(&log);
        let first = runtime.submit(
            PoolKind::Status,
            TaskOptions {
                dedup_key: Some("status:wt#9".into()),
                coalesce_mode: CoalesceMode::RerunLatest,
                ..TaskOptions::default()
            },
            move || {
                log1.0.lock().unwrap().push(1u32);
                log1.1.notify_all();
                gate_worker.wait();
            },
        );
        assert_eq!(first, SubmitOutcome::Queued);

        // Two updates arrive while first is in-flight; 2 should be superseded by 3, and 3 must run.
        let log2 = Arc::clone(&log);
        let second = runtime.submit(
            PoolKind::Status,
            TaskOptions {
                dedup_key: Some("status:wt#9".into()),
                coalesce_mode: CoalesceMode::RerunLatest,
                ..TaskOptions::default()
            },
            move || {
                log2.0.lock().unwrap().push(2u32);
                log2.1.notify_all();
            },
        );
        assert_eq!(second, SubmitOutcome::Coalesced);

        let log3 = Arc::clone(&log);
        let third = runtime.submit(
            PoolKind::Status,
            TaskOptions {
                dedup_key: Some("status:wt#9".into()),
                coalesce_mode: CoalesceMode::RerunLatest,
                ..TaskOptions::default()
            },
            move || {
                log3.0.lock().unwrap().push(3u32);
                log3.1.notify_all();
            },
        );
        assert_eq!(third, SubmitOutcome::Coalesced);

        gate.wait();
        {
            let mut recorded = log.0.lock().unwrap();
            while recorded.len() < 2 {
                let (g, timeout) = log
                    .1
                    .wait_timeout(recorded, Duration::from_secs(2))
                    .unwrap();
                recorded = g;
                assert!(!timeout.timed_out(), "coalesced rerun task did not execute");
            }
        }
        runtime.shutdown();
        assert_eq!(*log.0.lock().unwrap(), vec![1, 3]);
    }

    #[test]
    fn default_config_scales_within_expected_bounds() {
        let cfg = RuntimeConfig::default();
        assert!((4..=8).contains(&cfg.status_workers));
        assert!((2..=3).contains(&cfg.dirty_workers));
        assert!((3..=4).contains(&cfg.detail_workers));
        assert!((4..=6).contains(&cfg.fetch_workers));
        assert_eq!(cfg.auto_fetch_workers, 2);
    }

    #[test]
    fn dedup_key_with_debounce_extends_timer_and_runs_latest_once() {
        let mut runtime = CoreRuntime::with_defaults();
        let ran = Arc::new((Mutex::new(Vec::new()), Condvar::new()));

        for (mode_idx, mode) in [CoalesceMode::DropDuplicate, CoalesceMode::RerunLatest]
            .into_iter()
            .enumerate()
        {
            let key = format!("debounced_dedup_{mode_idx}");
            for val in 1..=3u32 {
                let ran_clone = Arc::clone(&ran);
                let outcome = runtime.submit(
                    PoolKind::Detail,
                    TaskOptions {
                        dedup_key: Some(key.clone()),
                        coalesce_mode: mode,
                        debounce: Some((key.clone(), Duration::from_millis(150))),
                        ownership: None,
                    },
                    move || {
                        let (lock, cvar) = &*ran_clone;
                        lock.lock().unwrap().push((mode_idx, val));
                        cvar.notify_all();
                    },
                );
                assert_eq!(outcome, SubmitOutcome::Queued);
                thread::sleep(Duration::from_millis(10));
            }
        }

        let (lock, cvar) = &*ran;
        let mut guard = lock.lock().unwrap();
        while guard.len() < 2 {
            let (g, timeout) = cvar.wait_timeout(guard, Duration::from_secs(2)).unwrap();
            guard = g;
            assert!(!timeout.timed_out(), "debounced+dedup tasks did not finish");
        }
        // Give a brief window to confirm no stray duplicate rerun happens.
        drop(guard);
        thread::sleep(Duration::from_millis(60));
        let recorded = lock.lock().unwrap().clone();
        runtime.shutdown();
        assert_eq!(recorded.len(), 2);
        assert!(recorded.contains(&(0, 3)));
        assert!(recorded.contains(&(1, 3)));
    }

    #[test]
    fn shutdown_discards_pending_debounce_and_cancellable_read_tasks_promptly() {
        let cfg = RuntimeConfig {
            prefetch_workers: 1,
            fetch_workers: 1,
            ..RuntimeConfig::default()
        };
        let mut runtime = CoreRuntime::new(cfg);

        // Schedule a long-horizon debounced task that must NOT delay shutdown.
        let debounce_ran = Arc::new(AtomicBool::new(false));
        let debounce_flag = Arc::clone(&debounce_ran);
        runtime.submit(
            PoolKind::Detail,
            TaskOptions {
                debounce: Some(("never_wait".into(), Duration::from_secs(10))),
                ..TaskOptions::default()
            },
            move || {
                debounce_flag.store(true, Ordering::SeqCst);
            },
        );

        // Occupy the single Prefetch worker briefly and queue a second slow task behind it.
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let started_w = Arc::clone(&started);
        runtime.submit(PoolKind::Prefetch, TaskOptions::default(), move || {
            let (lock, cvar) = &*started_w;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
            thread::sleep(Duration::from_millis(40));
        });
        let queued_prefetch_ran = Arc::new(AtomicBool::new(false));
        let queued_flag = Arc::clone(&queued_prefetch_ran);
        runtime.submit(PoolKind::Prefetch, TaskOptions::default(), move || {
            queued_flag.store(true, Ordering::SeqCst);
        });

        // Wait until first Prefetch task is running so the second is still queued.
        {
            let (lock, cvar) = &*started;
            let mut g = lock.lock().unwrap();
            while !*g {
                g = cvar.wait(g).unwrap();
            }
        }

        let t0 = Instant::now();
        runtime.shutdown();
        let elapsed = t0.elapsed();

        assert!(
            elapsed < Duration::from_secs(1),
            "shutdown stalled for {elapsed:?} waiting on pending debounce/prefetch work"
        );
        assert!(!debounce_ran.load(Ordering::SeqCst));
        assert!(!queued_prefetch_ran.load(Ordering::SeqCst));
    }

    #[test]
    fn lazy_worker_pools_start_with_zero_threads_and_repo_lock_table_reclaims_weak_entries() {
        let mut runtime = CoreRuntime::with_defaults();
        assert_eq!(runtime.status.spawned_worker_count(), 0);
        assert_eq!(runtime.scan.spawned_worker_count(), 0);
        assert_eq!(runtime.auto_fetch.spawned_worker_count(), 0);
        assert_eq!(runtime.prefetch.spawned_worker_count(), 0);

        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let done_w = Arc::clone(&done);
        assert_eq!(
            runtime.submit(PoolKind::Status, TaskOptions::default(), move || {
                let (lock, cvar) = &*done_w;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
            }),
            SubmitOutcome::Queued
        );
        {
            let (lock, cvar) = &*done;
            let mut g = lock.lock().unwrap();
            while !*g {
                g = cvar.wait(g).unwrap();
            }
        }
        assert_eq!(runtime.status.spawned_worker_count(), 1);
        assert_eq!(runtime.scan.spawned_worker_count(), 0);
        runtime.shutdown();

        // RepoLockTable shares the same Arc while held and prunes dead weak refs once dropped.
        let table = RepoLockTable::default();
        let p0 = PathBuf::from("/tmp/repo-0");
        let a1 = table.lock_for(&p0);
        let a2 = table.lock_for(&p0);
        assert!(Arc::ptr_eq(&a1, &a2));
        drop(a1);
        drop(a2);

        // Insert > 64 transient repo paths and drop them immediately; pruning keeps the map tiny.
        for i in 1..=80 {
            let _tmp = table.lock_for(&PathBuf::from(format!("/tmp/ephemeral-repo-{i}")));
        }
        assert!(
            table.entry_count() < 64,
            "expected dead Weak repo locks to be pruned, got {}",
            table.entry_count()
        );
    }
}
