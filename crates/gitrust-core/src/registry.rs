//! Embedded SQLite registry running on a single dedicated actor thread (`WAL`,
//! `synchronous=NORMAL`, `foreign_keys=ON`, `temp_store=MEMORY`, `STRICT` tables, schema
//! migrations, and lossless `BLOB` OS path encoding).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::error::{CoreError, CoreResult};
use crate::platform::strip_verbatim_prefix;
use crate::worktree::{PathRevision, SyncCounts, WorktreeId};

const MAX_FETCH_HISTORY_PER_WORKTREE: i64 = 200;

/// Current SQLite registry schema version.
pub const CURRENT_SCHEMA_VERSION: u32 = 2;

const PATH_TAG_UTF8: u8 = 0x01;
#[cfg(windows)]
const PATH_TAG_UTF16LE: u8 = 0x02;
#[cfg(unix)]
const PATH_TAG_UNIX_BYTES: u8 = 0x03;

/// Registered repository or linked worktree stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRecord {
    pub id: WorktreeId,
    pub path: PathBuf,
    pub common_dir: Option<PathBuf>,
    pub display_name: String,
    pub path_revision: PathRevision,
    pub is_missing: bool,
    pub last_opened_at: i64,
    pub created_at: i64,
    pub last_fetch_at: Option<i64>,
    pub cached_branch: Option<String>,
    pub cached_upstream: Option<String>,
    pub cached_counts: SyncCounts,
    pub cached_sync_at: Option<i64>,
}

/// User-defined repository group stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoGroup {
    pub id: i64,
    pub name: String,
    pub sort_order: i64,
    pub collapsed: bool,
    pub created_at: i64,
}

/// Nested repository relationship between a parent workspace repo and a child repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedRepoRecord {
    pub parent_worktree_id: WorktreeId,
    pub child_worktree_id: WorktreeId,
    pub relative_path: PathBuf,
    pub discovered_at: i64,
}

#[derive(Debug, Clone, Default)]
pub struct RegistryBoard {
    pub worktrees: Vec<WorktreeRecord>,
    pub groups: Vec<RepoGroup>,
    pub memberships: Vec<(i64, WorktreeId)>,
    pub nested: Vec<NestedRepoRecord>,
    pub collapsed_nested: Vec<WorktreeId>,
    pub ungrouped_order: Vec<WorktreeId>,
}

#[derive(Debug, Clone)]
pub enum BatchGroup {
    Existing(i64),
    Named(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemovalTarget {
    Unregister(WorktreeId),
    ClearGroup(i64),
    DeleteGroupWithRepos(i64),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemovalImpact {
    pub target: RemovalTarget,
    pub worktrees: Vec<(WorktreeId, PathRevision, String)>,
}

#[derive(Debug, Clone)]
pub struct UpstreamComparison {
    pub branch_ref: String,
    pub remote: String,
    pub merge_ref: String,
    pub tracking_ref: String,
    pub counts: SyncCounts,
    pub captured_at: i64,
}

enum RegistryOp {
    Board {
        reply: Sender<CoreResult<RegistryBoard>>,
    },
    RegisterBatch {
        entries: Vec<crate::repo_ops::DiscoveredRepo>,
        group: Option<BatchGroup>,
        parent: Option<WorktreeId>,
        reply: Sender<CoreResult<Vec<WorktreeRecord>>>,
    },
    MoveMember {
        id: WorktreeId,
        group: Option<i64>,
        before: Option<WorktreeId>,
        reply: Sender<CoreResult<()>>,
    },
    UpdateComparison {
        id: WorktreeId,
        revision: PathRevision,
        comparison: UpstreamComparison,
        reply: Sender<CoreResult<()>>,
    },
    ToggleNested {
        parent: WorktreeId,
        collapsed: bool,
        reply: Sender<CoreResult<()>>,
    },
    DetachNested {
        parent: WorktreeId,
        child: WorktreeId,
        reply: Sender<CoreResult<()>>,
    },
    RemoveWithImpact {
        target: RemovalTarget,
        expected: Option<RemovalImpact>,
        reply: Sender<CoreResult<RemovalImpact>>,
    },
    SchemaVersion {
        reply: Sender<CoreResult<u32>>,
    },
    RegisterWorktree {
        path: PathBuf,
        common_dir: Option<PathBuf>,
        display_name: String,
        reply: Sender<CoreResult<WorktreeRecord>>,
    },
    ListWorktrees {
        reply: Sender<CoreResult<Vec<WorktreeRecord>>>,
    },
    RepairWorktreePath {
        id: WorktreeId,
        new_path: PathBuf,
        new_common_dir: Option<PathBuf>,
        reply: Sender<CoreResult<WorktreeRecord>>,
    },
    MarkWorktreeMissing {
        id: WorktreeId,
        is_missing: bool,
        reply: Sender<CoreResult<()>>,
    },
    RemoveWorktree {
        id: WorktreeId,
        reply: Sender<CoreResult<()>>,
    },
    UpdateSyncCache {
        id: WorktreeId,
        revision: Option<PathRevision>,
        branch: Option<String>,
        upstream: Option<String>,
        counts: SyncCounts,
        captured_at_unix: i64,
        reply: Sender<CoreResult<()>>,
    },
    RecordFetch {
        id: WorktreeId,
        revision: Option<PathRevision>,
        started_at: i64,
        finished_at: i64,
        succeeded: bool,
        summary: Option<String>,
        reply: Sender<CoreResult<()>>,
    },
    CreateGroup {
        name: String,
        reply: Sender<CoreResult<RepoGroup>>,
    },
    RenameGroup {
        group_id: i64,
        new_name: String,
        reply: Sender<CoreResult<()>>,
    },
    DeleteGroup {
        group_id: i64,
        reply: Sender<CoreResult<()>>,
    },
    SetGroupCollapsed {
        group_id: i64,
        collapsed: bool,
        reply: Sender<CoreResult<()>>,
    },
    ReorderGroups {
        ordered_group_ids: Vec<i64>,
        reply: Sender<CoreResult<()>>,
    },
    ListGroups {
        reply: Sender<CoreResult<Vec<RepoGroup>>>,
    },
    AddWorktreeToGroup {
        group_id: i64,
        worktree_id: WorktreeId,
        reply: Sender<CoreResult<()>>,
    },
    RemoveWorktreeFromGroup {
        group_id: i64,
        worktree_id: WorktreeId,
        reply: Sender<CoreResult<()>>,
    },
    ReorderGroupWorktrees {
        group_id: i64,
        ordered_worktree_ids: Vec<WorktreeId>,
        reply: Sender<CoreResult<()>>,
    },
    ListGroupWorktrees {
        group_id: i64,
        reply: Sender<CoreResult<Vec<WorktreeId>>>,
    },
    ListAllGroupMemberships {
        reply: Sender<CoreResult<Vec<(i64, WorktreeId)>>>,
    },
    RecordNestedRepo {
        parent_id: WorktreeId,
        child_id: WorktreeId,
        relative_path: PathBuf,
        reply: Sender<CoreResult<()>>,
    },
    ListNestedRepos {
        parent_id: WorktreeId,
        reply: Sender<CoreResult<Vec<NestedRepoRecord>>>,
    },
    ListAllNestedRepos {
        reply: Sender<CoreResult<Vec<NestedRepoRecord>>>,
    },
    Shutdown,
}

struct RegistryActorOwner {
    tx: Sender<RegistryOp>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for RegistryActorOwner {
    fn drop(&mut self) {
        let _ = self.tx.send(RegistryOp::Shutdown);
        if let Ok(mut guard) = self.handle.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }
}

/// Thread-safe handle to the single-threaded SQLite registry actor.
///
/// Cloning this handle is cheap and all callers share the exact same dedicated SQLite thread,
/// eliminating WAL writer contention completely.
#[derive(Clone)]
pub struct RegistryHandle {
    inner: Arc<RegistryActorOwner>,
}

impl std::fmt::Debug for RegistryHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryHandle").finish_non_exhaustive()
    }
}

enum DbLocation {
    File(PathBuf),
    InMemory,
}

impl RegistryHandle {
    /// Opens or creates a persistent SQLite registry at `db_path` on a dedicated actor thread.
    pub fn open(db_path: impl Into<PathBuf>) -> CoreResult<Self> {
        let clean = strip_verbatim_prefix(&db_path.into());
        if let Some(parent) = clean.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| CoreError::io("creating registry parent directory", e))?;
        }
        Self::spawn_actor(DbLocation::File(clean))
    }

