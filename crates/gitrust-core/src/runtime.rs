//! Priority-isolated multi-pool background runtime preventing head-of-line blocking, with
//! per-repository (`git-common-dir`) write locking, request deduplication, debouncing, and
//! generation-based stale-task skipping.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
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
        Self {
            status_workers: 2,
            dirty_workers: 1,
            detail_workers: 2,
            prefetch_workers: 1,
            fetch_workers: 2,
            auto_fetch_workers: 1,
            write_workers: 3,
            scan_workers: 2,
        }
    }
}

/// Outcome returned when submitting a task into [`CoreRuntime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitOutcome {
    /// Task was accepted and queued for execution.
    Queued,
    /// An identical in-flight or queued task already exists; skipped cleanly.
    Deduplicated,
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
    /// Debounce key + window: rapid repeated submissions with the same key supersede older ones.
    pub debounce: Option<(String, Duration)>,
    /// Ownership guard: if superseded before execution, the task is skipped without running.
    pub ownership: Option<(Arc<OwnershipTracker>, OwnershipToken)>,
}

impl std::fmt::Debug for TaskOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskOptions")
            .field("dedup_key", &self.dedup_key)
            .field("debounce", &self.debounce)
            .field("has_ownership", &self.ownership.is_some())
            .finish()
    }
}

type BoxedTask = Box<dyn FnOnce() + Send + 'static>;

struct PoolQueue {
    tasks: VecDeque<BoxedTask>,
    closed: bool,
}

struct WorkerPool {
    state: Arc<(Mutex<PoolQueue>, Condvar)>,
    handles: Vec<JoinHandle<()>>,
}

impl WorkerPool {
    fn new(kind: PoolKind, worker_count: usize) -> Self {
        let count = worker_count.max(1);
        let state = Arc::new((
            Mutex::new(PoolQueue {
                tasks: VecDeque::new(),
                closed: false,
            }),
            Condvar::new(),
        ));

        let mut handles = Vec::with_capacity(count);
        for idx in 0..count {
            let shared = Arc::clone(&state);
            let name = format!("{}-{idx}", kind.thread_name_prefix());
            let handle = thread::Builder::new()
                .name(name)
                .spawn(move || worker_loop(&shared))
                .expect("failed to spawn runtime worker thread");
            handles.push(handle);
        }

        Self { state, handles }
    }

    fn enqueue(&self, task: BoxedTask) -> bool {
        let (lock, cvar) = &*self.state;
        let mut queue = match lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if queue.closed {
            return false;
        }
        queue.tasks.push_back(task);
        cvar.notify_one();
        true
    }

    fn shutdown(&mut self) {
        let (lock, cvar) = &*self.state;
        {
            let mut queue = match lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            queue.closed = true;
            cvar.notify_all();
        }
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_loop(shared: &(Mutex<PoolQueue>, Condvar)) {
    let (lock, cvar) = shared;
    loop {
        let next_task = {
            let mut queue = match lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            while queue.tasks.is_empty() && !queue.closed {
                queue = match cvar.wait(queue) {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
            if let Some(task) = queue.tasks.pop_front() {
                Some(task)
            } else if queue.closed {
                None
            } else {
                continue;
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
#[derive(Debug, Default)]
pub struct RepoLockTable {
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl RepoLockTable {
    pub fn lock_for(&self, repo_or_common_dir: &Path) -> Arc<Mutex<()>> {
        let key = normalize_prefix_key(repo_or_common_dir);
        let mut map = match self.locks.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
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

struct DedupGuard {
    in_flight: Arc<Mutex<HashSet<(PoolKind, String)>>>,
    entry: (PoolKind, String),
}

impl Drop for DedupGuard {
    fn drop(&mut self) {
        let mut set = match self.in_flight.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        set.remove(&self.entry);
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

    repo_locks: Arc<RepoLockTable>,
    in_flight_dedup: Arc<Mutex<HashSet<(PoolKind, String)>>>,
    debounce_seqs: Arc<Mutex<HashMap<String, u64>>>,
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
            repo_locks: Arc::clone(global_repo_locks()),
            in_flight_dedup: Arc::new(Mutex::new(HashSet::new())),
            debounce_seqs: Arc::new(Mutex::new(HashMap::new())),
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

        let dedup_guard = if let Some(key) = options.dedup_key {
            let entry = (pool, key);
            let mut set = match self.in_flight_dedup.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if !set.insert(entry.clone()) {
                return SubmitOutcome::Deduplicated;
            }
            Some(DedupGuard {
                in_flight: Arc::clone(&self.in_flight_dedup),
                entry,
            })
        } else {
            None
        };

        let debounce_spec = options.debounce.map(|(key, delay)| {
            let seq = self.next_debounce_seq.fetch_add(1, Ordering::AcqRel);
            {
                let mut map = match self.debounce_seqs.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                map.insert(key.clone(), seq);
            }
            (key, seq, delay, Arc::clone(&self.debounce_seqs))
        });

        let ownership = options.ownership;

        let wrapped: BoxedTask = Box::new(move || {
            let _dedup = dedup_guard;

            if let Some((key, seq, delay, seqs)) = debounce_spec {
                let deadline = Instant::now() + delay;
                while Instant::now() < deadline {
                    // Check early whether a newer submission already superseded us.
                    let current_seq = {
                        let map = match seqs.lock() {
                            Ok(g) => g,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                        map.get(&key).copied()
                    };
                    if current_seq != Some(seq) {
                        return;
                    }
                    if let Some((tracker, token)) = &ownership
                        && !tracker.is_current(token)
                    {
                        return;
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    thread::sleep(remaining.min(Duration::from_millis(10)));
                }

                // Final check right before running
                let latest = {
                    let map = match seqs.lock() {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    map.get(&key).copied()
                };
                if latest != Some(seq) {
                    return;
                }
            }

            if let Some((tracker, token)) = &ownership
                && !tracker.is_current(token)
            {
                return;
            }

            task();
        });

        if self.pool_ref(pool).enqueue(wrapped) {
            SubmitOutcome::Queued
        } else {
            SubmitOutcome::Shutdown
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

    /// Gracefully drains and stops all worker pools.
    pub fn shutdown(&mut self) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        self.status.shutdown();
        self.dirty.shutdown();
        self.detail.shutdown();
        self.prefetch.shutdown();
        self.fetch.shutdown();
        self.auto_fetch.shutdown();
        self.write.shutdown();
        self.file_io.shutdown();
        self.scan.shutdown();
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
        let ran_values = Arc::new(Mutex::new(Vec::new()));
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
                    log.lock().unwrap().push(val);
                },
            );
        }

        runtime.shutdown();
        let executed = ran_values.lock().unwrap().clone();
        assert_eq!(executed, vec![3]);
    }
}
