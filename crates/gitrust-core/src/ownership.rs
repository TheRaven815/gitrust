//! Snapshot-validated async ownership (`Generation` / `OwnershipToken`) and worktree-scoped
//! commit draft storage ensuring stale in-flight tasks never overwrite active state or drafts.

use std::collections::HashMap;
use std::sync::{Mutex, RwLock};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::worktree::{PathRevision, WorktreeId};

/// Monotonically increasing generation counter bumped on every active repo, path, or branch switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Generation(pub u64);

impl Generation {
    pub const ZERO: Self = Self(0);

    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// Immutable ownership proof minted when scheduling a background task for the active view.
///
/// Before committing a task's output into UI/session state, the caller validates this token
/// against [`OwnershipTracker`]; stale tokens are silently discarded without mutating state.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OwnershipToken {
    pub worktree_id: WorktreeId,
    pub path_revision: PathRevision,
    pub branch_hint: Option<String>,
    pub generation: Generation,
}

#[derive(Debug, Default)]
struct ActiveState {
    current: Option<OwnershipToken>,
    counter: u64,
}

/// Thread-safe tracker governing which repository/worktree generation currently owns the viewport.
#[derive(Debug, Default)]
pub struct OwnershipTracker {
    state: Mutex<ActiveState>,
}