    /// Opens an in-memory SQLite registry on a dedicated actor thread (ideal for tests).
    pub fn open_in_memory() -> CoreResult<Self> {
        Self::spawn_actor(DbLocation::InMemory)
    }

    fn spawn_actor(location: DbLocation) -> CoreResult<Self> {
        let (tx, rx) = mpsc::channel::<RegistryOp>();
        let (init_tx, init_rx) = mpsc::channel::<CoreResult<()>>();

        let handle = thread::Builder::new()
            .name("gitrust-registry".to_string())
            .spawn(move || match open_and_migrate_connection(&location) {
                Ok(mut conn) => {
                    let _ = init_tx.send(Ok(()));
                    actor_loop(&mut conn, &rx);
                }
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                }
            })
            .map_err(|e| CoreError::io("spawning sqlite registry actor thread", e))?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                inner: Arc::new(RegistryActorOwner {
                    tx,
                    handle: Mutex::new(Some(handle)),
                }),
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err(CoreError::persistence(
                    "registry startup",
                    "actor thread exited unexpectedly during initialization",
                ))
            }
        }
    }

    pub fn schema_version(&self) -> CoreResult<u32> {
        self.call(|reply| RegistryOp::SchemaVersion { reply })
    }

    pub fn board(&self) -> CoreResult<RegistryBoard> {
        self.call(|reply| RegistryOp::Board { reply })
    }

    pub fn update_comparison(
        &self,
        target: &crate::worktree::WorktreeTarget,
        comparison: UpstreamComparison,
    ) -> CoreResult<()> {
        self.call(|reply| RegistryOp::UpdateComparison {
            id: target.id,
            revision: target.path_revision,
            comparison,
            reply,
        })
    }

    pub fn register_batch(
        &self,
        entries: Vec<crate::repo_ops::DiscoveredRepo>,
        group: Option<BatchGroup>,
        parent: Option<WorktreeId>,
    ) -> CoreResult<Vec<WorktreeRecord>> {
        self.call(|reply| RegistryOp::RegisterBatch {
            entries,
            group,
            parent,
            reply,
        })
    }

    pub fn move_member(
        &self,
        id: WorktreeId,
        group: Option<i64>,
        before: Option<WorktreeId>,
    ) -> CoreResult<()> {
        self.call(|reply| RegistryOp::MoveMember {
            id,
            group,
            before,
            reply,
        })
    }

    pub fn set_nested_collapsed(&self, parent: WorktreeId, collapsed: bool) -> CoreResult<()> {
        self.call(|reply| RegistryOp::ToggleNested {
            parent,
            collapsed,
            reply,
        })
    }

    pub fn detach_nested_repo(&self, parent: WorktreeId, child: WorktreeId) -> CoreResult<()> {
        self.call(|reply| RegistryOp::DetachNested {
            parent,
            child,
            reply,
        })
    }

    pub fn preview_removal(&self, target: RemovalTarget) -> CoreResult<RemovalImpact> {
        self.call(|reply| RegistryOp::RemoveWithImpact {
            target,
            expected: None,
            reply,
        })
    }

    pub fn apply_removal(&self, expected: RemovalImpact) -> CoreResult<RemovalImpact> {
        self.call(|reply| RegistryOp::RemoveWithImpact {
            target: expected.target,
            expected: Some(expected),
            reply,
        })
    }

    pub fn register_worktree(
        &self,
        path: impl Into<PathBuf>,
        common_dir: Option<PathBuf>,
        display_name: impl Into<String>,
    ) -> CoreResult<WorktreeRecord> {
        let clean_path = strip_verbatim_prefix(&path.into());
        let clean_common = common_dir.map(|p| strip_verbatim_prefix(&p));
        self.call(|reply| RegistryOp::RegisterWorktree {
            path: clean_path,
            common_dir: clean_common,
            display_name: display_name.into(),
            reply,
        })
    }

    pub fn list_worktrees(&self) -> CoreResult<Vec<WorktreeRecord>> {
        self.call(|reply| RegistryOp::ListWorktrees { reply })
    }

    pub fn repair_worktree_path(
        &self,
        id: WorktreeId,
        new_path: impl Into<PathBuf>,
        new_common_dir: Option<PathBuf>,
    ) -> CoreResult<WorktreeRecord> {
        let clean_path = strip_verbatim_prefix(&new_path.into());
        let clean_common = new_common_dir.map(|p| strip_verbatim_prefix(&p));
        self.call(|reply| RegistryOp::RepairWorktreePath {
            id,
            new_path: clean_path,
            new_common_dir: clean_common,
            reply,
        })
    }

    pub fn mark_worktree_missing(&self, id: WorktreeId, is_missing: bool) -> CoreResult<()> {
        self.call(|reply| RegistryOp::MarkWorktreeMissing {
            id,
            is_missing,
            reply,
        })
    }

    pub fn remove_worktree(&self, id: WorktreeId) -> CoreResult<()> {
        self.call(|reply| RegistryOp::RemoveWorktree { id, reply })
    }

    pub fn update_sync_cache(
        &self,
        id: WorktreeId,
        branch: Option<String>,
        upstream: Option<String>,
        counts: SyncCounts,
        captured_at_unix: i64,
    ) -> CoreResult<()> {
        self.call(|reply| RegistryOp::UpdateSyncCache {
            id,
            revision: None,
            branch,
            upstream,
            counts,
            captured_at_unix,
            reply,
        })
    }

    pub fn record_fetch(
        &self,
        id: WorktreeId,
        started_at: i64,
        finished_at: i64,
        succeeded: bool,
        summary: Option<String>,
    ) -> CoreResult<()> {
        self.call(|reply| RegistryOp::RecordFetch {
            id,
            revision: None,
            started_at,
            finished_at,
            succeeded,
            summary,
            reply,
        })
    }

    pub fn update_target_sync_cache(
        &self,
        target: &crate::worktree::WorktreeTarget,
        branch: Option<String>,
        upstream: Option<String>,
        counts: SyncCounts,
        captured_at_unix: i64,
    ) -> CoreResult<()> {
        self.call(|reply| RegistryOp::UpdateSyncCache {
            id: target.id,
            revision: Some(target.path_revision),
            branch,
            upstream,
            counts,
            captured_at_unix,
            reply,
        })
    }

    pub fn record_target_fetch(
        &self,
        target: &crate::worktree::WorktreeTarget,
        started_at: i64,
        finished_at: i64,
        succeeded: bool,
        summary: Option<String>,
    ) -> CoreResult<()> {
        self.call(|reply| RegistryOp::RecordFetch {
            id: target.id,
            revision: Some(target.path_revision),
            started_at,
            finished_at,
            succeeded,
            summary,
            reply,
        })
    }

    pub fn create_group(&self, name: impl Into<String>) -> CoreResult<RepoGroup> {
        self.call(|reply| RegistryOp::CreateGroup {
            name: name.into(),
            reply,
        })
    }

    pub fn rename_group(&self, group_id: i64, new_name: impl Into<String>) -> CoreResult<()> {
        self.call(|reply| RegistryOp::RenameGroup {
            group_id,
            new_name: new_name.into(),
            reply,
        })
    }

    pub fn delete_group(&self, group_id: i64) -> CoreResult<()> {
        self.call(|reply| RegistryOp::DeleteGroup { group_id, reply })
    }

    pub fn set_group_collapsed(&self, group_id: i64, collapsed: bool) -> CoreResult<()> {
        self.call(|reply| RegistryOp::SetGroupCollapsed {
            group_id,
            collapsed,
            reply,
        })
    }

    pub fn reorder_groups(&self, ordered_group_ids: Vec<i64>) -> CoreResult<()> {
        self.call(|reply| RegistryOp::ReorderGroups {
            ordered_group_ids,
            reply,
        })
    }

    pub fn list_groups(&self) -> CoreResult<Vec<RepoGroup>> {
        self.call(|reply| RegistryOp::ListGroups { reply })
    }

    pub fn add_worktree_to_group(&self, group_id: i64, worktree_id: WorktreeId) -> CoreResult<()> {
        self.call(|reply| RegistryOp::AddWorktreeToGroup {
            group_id,
            worktree_id,
            reply,
        })
    }

    pub fn remove_worktree_from_group(
        &self,
        group_id: i64,
        worktree_id: WorktreeId,
    ) -> CoreResult<()> {
        self.call(|reply| RegistryOp::RemoveWorktreeFromGroup {
            group_id,
            worktree_id,
            reply,
        })
    }

    pub fn reorder_group_worktrees(
        &self,
        group_id: i64,
        ordered_worktree_ids: Vec<WorktreeId>,
    ) -> CoreResult<()> {
        self.call(|reply| RegistryOp::ReorderGroupWorktrees {
            group_id,
            ordered_worktree_ids,
            reply,
        })
    }

    pub fn list_group_worktrees(&self, group_id: i64) -> CoreResult<Vec<WorktreeId>> {
        self.call(|reply| RegistryOp::ListGroupWorktrees { group_id, reply })
    }

    pub fn list_all_group_memberships(&self) -> CoreResult<Vec<(i64, WorktreeId)>> {
        self.call(|reply| RegistryOp::ListAllGroupMemberships { reply })
    }

    pub fn record_nested_repo(
        &self,
        parent_id: WorktreeId,
        child_id: WorktreeId,
        relative_path: impl Into<PathBuf>,
    ) -> CoreResult<()> {
        self.call(|reply| RegistryOp::RecordNestedRepo {
            parent_id,
            child_id,
            relative_path: relative_path.into(),
            reply,
        })
    }

    pub fn list_nested_repos(&self, parent_id: WorktreeId) -> CoreResult<Vec<NestedRepoRecord>> {
        self.call(|reply| RegistryOp::ListNestedRepos { parent_id, reply })
    }

    pub fn list_all_nested_repos(&self) -> CoreResult<Vec<NestedRepoRecord>> {
        self.call(|reply| RegistryOp::ListAllNestedRepos { reply })
    }

    fn call<T, F>(&self, make_op: F) -> CoreResult<T>
    where
        F: FnOnce(Sender<CoreResult<T>>) -> RegistryOp,
    {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.inner.tx.send(make_op(reply_tx)).map_err(|_| {
            CoreError::persistence("registry send", "registry actor channel is closed")
        })?;
        reply_rx.recv().map_err(|_| {
            CoreError::persistence("registry recv", "registry actor dropped reply channel")
        })?
    }
}

fn open_and_migrate_connection(location: &DbLocation) -> CoreResult<Connection> {
    let mut conn = match location {
        DbLocation::File(path) => Connection::open(path)
            .map_err(|e| CoreError::persistence("opening sqlite database", e.to_string()))?,
        DbLocation::InMemory => Connection::open_in_memory()
            .map_err(|e| CoreError::persistence("opening in-memory sqlite", e.to_string()))?,
    };

    conn.execute_batch(
        "
        PRAGMA busy_timeout = 5000;
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA foreign_keys = ON;
        PRAGMA temp_store = MEMORY;
        ",
    )
    .map_err(|e| CoreError::persistence("configuring sqlite pragmas", e.to_string()))?;

    run_migrations(&mut conn)?;
    Ok(conn)
}

fn run_migrations(conn: &mut Connection) -> CoreResult<()> {
    immediate(conn, |tx| {
        let current: u32 = tx
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|e| CoreError::persistence("reading user_version", e.to_string()))?;

        if current > CURRENT_SCHEMA_VERSION {
            return Err(CoreError::persistence(
                "schema version check",
                format!(
                    "database schema version {current} is newer than supported version {CURRENT_SCHEMA_VERSION}"
                ),
            ));
        }

        if current < 1 {
            apply_migration_v1(tx)?;
        }
        if current < 2 {
            tx.execute_batch(
            "CREATE UNIQUE INDEX idx_worktrees_revision ON worktrees (id, path_revision);
             CREATE INDEX idx_group_memberships_worktree ON group_memberships (worktree_id);
             CREATE INDEX idx_nested_repos_child ON nested_repos (child_worktree_id);
             CREATE TABLE comparisons (
                 worktree_id INTEGER NOT NULL, path_revision INTEGER NOT NULL,
                 branch_ref TEXT NOT NULL, remote TEXT NOT NULL, merge_ref TEXT NOT NULL,
                 tracking_ref TEXT NOT NULL, ahead INTEGER NOT NULL, behind INTEGER NOT NULL,
                 captured_at INTEGER NOT NULL,
                 PRIMARY KEY (worktree_id, path_revision, branch_ref, remote, merge_ref, tracking_ref),
                 FOREIGN KEY (worktree_id, path_revision) REFERENCES worktrees (id, path_revision)
                     ON DELETE CASCADE
             ) STRICT;
             CREATE TABLE dismissed_nested (
                 parent_worktree_id INTEGER NOT NULL REFERENCES worktrees(id) ON DELETE CASCADE,
                 relative_path_blob BLOB NOT NULL,
                 PRIMARY KEY (parent_worktree_id, relative_path_blob)
             ) STRICT;
             CREATE TABLE nested_preferences (
                 parent_worktree_id INTEGER PRIMARY KEY REFERENCES worktrees(id) ON DELETE CASCADE,
                 collapsed INTEGER NOT NULL DEFAULT 0
             ) STRICT;
             CREATE TABLE board_preferences (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;",
        ).map_err(|e| CoreError::persistence("applying schema migration v2", e.to_string()))?;
            record_migration(tx, 2)?;
        }
        Ok(())
    })
}

fn apply_migration_v1(conn: &Connection) -> CoreResult<()> {
    conn.execute_batch(
        "

        CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at INTEGER NOT NULL
        ) STRICT;

        CREATE TABLE IF NOT EXISTS worktrees (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            path_blob BLOB NOT NULL UNIQUE,
            common_dir_blob BLOB,
            display_name TEXT NOT NULL,
            path_revision INTEGER NOT NULL DEFAULT 1,
            is_missing INTEGER NOT NULL DEFAULT 0,
            last_opened_at INTEGER NOT NULL,
            created_at INTEGER NOT NULL,
            last_fetch_at INTEGER,
            cached_branch TEXT,
            cached_upstream TEXT,
            cached_ahead INTEGER NOT NULL DEFAULT 0,
            cached_behind INTEGER NOT NULL DEFAULT 0,
            cached_sync_at INTEGER
        ) STRICT;

        CREATE INDEX IF NOT EXISTS idx_worktrees_common_dir ON worktrees (common_dir_blob);
        CREATE INDEX IF NOT EXISTS idx_worktrees_last_opened ON worktrees (last_opened_at DESC);

        CREATE TABLE IF NOT EXISTS repo_groups (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL UNIQUE,
            sort_order INTEGER NOT NULL DEFAULT 0,
            collapsed INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL
        ) STRICT;

        CREATE TABLE IF NOT EXISTS group_memberships (
            group_id INTEGER NOT NULL REFERENCES repo_groups(id) ON DELETE CASCADE,
            worktree_id INTEGER NOT NULL REFERENCES worktrees(id) ON DELETE CASCADE,
            sort_order INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (group_id, worktree_id)
        ) STRICT;

        CREATE TABLE IF NOT EXISTS nested_repos (
            parent_worktree_id INTEGER NOT NULL REFERENCES worktrees(id) ON DELETE CASCADE,
            child_worktree_id INTEGER NOT NULL REFERENCES worktrees(id) ON DELETE CASCADE,
            relative_path_blob BLOB NOT NULL,
            discovered_at INTEGER NOT NULL,
            PRIMARY KEY (parent_worktree_id, child_worktree_id)
        ) STRICT;

        CREATE TABLE IF NOT EXISTS fetch_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            worktree_id INTEGER NOT NULL REFERENCES worktrees(id) ON DELETE CASCADE,
            started_at INTEGER NOT NULL,
            finished_at INTEGER NOT NULL,
            succeeded INTEGER NOT NULL,
            summary TEXT
        ) STRICT;

        CREATE INDEX IF NOT EXISTS idx_fetch_history_wt ON fetch_history (worktree_id, finished_at DESC);

        ",
    )
    .map_err(|e| CoreError::persistence("applying schema migration v1", e.to_string()))?;

    record_migration(conn, 1)
}