impl OwnershipTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Activates a worktree/branch and returns a fresh [`OwnershipToken`] with an incremented
    /// [`Generation`]. All previously issued tokens immediately become stale.
    pub fn activate(
        &self,
        worktree_id: WorktreeId,
        path_revision: PathRevision,
        branch_hint: Option<String>,
    ) -> OwnershipToken {
        let mut guard = self.lock_state();
        guard.counter = guard.counter.saturating_add(1);
        let token = OwnershipToken {
            worktree_id,
            path_revision,
            branch_hint,
            generation: Generation(guard.counter),
        };
        guard.current = Some(token.clone());
        token
    }

    /// Bumps generation when the active worktree switches branches (e.g., after checkout).
    pub fn notify_branch_changed(&self, new_branch: Option<String>) -> Option<OwnershipToken> {
        let mut guard = self.lock_state();
        let current = guard.current.clone()?;
        if current.branch_hint == new_branch {
            return Some(current);
        }
        guard.counter = guard.counter.saturating_add(1);
        let updated = OwnershipToken {
            worktree_id: current.worktree_id,
            path_revision: current.path_revision,
            branch_hint: new_branch,
            generation: Generation(guard.counter),
        };
        guard.current = Some(updated.clone());
        Some(updated)
    }

    /// Bumps generation if the active worktree's path was repaired or moved on disk.
    pub fn notify_path_repaired(
        &self,
        worktree_id: WorktreeId,
        new_revision: PathRevision,
    ) -> Option<OwnershipToken> {
        let mut guard = self.lock_state();
        let current = guard.current.clone()?;
        if current.worktree_id != worktree_id || current.path_revision == new_revision {
            return Some(current);
        }
        guard.counter = guard.counter.saturating_add(1);
        let updated = OwnershipToken {
            worktree_id,
            path_revision: new_revision,
            branch_hint: current.branch_hint,
            generation: Generation(guard.counter),
        };
        guard.current = Some(updated.clone());
        Some(updated)
    }

    /// Clears the active worktree selection (invalidating all in-flight tasks).
    pub fn clear(&self) {
        let mut guard = self.lock_state();
        guard.counter = guard.counter.saturating_add(1);
        guard.current = None;
    }

    /// Returns the currently active [`OwnershipToken`], if any.
    pub fn current(&self) -> Option<OwnershipToken> {
        self.lock_state().current.clone()
    }

    /// Returns the latest generation number.
    pub fn current_generation(&self) -> Generation {
        Generation(self.lock_state().counter)
    }

    /// Returns `true` only if `token` still matches the active worktree, revision, and generation.
    pub fn is_current(&self, token: &OwnershipToken) -> bool {
        let guard = self.lock_state();
        guard.current.as_ref().is_some_and(|cur| {
            cur.generation == token.generation
                && cur.worktree_id == token.worktree_id
                && cur.path_revision == token.path_revision
        })
    }

    /// Validates `token`, returning [`CoreError::StaleOwnership`] if superseded.
    pub fn validate(&self, token: &OwnershipToken) -> CoreResult<()> {
        let guard = self.lock_state();
        if let Some(cur) = &guard.current
            && cur.generation == token.generation
            && cur.worktree_id == token.worktree_id
            && cur.path_revision == token.path_revision
        {
            return Ok(());
        }
        Err(CoreError::StaleOwnership {
            expected: guard.counter,
            actual: token.generation.0,
        })
    }

    /// Applies `apply_fn` only if `token` is still current; returns `Ok(true)` if applied or
    /// `Ok(false)` if safely skipped due to staleness.
    pub fn apply_if_current<F>(&self, token: &OwnershipToken, apply_fn: F) -> bool
    where
        F: FnOnce(),
    {
        if self.is_current(token) {
            apply_fn();
            true
        } else {
            false
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ActiveState> {
        match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

/// Per-worktree commit message draft preserved across repository switches.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct CommitDraft {
    pub summary: String,
    pub description: String,
    pub amend: bool,
    pub signoff: bool,
    pub no_verify: bool,
}

impl CommitDraft {
    pub fn is_empty(&self) -> bool {
        self.summary.trim().is_empty() && self.description.trim().is_empty()
    }
}

/// Thread-safe store isolating commit drafts by [`WorktreeId`].
#[derive(Debug, Default)]
pub struct CommitDraftStore {
    drafts: RwLock<HashMap<WorktreeId, CommitDraft>>,
}

impl CommitDraftStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, id: WorktreeId) -> CommitDraft {
        let guard = match self.drafts.read() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.get(&id).cloned().unwrap_or_default()
    }

    pub fn set(&self, id: WorktreeId, draft: CommitDraft) {
        let mut guard = match self.drafts.write() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if draft.is_empty() && !draft.amend && !draft.signoff && !draft.no_verify {
            guard.remove(&id);
        } else {
            guard.insert(id, draft);
        }
    }

    pub fn clear(&self, id: WorktreeId) {
        let mut guard = match self.drafts.write() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_repo_or_branch_invalidates_stale_tokens() {
        let tracker = OwnershipTracker::new();
        let t1 = tracker.activate(WorktreeId(1), PathRevision::INITIAL, Some("main".into()));
        assert!(tracker.is_current(&t1));

        // Branch change invalidates t1
        let t2 = tracker
            .notify_branch_changed(Some("feat/ui".into()))
            .expect("updated token");
        assert!(!tracker.is_current(&t1));
        assert!(tracker.is_current(&t2));
        assert!(tracker.validate(&t1).is_err());

        // Switching to another worktree invalidates t2
        let t3 = tracker.activate(WorktreeId(2), PathRevision::INITIAL, Some("main".into()));
        assert!(!tracker.is_current(&t2));
        assert!(tracker.is_current(&t3));

        // Repairing path on worktree 2 invalidates t3
        let t4 = tracker
            .notify_path_repaired(WorktreeId(2), PathRevision::INITIAL.next())
            .expect("repaired token");
        assert!(!tracker.is_current(&t3));
        assert!(tracker.is_current(&t4));
    }

    #[test]
    fn commit_drafts_remain_isolated_per_worktree() {
        let store = CommitDraftStore::new();
        store.set(
            WorktreeId(10),
            CommitDraft {
                summary: "feat: add core runtime".into(),
                description: "details".into(),
                ..CommitDraft::default()
            },
        );
        store.set(
            WorktreeId(20),
            CommitDraft {
                summary: "fix: windows path".into(),
                ..CommitDraft::default()
            },
        );

        assert_eq!(store.get(WorktreeId(10)).summary, "feat: add core runtime");
        assert_eq!(store.get(WorktreeId(20)).summary, "fix: windows path");
        store.clear(WorktreeId(10));
        assert!(store.get(WorktreeId(10)).is_empty());
        assert_eq!(store.get(WorktreeId(20)).summary, "fix: windows path");
    }
}