fn record_migration(conn: &Connection, version: u32) -> CoreResult<()> {
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
        params![version, unix_now()],
    )
    .map_err(|e| CoreError::persistence("recording migration", e.to_string()))?;

    conn.pragma_update(None, "user_version", version)
        .map_err(|e| CoreError::persistence("updating user_version", e.to_string()))?;

    Ok(())
}

fn immediate<T>(
    conn: &mut Connection,
    operation: impl FnOnce(&Connection) -> CoreResult<T>,
) -> CoreResult<T> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| CoreError::persistence("starting registry transaction", e.to_string()))?;
    let result = operation(&tx)?;
    tx.commit()
        .map_err(|e| CoreError::persistence("committing registry transaction", e.to_string()))?;
    Ok(result)
}

#[allow(clippy::too_many_lines)]
fn actor_loop(conn: &mut Connection, rx: &Receiver<RegistryOp>) {
    while let Ok(op) = rx.recv() {
        match op {
            RegistryOp::UpdateComparison {
                id,
                revision,
                comparison,
                reply,
            } => {
                let res = conn.execute(
                    "INSERT INTO comparisons (worktree_id, path_revision, branch_ref, remote, merge_ref, tracking_ref, ahead, behind, captured_at)
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9 WHERE EXISTS (SELECT 1 FROM worktrees WHERE id = ?1 AND path_revision = ?2)
                     ON CONFLICT(worktree_id, path_revision, branch_ref, remote, merge_ref, tracking_ref) DO UPDATE
                       SET ahead = excluded.ahead, behind = excluded.behind, captured_at = excluded.captured_at
                       WHERE comparisons.captured_at <= excluded.captured_at",
                    params![id.0, revision.0, comparison.branch_ref, comparison.remote, comparison.merge_ref, comparison.tracking_ref,
                        comparison.counts.ahead, comparison.counts.behind, comparison.captured_at],
                ).map(|_| ()).map_err(|err| CoreError::persistence("saving upstream comparison", err.to_string()));
                let _ = reply.send(res);
            }
            RegistryOp::RemoveWithImpact {
                target,
                expected,
                reply,
            } => {
                let result = immediate(conn, |tx| {
                    let actual = removal_impact(tx, target)?;
                    let Some(expected) = expected else {
                        return Ok(actual);
                    };
                    if expected != actual {
                        return Err(CoreError::invalid_input(
                            "the repository board changed; review the removal again",
                        ));
                    }
                    for (id, _, _) in &actual.worktrees {
                        handle_remove_worktree(tx, *id)?;
                    }
                    match target {
                        RemovalTarget::Unregister(_) => {}
                        RemovalTarget::ClearGroup(id) => {
                            tx.execute(
                                "DELETE FROM group_memberships WHERE group_id = ?1",
                                params![id],
                            )
                            .map_err(|err| {
                                CoreError::persistence("clearing group", err.to_string())
                            })?;
                        }
                        RemovalTarget::DeleteGroupWithRepos(id) => handle_delete_group(tx, id)?,
                    }
                    Ok(actual)
                });
                let _ = reply.send(result);
            }
            RegistryOp::ToggleNested {
                parent,
                collapsed,
                reply,
            } => {
                let result = conn.execute("INSERT INTO nested_preferences (parent_worktree_id, collapsed) VALUES (?1, ?2)
                    ON CONFLICT(parent_worktree_id) DO UPDATE SET collapsed = excluded.collapsed", params![parent.0, collapsed])
                    .map(|_| ()).map_err(|err| CoreError::persistence("saving nested preference", err.to_string()));
                let _ = reply.send(result);
            }
            RegistryOp::DetachNested {
                parent,
                child,
                reply,
            } => {
                let result = immediate(conn, |tx| {
                    tx.execute("INSERT OR IGNORE INTO dismissed_nested (parent_worktree_id, relative_path_blob)
                        SELECT parent_worktree_id, relative_path_blob FROM nested_repos WHERE parent_worktree_id = ?1 AND child_worktree_id = ?2", params![parent.0, child.0])
                        .and_then(|_| tx.execute("DELETE FROM nested_repos WHERE parent_worktree_id = ?1 AND child_worktree_id = ?2", params![parent.0, child.0]))
                        .map(|_| ()).map_err(|err| CoreError::persistence("detaching nested repository", err.to_string()))
                });
                let _ = reply.send(result);
            }
            RegistryOp::RegisterBatch {
                entries,
                group,
                parent,
                reply,
            } => {
                let result = immediate(conn, |tx| {
                    if entries.is_empty() {
                        return Ok(Vec::new());
                    }
                    let group_id = match group {
                        Some(BatchGroup::Existing(id)) => Some(id),
                        Some(BatchGroup::Named(name)) => {
                            let existing = tx
                                .query_row(
                                    "SELECT id FROM repo_groups WHERE name = ?1",
                                    params![name],
                                    |row| row.get(0),
                                )
                                .optional()
                                .map_err(|err| {
                                    CoreError::persistence(
                                        "looking up import group",
                                        err.to_string(),
                                    )
                                })?;
                            Some(match existing {
                                Some(id) => id,
                                None => handle_create_group(tx, &name)?.id,
                            })
                        }
                        None => None,
                    };
                    entries
                        .into_iter()
                        .map(|entry| {
                            let record = handle_register_worktree(
                                tx,
                                &entry.root,
                                Some(&entry.common_dir),
                                &entry.display_name,
                            )?;
                            if let Some(group) = group_id {
                                handle_add_worktree_to_group(tx, group, record.id)?;
                            }
                            if let Some(parent) = parent.filter(|parent| *parent != record.id) {
                                handle_record_nested_repo(
                                    tx,
                                    parent,
                                    record.id,
                                    &entry.relative_path,
                                )?;
                            }
                            Ok(record)
                        })
                        .collect()
                });
                let _ = reply.send(result);
            }
            RegistryOp::MoveMember {
                id,
                group,
                before,
                reply,
            } => {
                let result = immediate(conn, |tx| {
                    tx.execute(
                        "DELETE FROM group_memberships WHERE worktree_id = ?1",
                        params![id.0],
                    )
                    .map_err(|err| {
                        CoreError::persistence("moving group member", err.to_string())
                    })?;
                    if let Some(group) = group {
                        let mut members = handle_list_group_worktrees(tx, group)?;
                        let position = before
                            .and_then(|before| members.iter().position(|id| *id == before))
                            .unwrap_or(members.len());
                        members.insert(position, id);
                        handle_add_worktree_to_group(tx, group, id)?;
                        handle_reorder_group_worktrees(tx, group, &members)?;
                    } else {
                        let mut ids = load_ungrouped_order(tx)?;
                        let mut seen: HashSet<WorktreeId> = ids.iter().copied().collect();
                        for record in handle_list_worktrees(tx)? {
                            if seen.insert(record.id) {
                                ids.push(record.id);
                            }
                        }
                        ids.retain(|&value| value != id);
                        let index = before
                            .and_then(|before| ids.iter().position(|&value| value == before))
                            .unwrap_or(ids.len());
                        ids.insert(index, id);
                        let order = serde_json::to_string(&ids).map_err(|err| {
                            CoreError::persistence("serializing board order", err.to_string())
                        })?;
                        tx.execute("INSERT INTO board_preferences (key, value) VALUES ('ungrouped_order', ?1)
                            ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![order])
                            .map_err(|err| CoreError::persistence("saving board order", err.to_string()))?;
                    }
                    Ok(())
                });
                let _ = reply.send(result);
            }
            RegistryOp::Board { reply } => {
                let result = conn
                    .transaction()
                    .map_err(|e| CoreError::persistence("reading registry board", e.to_string()))
                    .and_then(|tx| {
                        Ok(RegistryBoard {
                            worktrees: handle_list_worktrees(&tx)?,
                            groups: handle_list_groups(&tx)?,
                            memberships: handle_list_all_group_memberships(&tx)?,
                            nested: handle_list_all_nested_repos(&tx)?,
                            collapsed_nested: load_collapsed_nested(&tx)?,
                            ungrouped_order: load_ungrouped_order(&tx)?,
                        })
                    });
                let _ = reply.send(result);
            }
            RegistryOp::SchemaVersion { reply } => {
                let res = conn
                    .pragma_query_value(None, "user_version", |row| row.get(0))
                    .map_err(|e| CoreError::persistence("querying user_version", e.to_string()));
                let _ = reply.send(res);
            }
            RegistryOp::RegisterWorktree {
                path,
                common_dir,
                display_name,
                reply,
            } => {
                let _ = reply.send(immediate(conn, |tx| {
                    handle_register_worktree(tx, &path, common_dir.as_deref(), &display_name)
                }));
            }
            RegistryOp::ListWorktrees { reply } => {
                let _ = reply.send(handle_list_worktrees(conn));
            }
            RegistryOp::RepairWorktreePath {
                id,
                new_path,
                new_common_dir,
                reply,
            } => {
                let _ = reply.send(immediate(conn, |tx| {
                    handle_repair_worktree_path(tx, id, &new_path, new_common_dir.as_deref())
                }));
            }
            RegistryOp::MarkWorktreeMissing {
                id,
                is_missing,
                reply,
            } => {
                let _ = reply.send(handle_mark_worktree_missing(conn, id, is_missing));
            }
            RegistryOp::RemoveWorktree { id, reply } => {
                let _ = reply.send(handle_remove_worktree(conn, id));
            }
            RegistryOp::UpdateSyncCache {
                id,
                revision,
                branch,
                upstream,
                counts,
                captured_at_unix,
                reply,
            } => {
                let _ = reply.send(handle_update_sync_cache(
                    conn,
                    id,
                    revision,
                    branch.as_deref(),
                    upstream.as_deref(),
                    counts,
                    captured_at_unix,
                ));
            }
            RegistryOp::RecordFetch {
                id,
                revision,
                started_at,
                finished_at,
                succeeded,
                summary,
                reply,
            } => {
                let _ = reply.send(immediate(conn, |tx| {
                    handle_record_fetch(
                        tx,
                        id,
                        revision,
                        started_at,
                        finished_at,
                        succeeded,
                        summary.as_deref(),
                    )
                }));
            }
            RegistryOp::CreateGroup { name, reply } => {
                let _ = reply.send(handle_create_group(conn, &name));
            }
            RegistryOp::RenameGroup {
                group_id,
                new_name,
                reply,
            } => {
                let _ = reply.send(handle_rename_group(conn, group_id, &new_name));
            }
            RegistryOp::DeleteGroup { group_id, reply } => {
                let _ = reply.send(handle_delete_group(conn, group_id));
            }
            RegistryOp::SetGroupCollapsed {
                group_id,
                collapsed,
                reply,
            } => {
                let _ = reply.send(handle_set_group_collapsed(conn, group_id, collapsed));
            }
            RegistryOp::ReorderGroups {
                ordered_group_ids,
                reply,
            } => {
                let _ = reply.send(immediate(conn, |tx| {
                    handle_reorder_groups(tx, &ordered_group_ids)
                }));
            }
            RegistryOp::ListGroups { reply } => {
                let _ = reply.send(handle_list_groups(conn));
            }
            RegistryOp::AddWorktreeToGroup {
                group_id,
                worktree_id,
                reply,
            } => {
                let _ = reply.send(handle_add_worktree_to_group(conn, group_id, worktree_id));
            }
            RegistryOp::RemoveWorktreeFromGroup {
                group_id,
                worktree_id,
                reply,
            } => {
                let _ = reply.send(handle_remove_worktree_from_group(
                    conn,
                    group_id,
                    worktree_id,
                ));
            }
            RegistryOp::ReorderGroupWorktrees {
                group_id,
                ordered_worktree_ids,
                reply,
            } => {
                let _ = reply.send(immediate(conn, |tx| {
                    handle_reorder_group_worktrees(tx, group_id, &ordered_worktree_ids)
                }));
            }
            RegistryOp::ListGroupWorktrees { group_id, reply } => {
                let _ = reply.send(handle_list_group_worktrees(conn, group_id));
            }
            RegistryOp::ListAllGroupMemberships { reply } => {
                let _ = reply.send(handle_list_all_group_memberships(conn));
            }
            RegistryOp::RecordNestedRepo {
                parent_id,
                child_id,
                relative_path,
                reply,
            } => {
                let _ = reply.send(handle_record_nested_repo(
                    conn,
                    parent_id,
                    child_id,
                    &relative_path,
                ));
            }
            RegistryOp::ListNestedRepos { parent_id, reply } => {
                let _ = reply.send(handle_list_nested_repos(conn, parent_id));
            }
            RegistryOp::ListAllNestedRepos { reply } => {
                let _ = reply.send(handle_list_all_nested_repos(conn));
            }
            RegistryOp::Shutdown => break,
        }
    }
}

fn removal_impact(conn: &Connection, target: RemovalTarget) -> CoreResult<RemovalImpact> {
    let (root, group) = match target {
        RemovalTarget::Unregister(id) => (Some(id.0), None),
        RemovalTarget::ClearGroup(id) | RemovalTarget::DeleteGroupWithRepos(id) => (None, Some(id)),
    };
    let load = || -> rusqlite::Result<_> {
        let mut statement = conn.prepare(
            "WITH RECURSIVE removal(id) AS (
                SELECT id FROM worktrees WHERE id = ?1
                UNION
                SELECT worktree_id FROM group_memberships AS member WHERE group_id = ?2
                    AND NOT EXISTS (SELECT 1 FROM group_memberships AS other
                        WHERE other.worktree_id = member.worktree_id AND other.group_id != ?2)
                UNION
                SELECT edge.child_worktree_id FROM nested_repos AS edge JOIN removal ON edge.parent_worktree_id = removal.id
                    WHERE NOT EXISTS (SELECT 1 FROM group_memberships AS member
                        WHERE member.worktree_id = edge.child_worktree_id AND (?2 IS NULL OR member.group_id != ?2))
                    AND NOT EXISTS (SELECT 1 FROM nested_repos AS other
                        WHERE other.child_worktree_id = edge.child_worktree_id AND other.parent_worktree_id != edge.parent_worktree_id)
             )
             SELECT worktrees.id, worktrees.path_revision, worktrees.display_name FROM worktrees JOIN removal USING(id) ORDER BY worktrees.id",
        )?;
        statement
            .query_map(params![root, group], |row| {
                Ok((
                    WorktreeId(row.get(0)?),
                    PathRevision(row.get(1)?),
                    row.get(2)?,
                ))
            })?
            .collect()
    };
    let worktrees = load()
        .map_err(|err| CoreError::persistence("previewing registry removal", err.to_string()))?;
    Ok(RemovalImpact { target, worktrees })
}

fn handle_mark_worktree_missing(
    conn: &Connection,
    id: WorktreeId,
    is_missing: bool,
) -> CoreResult<()> {
    conn.execute(
        "UPDATE worktrees SET is_missing = ?1 WHERE id = ?2",
        params![i64::from(is_missing), id.0],
    )
    .map(|_| ())
    .map_err(|e| CoreError::persistence("marking worktree missing", e.to_string()))
}

fn handle_remove_worktree(conn: &Connection, id: WorktreeId) -> CoreResult<()> {
    conn.execute("DELETE FROM worktrees WHERE id = ?1", params![id.0])
        .map(|_| ())
        .map_err(|e| CoreError::persistence("removing worktree", e.to_string()))
}

fn handle_update_sync_cache(
    conn: &Connection,
    id: WorktreeId,
    revision: Option<PathRevision>,
    branch: Option<&str>,
    upstream: Option<&str>,
    counts: SyncCounts,
    captured_at_unix: i64,
) -> CoreResult<()> {
    conn.execute(
        "UPDATE worktrees
         SET cached_branch = ?1,
             cached_upstream = ?2,
             cached_ahead = ?3,
             cached_behind = ?4,
             cached_sync_at = ?5
         WHERE id = ?6 AND (?7 IS NULL OR path_revision = ?7)
           AND (cached_sync_at IS NULL OR cached_sync_at <= ?5)",
        params![
            branch,
            upstream,
            i64::from(counts.ahead),
            i64::from(counts.behind),
            captured_at_unix,
            id.0,
            revision.map(|rev| rev.0)
        ],
    )
    .map(|_| ())
    .map_err(|e| CoreError::persistence("updating sync cache", e.to_string()))
}

fn handle_add_worktree_to_group(
    conn: &Connection,
    group_id: i64,
    worktree_id: WorktreeId,
) -> CoreResult<()> {
    conn.execute(
        "INSERT OR IGNORE INTO group_memberships (group_id, worktree_id, sort_order)
         VALUES (?1, ?2, (SELECT COALESCE(MAX(sort_order) + 1, 0) FROM group_memberships WHERE group_id = ?1))",
        params![group_id, worktree_id.0],
    )
    .map(|_| ())
    .map_err(|e| CoreError::persistence("adding worktree to group", e.to_string()))
}

fn handle_record_nested_repo(
    conn: &Connection,
    parent_id: WorktreeId,
    child_id: WorktreeId,
    relative_path: &Path,
) -> CoreResult<()> {
    let rel_blob = encode_os_path(relative_path);
    let now = unix_now();
    conn.execute(
        "INSERT INTO nested_repos (parent_worktree_id, child_worktree_id, relative_path_blob, discovered_at)
         SELECT ?1, ?2, ?3, ?4 WHERE NOT EXISTS (SELECT 1 FROM dismissed_nested WHERE parent_worktree_id = ?1 AND relative_path_blob = ?3)
         ON CONFLICT(parent_worktree_id, child_worktree_id)
         DO UPDATE SET relative_path_blob = excluded.relative_path_blob, discovered_at = excluded.discovered_at",
        params![parent_id.0, child_id.0, rel_blob, now],
    )
    .map(|_| ())
    .map_err(|e| CoreError::persistence("recording nested repo", e.to_string()))
}

fn handle_register_worktree(
    conn: &Connection,
    path: &Path,
    common_dir: Option<&Path>,
    display_name: &str,
) -> CoreResult<WorktreeRecord> {
    let now = unix_now();
    let path_blob = encode_os_path(path);
    let common_blob = common_dir.map(encode_os_path);

    let existing_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM worktrees WHERE path_blob = ?1",
            params![&path_blob],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| CoreError::persistence("looking up worktree by path", e.to_string()))?;

    let id = if let Some(id) = existing_id {
        conn.execute(
            "UPDATE worktrees
             SET common_dir_blob = COALESCE(?1, common_dir_blob),
                 display_name = ?2,
                 is_missing = 0,
                 last_opened_at = ?3
             WHERE id = ?4",
            params![common_blob, display_name, now, id],
        )
        .map_err(|e| CoreError::persistence("updating existing worktree", e.to_string()))?;
        id
    } else {
        conn.execute(
            "INSERT INTO worktrees (path_blob, common_dir_blob, display_name, path_revision, is_missing, last_opened_at, created_at)
             VALUES (?1, ?2, ?3, 1, 0, ?4, ?4)",
            params![&path_blob, common_blob, display_name, now],
        )
        .map_err(|e| CoreError::persistence("inserting worktree", e.to_string()))?;
        conn.last_insert_rowid()
    };

    load_worktree_by_id(conn, WorktreeId(id))
}

fn handle_repair_worktree_path(
    conn: &Connection,
    id: WorktreeId,
    new_path: &Path,
    new_common_dir: Option<&Path>,
) -> CoreResult<WorktreeRecord> {
    let path_blob = encode_os_path(new_path);
    let common_blob = new_common_dir.map(encode_os_path);
    conn.execute(
        "DELETE FROM comparisons WHERE worktree_id = ?1",
        params![id.0],
    )
    .map_err(|e| CoreError::persistence("clearing stale worktree comparisons", e.to_string()))?;

    let updated = conn
        .execute(
            "UPDATE worktrees
             SET path_blob = ?1,
                  common_dir_blob = ?2,
                  path_revision = path_revision + 1,
                  last_fetch_at = NULL,
                  cached_branch = NULL,
                  cached_upstream = NULL,
                  cached_ahead = 0,
                  cached_behind = 0,
                  cached_sync_at = NULL,
                 is_missing = 0
             WHERE id = ?3",
            params![path_blob, common_blob, id.0],
        )
        .map_err(|e| CoreError::persistence("repairing worktree path", e.to_string()))?;

    if updated == 0 {
        return Err(CoreError::persistence(
            "repairing worktree path",
            format!("worktree {id} does not exist"),
        ));
    }

    load_worktree_by_id(conn, id)
}

fn handle_record_fetch(
    conn: &Connection,
    id: WorktreeId,
    revision: Option<PathRevision>,
    started_at: i64,
    finished_at: i64,
    succeeded: bool,
    summary: Option<&str>,
) -> CoreResult<()> {
    if let Some(revision) = revision {
        let current: Option<u64> = conn
            .query_row(
                "SELECT path_revision FROM worktrees WHERE id = ?1",
                params![id.0],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| {
                CoreError::persistence("checking fetch path revision", err.to_string())
            })?;
        if current != Some(revision.0) {
            return Ok(());
        }
    }
    let mut insert_stmt = conn
        .prepare_cached(
            "INSERT INTO fetch_history (worktree_id, started_at, finished_at, succeeded, summary)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .map_err(|e| CoreError::persistence("preparing fetch history insert", e.to_string()))?;
    insert_stmt
        .execute(params![
            id.0,
            started_at,
            finished_at,
            i64::from(succeeded),
            summary
        ])
        .map_err(|e| CoreError::persistence("inserting fetch history", e.to_string()))?;

    let mut prune_stmt = conn
        .prepare_cached(
            "DELETE FROM fetch_history
             WHERE worktree_id = ?1
               AND id NOT IN (
                   SELECT id FROM fetch_history
                   WHERE worktree_id = ?1
                   ORDER BY finished_at DESC, id DESC
                   LIMIT ?2
               )",
        )
        .map_err(|e| CoreError::persistence("preparing fetch history prune", e.to_string()))?;
    prune_stmt
        .execute(params![id.0, MAX_FETCH_HISTORY_PER_WORKTREE])
        .map_err(|e| CoreError::persistence("pruning fetch history", e.to_string()))?;

    if succeeded {
        let mut update_stmt = conn
            .prepare_cached(
                "UPDATE worktrees SET last_fetch_at = ?1 WHERE id = ?2 AND (last_fetch_at IS NULL OR last_fetch_at <= ?1)",
            )
            .map_err(|e| CoreError::persistence("preparing last_fetch_at update", e.to_string()))?;
        update_stmt
            .execute(params![finished_at, id.0])
            .map_err(|e| CoreError::persistence("updating last_fetch_at", e.to_string()))?;
    }
    Ok(())
}

fn handle_list_worktrees(conn: &Connection) -> CoreResult<Vec<WorktreeRecord>> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT id, path_blob, common_dir_blob, display_name, path_revision, is_missing,
                    last_opened_at, created_at, last_fetch_at, cached_branch, cached_upstream,
                    cached_ahead, cached_behind, cached_sync_at
             FROM worktrees
             ORDER BY last_opened_at DESC, id ASC",
        )
        .map_err(|e| CoreError::persistence("preparing worktree list", e.to_string()))?;

    let rows = stmt
        .query_map([], map_worktree_row)
        .map_err(|e| CoreError::persistence("querying worktrees", e.to_string()))?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| CoreError::persistence("decoding worktree row", e.to_string()))?);
    }
    Ok(out)
}

fn load_worktree_by_id(conn: &Connection, id: WorktreeId) -> CoreResult<WorktreeRecord> {
    conn.query_row(
        "SELECT id, path_blob, common_dir_blob, display_name, path_revision, is_missing,
                last_opened_at, created_at, last_fetch_at, cached_branch, cached_upstream,
                cached_ahead, cached_behind, cached_sync_at
         FROM worktrees
         WHERE id = ?1",
        params![id.0],
        map_worktree_row,
    )
    .map_err(|e| CoreError::persistence("loading worktree by id", e.to_string()))
}

fn map_worktree_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorktreeRecord> {
    let id: i64 = row.get(0)?;
    let path_blob: Vec<u8> = row.get(1)?;
    let common_blob: Option<Vec<u8>> = row.get(2)?;
    let display_name: String = row.get(3)?;
    let path_revision: i64 = row.get(4)?;
    let is_missing: i64 = row.get(5)?;
    let last_opened_at: i64 = row.get(6)?;
    let created_at: i64 = row.get(7)?;
    let last_fetch_at: Option<i64> = row.get(8)?;
    let cached_branch: Option<String> = row.get(9)?;
    let cached_upstream: Option<String> = row.get(10)?;
    let cached_ahead: i64 = row.get(11)?;
    let cached_behind: i64 = row.get(12)?;
    let cached_sync_at: Option<i64> = row.get(13)?;

    let path = decode_path_column(&path_blob, 1)?;
    let common_dir = common_blob.map(|b| decode_path_column(&b, 2)).transpose()?;

    Ok(WorktreeRecord {
        id: WorktreeId(id),
        path,
        common_dir,
        display_name,
        path_revision: PathRevision(path_revision.max(1) as u64),
        is_missing: is_missing != 0,
        last_opened_at,
        created_at,
        last_fetch_at,
        cached_branch,
        cached_upstream,
        cached_counts: SyncCounts {
            ahead: cached_ahead.max(0) as u32,
            behind: cached_behind.max(0) as u32,
        },
        cached_sync_at,
    })
}

fn handle_create_group(conn: &Connection, name: &str) -> CoreResult<RepoGroup> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(CoreError::invalid_input("group name cannot be empty"));
    }
    let now = unix_now();
    conn.execute(
        "INSERT INTO repo_groups (name, sort_order, collapsed, created_at)
         VALUES (?1, (SELECT COALESCE(MAX(sort_order) + 1, 0) FROM repo_groups), 0, ?2)",
        params![trimmed, now],
    )
    .map_err(|e| CoreError::persistence("creating repo group", e.to_string()))?;

    let id = conn.last_insert_rowid();
    conn.query_row(
        "SELECT id, name, sort_order, collapsed, created_at FROM repo_groups WHERE id = ?1",
        params![id],
        |row| {
            Ok(RepoGroup {
                id: row.get(0)?,
                name: row.get(1)?,
                sort_order: row.get(2)?,
                collapsed: row.get::<_, i64>(3)? != 0,
                created_at: row.get(4)?,
            })
        },
    )
    .map_err(|e| CoreError::persistence("loading created group", e.to_string()))
}

fn handle_list_groups(conn: &Connection) -> CoreResult<Vec<RepoGroup>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, name, sort_order, collapsed, created_at
             FROM repo_groups
             ORDER BY sort_order ASC, id ASC",
        )
        .map_err(|e| CoreError::persistence("preparing group list", e.to_string()))?;

    let rows = stmt
        .query_map([], |row| {
            Ok(RepoGroup {
                id: row.get(0)?,
                name: row.get(1)?,
                sort_order: row.get(2)?,
                collapsed: row.get::<_, i64>(3)? != 0,
                created_at: row.get(4)?,
            })
        })
        .map_err(|e| CoreError::persistence("querying groups", e.to_string()))?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| CoreError::persistence("decoding group row", e.to_string()))?);
    }
    Ok(out)
}

fn handle_list_group_worktrees(conn: &Connection, group_id: i64) -> CoreResult<Vec<WorktreeId>> {
    let mut stmt = conn
        .prepare(
            "SELECT worktree_id
             FROM group_memberships
             WHERE group_id = ?1
             ORDER BY sort_order ASC",
        )
        .map_err(|e| CoreError::persistence("preparing group memberships", e.to_string()))?;

    let rows = stmt
        .query_map(params![group_id], |row| Ok(WorktreeId(row.get(0)?)))
        .map_err(|e| CoreError::persistence("querying group memberships", e.to_string()))?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| CoreError::persistence("decoding membership", e.to_string()))?);
    }
    Ok(out)
}

fn handle_list_nested_repos(
    conn: &Connection,
    parent_id: WorktreeId,
) -> CoreResult<Vec<NestedRepoRecord>> {
    let mut stmt = conn
        .prepare(
            "SELECT parent_worktree_id, child_worktree_id, relative_path_blob, discovered_at
             FROM nested_repos
             WHERE parent_worktree_id = ?1
             ORDER BY discovered_at ASC",
        )
        .map_err(|e| CoreError::persistence("preparing nested repos", e.to_string()))?;

    let rows = stmt
        .query_map(params![parent_id.0], |row| {
            let parent: i64 = row.get(0)?;
            let child: i64 = row.get(1)?;
            let rel_blob: Vec<u8> = row.get(2)?;
            let discovered_at: i64 = row.get(3)?;
            Ok(NestedRepoRecord {
                parent_worktree_id: WorktreeId(parent),
                child_worktree_id: WorktreeId(child),
                relative_path: decode_path_column(&rel_blob, 2)?,
                discovered_at,
            })
        })
        .map_err(|e| CoreError::persistence("querying nested repos", e.to_string()))?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| CoreError::persistence("decoding nested repo", e.to_string()))?);
    }
    Ok(out)
}

fn handle_rename_group(conn: &Connection, group_id: i64, new_name: &str) -> CoreResult<()> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err(CoreError::invalid_input("group name cannot be empty"));
    }
    conn.execute(
        "UPDATE repo_groups SET name = ?1 WHERE id = ?2",
        params![trimmed, group_id],
    )
    .map(|_| ())
    .map_err(|e| CoreError::persistence("renaming repo group", e.to_string()))
}

fn handle_delete_group(conn: &Connection, group_id: i64) -> CoreResult<()> {
    conn.execute("DELETE FROM repo_groups WHERE id = ?1", params![group_id])
        .map(|_| ())
        .map_err(|e| CoreError::persistence("deleting repo group", e.to_string()))
}

fn handle_set_group_collapsed(conn: &Connection, group_id: i64, collapsed: bool) -> CoreResult<()> {
    conn.execute(
        "UPDATE repo_groups SET collapsed = ?1 WHERE id = ?2",
        params![i64::from(collapsed), group_id],
    )
    .map(|_| ())
    .map_err(|e| CoreError::persistence("updating group collapsed state", e.to_string()))
}

fn handle_reorder_groups(conn: &Connection, ordered_group_ids: &[i64]) -> CoreResult<()> {
    let mut stmt = conn
        .prepare_cached("UPDATE repo_groups SET sort_order = ?1 WHERE id = ?2")
        .map_err(|e| CoreError::persistence("preparing group reorder", e.to_string()))?;
    for (idx, group_id) in ordered_group_ids.iter().enumerate() {
        stmt.execute(params![idx as i64, group_id])
            .map_err(|e| CoreError::persistence("reordering repo groups", e.to_string()))?;
    }
    Ok(())
}

fn handle_remove_worktree_from_group(
    conn: &Connection,
    group_id: i64,
    worktree_id: WorktreeId,
) -> CoreResult<()> {
    conn.execute(
        "DELETE FROM group_memberships WHERE group_id = ?1 AND worktree_id = ?2",
        params![group_id, worktree_id.0],
    )
    .map(|_| ())
    .map_err(|e| CoreError::persistence("removing worktree from group", e.to_string()))
}

fn handle_reorder_group_worktrees(
    conn: &Connection,
    group_id: i64,
    ordered_worktree_ids: &[WorktreeId],
) -> CoreResult<()> {
    let mut stmt = conn
        .prepare_cached(
            "UPDATE group_memberships SET sort_order = ?1 WHERE group_id = ?2 AND worktree_id = ?3",
        )
        .map_err(|e| CoreError::persistence("preparing group worktrees reorder", e.to_string()))?;
    for (idx, wt_id) in ordered_worktree_ids.iter().enumerate() {
        stmt.execute(params![idx as i64, group_id, wt_id.0])
            .map_err(|e| CoreError::persistence("reordering group worktrees", e.to_string()))?;
    }
    Ok(())
}

fn handle_list_all_group_memberships(conn: &Connection) -> CoreResult<Vec<(i64, WorktreeId)>> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT group_id, worktree_id
             FROM group_memberships
             ORDER BY group_id ASC, sort_order ASC, worktree_id ASC",
        )
        .map_err(|e| CoreError::persistence("preparing all group memberships", e.to_string()))?;

    let rows = stmt
        .query_map([], |row| Ok((row.get(0)?, WorktreeId(row.get(1)?))))
        .map_err(|e| CoreError::persistence("querying all group memberships", e.to_string()))?;

    let mut out = Vec::new();
    for row in rows {
        out.push(
            row.map_err(|e| CoreError::persistence("decoding group membership", e.to_string()))?,
        );
    }
    Ok(out)
}

fn handle_list_all_nested_repos(conn: &Connection) -> CoreResult<Vec<NestedRepoRecord>> {
    let mut stmt = conn
        .prepare(
            "SELECT parent_worktree_id, child_worktree_id, relative_path_blob, discovered_at
             FROM nested_repos
             ORDER BY parent_worktree_id ASC, discovered_at ASC",
        )
        .map_err(|e| CoreError::persistence("preparing all nested repos", e.to_string()))?;

    let rows = stmt
        .query_map([], |row| {
            let parent: i64 = row.get(0)?;
            let child: i64 = row.get(1)?;
            let rel_blob: Vec<u8> = row.get(2)?;
            let discovered_at: i64 = row.get(3)?;
            Ok(NestedRepoRecord {
                parent_worktree_id: WorktreeId(parent),
                child_worktree_id: WorktreeId(child),
                relative_path: decode_path_column(&rel_blob, 2)?,
                discovered_at,
            })
        })
        .map_err(|e| CoreError::persistence("querying all nested repos", e.to_string()))?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| CoreError::persistence("decoding nested repo", e.to_string()))?);
    }
    Ok(out)
}

/// Encodes an OS [`Path`] losslessly into a tagged SQLite `BLOB`.
pub fn encode_os_path(path: &Path) -> Vec<u8> {
    if let Some(utf8) = path.to_str() {
        let mut out = Vec::with_capacity(1 + utf8.len());
        out.push(PATH_TAG_UTF8);
        out.extend_from_slice(utf8.as_bytes());
        return out;
    }

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let units: Vec<u16> = path.as_os_str().encode_wide().collect();
        let mut out = Vec::with_capacity(1 + units.len() * 2);
        out.push(PATH_TAG_UTF16LE);
        for u in units {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let raw = path.as_os_str().as_bytes();
        let mut out = Vec::with_capacity(1 + raw.len());
        out.push(PATH_TAG_UNIX_BYTES);
        out.extend_from_slice(raw);
        out
    }
}

/// Decodes a tagged SQLite `BLOB` back into a lossless [`PathBuf`].
pub fn decode_os_path(blob: &[u8]) -> Option<PathBuf> {
    let (&tag, payload) = blob.split_first()?;
    match tag {
        PATH_TAG_UTF8 => std::str::from_utf8(payload).ok().map(PathBuf::from),
        #[cfg(windows)]
        PATH_TAG_UTF16LE if payload.len() % 2 == 0 => {
            use std::ffi::OsString;
            use std::os::windows::ffi::OsStringExt;
            let units: Vec<u16> = payload
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Some(PathBuf::from(OsString::from_wide(&units)))
        }
        #[cfg(unix)]
        PATH_TAG_UNIX_BYTES => {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            Some(PathBuf::from(OsStr::from_bytes(payload)))
        }
        _ => None,
    }
}

fn load_collapsed_nested(conn: &Connection) -> CoreResult<Vec<WorktreeId>> {
    let load = || -> rusqlite::Result<_> {
        let mut query =
            conn.prepare("SELECT parent_worktree_id FROM nested_preferences WHERE collapsed != 0")?;
        query
            .query_map([], |row| Ok(WorktreeId(row.get(0)?)))?
            .collect()
    };
    load().map_err(|err| CoreError::persistence("reading nested preferences", err.to_string()))
}

fn load_ungrouped_order(conn: &Connection) -> CoreResult<Vec<WorktreeId>> {
    let order: Option<String> = conn
        .query_row(
            "SELECT value FROM board_preferences WHERE key = 'ungrouped_order'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|err| CoreError::persistence("reading board order", err.to_string()))?;
    order.map_or_else(
        || Ok(Vec::new()),
        |value| {
            serde_json::from_str(&value)
                .map_err(|err| CoreError::persistence("decoding board order", err.to_string()))
        },
    )
}

fn decode_path_column(blob: &[u8], column: usize) -> rusqlite::Result<PathBuf> {
    decode_os_path(blob)
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                column,
                rusqlite::types::Type::Blob,
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid registry path encoding",
                )
                .into(),
            )
        })
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_rows_survive_migration_and_old_background_results_are_ignored() {
        let mut db = Connection::open_in_memory().unwrap();
        apply_migration_v1(&db).unwrap();
        let entry = handle_register_worktree(&db, Path::new("old-repo"), None, "repo").unwrap();
        run_migrations(&mut db).unwrap();
        run_migrations(&mut db).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            2
        );
        assert_eq!(load_worktree_by_id(&db, entry.id).unwrap(), entry);

        let registry = RegistryHandle::open_in_memory().unwrap();
        let entry = registry
            .register_worktree("old-repo", None, "repo")
            .unwrap();
        let target =
            crate::worktree::WorktreeTarget::new(entry.id, &entry.path, entry.path_revision, None);
        registry
            .repair_worktree_path(entry.id, "new-repo", None)
            .unwrap();
        registry
            .update_target_sync_cache(
                &target,
                Some("old".into()),
                None,
                SyncCounts {
                    ahead: 3,
                    behind: 2,
                },
                10,
            )
            .unwrap();
        registry
            .record_target_fetch(&target, 1, 10, true, None)
            .unwrap();
        let board = registry.board().unwrap();
        assert_eq!(board.worktrees[0].path, Path::new("new-repo"));
        assert_eq!(board.worktrees[0].cached_counts, SyncCounts::default());
        assert!(board.worktrees[0].last_fetch_at.is_none());
    }

    #[test]
    fn registry_crud_groups_nested_and_path_repair() {
        let reg = RegistryHandle::open_in_memory().expect("open in-memory registry");
        assert_eq!(
            reg.schema_version().expect("schema version"),
            CURRENT_SCHEMA_VERSION
        );

        let wt1 = reg
            .register_worktree(
                r"C:\dev\gitrust",
                Some(PathBuf::from(r"C:\dev\gitrust\.git")),
                "gitrust",
            )
            .expect("register wt1");
        assert_eq!(wt1.path_revision, PathRevision::INITIAL);

        // Repair path must preserve WorktreeId and increment path_revision.
        let repaired = reg
            .repair_worktree_path(
                wt1.id,
                r"D:\workspace\gitrust",
                Some(PathBuf::from(r"D:\workspace\gitrust\.git")),
            )
            .expect("repair path");
        assert_eq!(repaired.id, wt1.id);
        assert_eq!(repaired.path, PathBuf::from(r"D:\workspace\gitrust"));
        assert_eq!(repaired.path_revision, PathRevision(2));

        // Update sync cache & record fetch.
        reg.update_sync_cache(
            wt1.id,
            Some("main".into()),
            Some("origin/main".into()),
            SyncCounts {
                ahead: 2,
                behind: 1,
            },
            1_700_000_000,
        )
        .expect("update sync cache");
        reg.record_fetch(
            wt1.id,
            1_700_000_010,
            1_700_000_012,
            true,
            Some("ok".into()),
        )
        .expect("record fetch");

        let wt2 = reg
            .register_worktree(
                r"D:\workspace\gitrust\vendor\sub",
                Some(PathBuf::from(r"D:\workspace\gitrust\vendor\sub\.git")),
                "sub",
            )
            .expect("register wt2");

        // Groups & nested repos
        let group = reg.create_group("Work").expect("create group");
        reg.add_worktree_to_group(group.id, wt1.id)
            .expect("add wt1 to group");
        assert_eq!(
            reg.list_group_worktrees(group.id).expect("group worktrees"),
            vec![wt1.id]
        );

        reg.record_nested_repo(wt1.id, wt2.id, PathBuf::from("vendor/sub"))
            .expect("record nested repo");
        let nested = reg.list_nested_repos(wt1.id).expect("list nested");
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].child_worktree_id, wt2.id);

        let all = reg.list_worktrees().expect("list worktrees");
        let refreshed = all.iter().find(|r| r.id == wt1.id).expect("wt1 present");
        assert_eq!(refreshed.cached_branch.as_deref(), Some("main"));
        assert_eq!(refreshed.cached_counts.ahead, 2);
        assert_eq!(refreshed.cached_counts.behind, 1);
        assert_eq!(refreshed.last_fetch_at, Some(1_700_000_012));
    }

    #[test]
    fn encodes_and_decodes_unicode_and_special_paths_losslessly() {
        let p = PathBuf::from(r"C:\Kullanıcılar\dev\Projeler\Türkçe & Test");
        let encoded = encode_os_path(&p);
        let decoded = decode_os_path(&encoded).expect("decode utf8 path");
        assert_eq!(decoded, p);
    }
}
