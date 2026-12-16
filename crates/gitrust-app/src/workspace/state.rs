//! Modular domain-specific UI state sub-structs owned by [`super::CockpitWorkspace`].
//!
//! Splitting the cockpit's 140+ flat fields into focused sub-structs (`SidebarUi`, `ChangesUi`,
//! `HistoryUi`, `EditorUi`, `WorktreesUi`, `UpdaterUi`) clarifies ownership boundaries and keeps
//! panel updates localized without cross-domain state coupling.

#[cfg(feature = "gui")]
use std::collections::{BTreeSet, HashMap};
#[cfg(feature = "gui")]
use std::path::PathBuf;
#[cfg(feature = "gui")]
use std::sync::Arc;

#[cfg(feature = "gui")]
use gpui::Entity;

#[cfg(feature = "gui")]
use gitrust_core::{
    CancellationToken, CommitRecord, DetailedWorktreeInfo, FileGutterDiff, HistoryScope,
    MultiCommitSummary, StagingMode, StatusEntry, UnifiedSelection,
};

#[cfg(feature = "gui")]
use crate::components::virtual_list::VirtualListState;
#[cfg(feature = "gui")]
use crate::text_field::{CodeTabBuffer, TextField};
#[cfg(feature = "gui")]
use crate::workspace::model::{
    ChangedFileEntry, ChangesListLayout, CommitEntry, SidebarTab, WorktreeItem,
};
#[cfg(feature = "gui")]
use crate::workspace::{operations, repository_board, sidebar, updater_ui};

/// Sidebar tabs, repository board cache, branch drawer toggles, and filter inputs.
#[cfg(feature = "gui")]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct SidebarUi {
    pub(crate) tab: SidebarTab,
    pub(crate) collapsed_branch_folders: BTreeSet<String>,
    pub(crate) branches_rev: u64,
    pub(crate) collapsed_branch_folders_rev: u64,
    pub(crate) branch_cache: sidebar::BranchDrawerCache,
    pub(crate) branches_favorites_only: bool,
    pub(crate) branches_show_tags: bool,
    pub(crate) branches_group_by_slash: bool,
    pub(crate) branches_click_filters_log: bool,
    pub(crate) branch_filter_input: Entity<TextField>,
    pub(crate) repo_board: repository_board::SidebarBoardCache,
    pub(crate) repo_filter_input: Entity<TextField>,
    pub(crate) repo_filter_mode: repository_board::RepoFilterMode,
    pub(crate) repo_list_state: VirtualListState,
    pub(crate) branches_docked_list_state: VirtualListState,
    pub(crate) branches_detached_list_state: VirtualListState,
}

#[cfg(feature = "gui")]
impl SidebarUi {
    #[inline]
    pub(crate) fn bump_branches_rev(&mut self) {
        self.branches_rev = self.branches_rev.wrapping_add(1);
    }

    #[inline]
    pub(crate) fn bump_collapsed_branch_folders_rev(&mut self) {
        self.collapsed_branch_folders_rev = self.collapsed_branch_folders_rev.wrapping_add(1);
    }
}

/// Working-tree changes list and staging state.
#[cfg(feature = "gui")]
pub(crate) struct ChangesUi {
    pub(crate) working_files: Vec<ChangedFileEntry>,
    pub(crate) status_entries: Vec<StatusEntry>,
    pub(crate) unified_selection: UnifiedSelection,
    pub(crate) status_rev: u64,
    pub(crate) selection_rev: u64,
    pub(crate) collapsed_dirs_rev: u64,
    pub(crate) rows_cache: sidebar::ChangesRowsCache,
    pub(crate) staging_mode: StagingMode,
    pub(crate) changes_layout: ChangesListLayout,
    pub(crate) classic_staged_open: bool,
    pub(crate) classic_unstaged_open: bool,
    pub(crate) collapsed_change_dirs: BTreeSet<String>,
    pub(crate) selected_hunks: BTreeSet<usize>,
    pub(crate) selected_change_idx: usize,
    pub(crate) filter_input: Entity<TextField>,
    pub(crate) files_list_state: VirtualListState,
}

#[cfg(feature = "gui")]
impl ChangesUi {
    #[inline]
    pub(crate) fn bump_status_rev(&mut self) {
        self.status_rev = self.status_rev.wrapping_add(1);
    }

    #[inline]
    pub(crate) fn bump_selection_rev(&mut self) {
        self.selection_rev = self.selection_rev.wrapping_add(1);
    }

    #[inline]
    pub(crate) fn bump_collapsed_dirs_rev(&mut self) {
        self.collapsed_dirs_rev = self.collapsed_dirs_rev.wrapping_add(1);
    }
}

/// Commit graph history, pagination, search input, and commit inspector selection state.
#[cfg(feature = "gui")]
pub(crate) struct HistoryUi {
    pub(crate) scope: HistoryScope,
    pub(crate) commits: Vec<CommitEntry>,
    pub(crate) commit_records: Arc<Vec<CommitRecord>>,
    pub(crate) has_more: bool,
    pub(crate) next_skip: usize,
    pub(crate) load_seq: u64,
    pub(crate) detail_seq: u64,
    pub(crate) selected_commit_indices: BTreeSet<usize>,
    pub(crate) multi_commit_summary: Option<MultiCommitSummary>,
    pub(crate) selected_commit_file_idx: usize,
    pub(crate) selected_commit_parent_idx: Option<usize>,
    pub(crate) expanded_commit_body_sha: Option<String>,
    pub(crate) inspector_details_expanded: bool,
    pub(crate) log_list_state: VirtualListState,
    pub(crate) inspector_files_list_state: VirtualListState,
    pub(crate) inspector_multi_files_list_state: VirtualListState,
    pub(crate) search_input: Entity<TextField>,
    pub(crate) search_debounce_task: Option<gpui::Task<()>>,
}

/// Multi-tab built-in code editor, search/replace inputs, gutter diff, and Markdown preview state.
#[cfg(feature = "gui")]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct EditorUi {
    pub(crate) tabs: Vec<String>,
    pub(crate) tab_buffers: HashMap<String, CodeTabBuffer>,
    pub(crate) file_path: Option<String>,
    pub(crate) file_content: String,
    pub(crate) buffer_input: Entity<TextField>,
    pub(crate) find_input: Entity<TextField>,
    pub(crate) replace_input: Entity<TextField>,
    pub(crate) goto_input: Entity<TextField>,
    pub(crate) find_case: bool,
    pub(crate) match_ranges: Vec<std::ops::Range<usize>>,
    pub(crate) show_replace: bool,
    pub(crate) inline_blame: bool,
    pub(crate) soft_wrap: bool,
    pub(crate) show_line_numbers: bool,
    pub(crate) show_git_markers: bool,
    pub(crate) dirty: bool,
    pub(crate) edit_mode: bool,
    pub(crate) markdown_mode: operations::MarkdownMode,
    pub(crate) markdown: Arc<gitrust_core::markdown::Document>,
    pub(crate) markdown_list: gpui::ListState,
    pub(crate) split_ratio: f32,
    pub(crate) markdown_scroll_index: usize,
    pub(crate) preview_task: Option<gpui::Task<()>>,
    pub(crate) crlf: bool,
    pub(crate) gutter_diff: FileGutterDiff,
    pub(crate) viewer_seq: u64,
    pub(crate) last_style_rev: u64,
}

/// Linked Git worktrees board, active override context, and background metrics cancellation.
#[cfg(feature = "gui")]
pub(crate) struct WorktreesUi {
    pub(crate) items: Vec<WorktreeItem>,
    pub(crate) detailed: Vec<DetailedWorktreeInfo>,
    pub(crate) active_override: Option<(String, PathBuf)>,
    pub(crate) filter_input: Entity<TextField>,
    pub(crate) list_state: VirtualListState,
    pub(crate) metrics_cancel: CancellationToken,
}

/// Application update checker state and periodic auto-check / download generation counters.
#[cfg(feature = "gui")]
pub(crate) struct UpdaterUi {
    pub(crate) state: updater_ui::AppUpdateState,
    pub(crate) auto_check_generation: u64,
    pub(crate) download_generation: u64,
}

/// Monotonic sequence counters guarding asynchronous UI requests against stale or cross-repo
/// responses.
#[cfg(any(feature = "gui", test))]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct AsyncRequestSeqs {
    pub(crate) repo_list_reload: u64,
    pub(crate) sync_op: u64,
    pub(crate) smart_push: u64,
    pub(crate) commit_preview: u64,
    pub(crate) push_tag_probe: u64,
    pub(crate) op_preview: u64,
    pub(crate) nested_scan: u64,
    pub(crate) batch_fetch: u64,
    pub(crate) conflict_load: u64,
    pub(crate) stash_preview: u64,
    pub(crate) stash_diff: u64,
    pub(crate) multi_commit: u64,
    pub(crate) file_history: u64,
    pub(crate) compare: u64,
    pub(crate) compare_file_diff: u64,
    pub(crate) github_context: u64,
    pub(crate) github_pr_detail: u64,
    pub(crate) github_cloneable: u64,
    pub(crate) pr_template: u64,
}

#[cfg(any(feature = "gui", test))]
impl AsyncRequestSeqs {
    #[inline]
    pub(crate) fn bump(slot: &mut u64) -> u64 {
        *slot = slot.wrapping_add(1);
        *slot
    }

    /// Invalidates every in-flight repo-scoped asynchronous request when switching repositories.
    pub(crate) fn invalidate_repo_scoped(&mut self) {
        Self::bump(&mut self.smart_push);
        Self::bump(&mut self.commit_preview);
        Self::bump(&mut self.push_tag_probe);
        Self::bump(&mut self.op_preview);
        Self::bump(&mut self.nested_scan);
        Self::bump(&mut self.conflict_load);
        Self::bump(&mut self.stash_preview);
        Self::bump(&mut self.stash_diff);
        Self::bump(&mut self.multi_commit);
        Self::bump(&mut self.file_history);
        Self::bump(&mut self.compare);
        Self::bump(&mut self.compare_file_diff);
        Self::bump(&mut self.github_context);
        Self::bump(&mut self.github_pr_detail);
        Self::bump(&mut self.pr_template);
    }
}

/// Evaluates whether a refresh phase callback belongs to the current generation and active repo,
/// returning `true` if it should apply its snapshot and clearing `refresh_in_flight` /
/// `refresh_pending` on same-generation repo mismatch so coalesced refreshes never lock up.
#[cfg(any(feature = "gui", test))]
pub(crate) fn accept_refresh_phase(
    current_generation: u64,
    callback_generation: u64,
    active_repo_matches: bool,
    refresh_in_flight: &mut bool,
    refresh_pending: &mut bool,
) -> bool {
    if current_generation != callback_generation {
        return false;
    }
    if !active_repo_matches {
        *refresh_in_flight = false;
        *refresh_pending = false;
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_refresh_phase_clears_flight_flags_when_active_repo_vanishes_in_same_generation() {
        let mut in_flight = true;
        let mut pending = true;
        let accepted = accept_refresh_phase(7, 7, false, &mut in_flight, &mut pending);
        assert!(!accepted);
        assert!(!in_flight);
        assert!(!pending);
    }

    #[test]
    fn accept_refresh_phase_keeps_newer_generation_in_flight_flags_intact() {
        let mut in_flight = true;
        let mut pending = true;
        let accepted = accept_refresh_phase(8, 7, false, &mut in_flight, &mut pending);
        assert!(!accepted);
        assert!(in_flight);
        assert!(pending);
    }

    #[test]
    fn invalidate_repo_scoped_advances_all_repo_sequences_without_touching_global_ones() {
        let mut seqs = AsyncRequestSeqs::default();
        let before = seqs.clone();
        seqs.invalidate_repo_scoped();

        assert_eq!(seqs.repo_list_reload, before.repo_list_reload);
        assert_eq!(seqs.sync_op, before.sync_op);
        assert_eq!(seqs.batch_fetch, before.batch_fetch);
        assert_eq!(seqs.github_cloneable, before.github_cloneable);

        assert_ne!(seqs.smart_push, before.smart_push);
        assert_ne!(seqs.commit_preview, before.commit_preview);
        assert_ne!(seqs.push_tag_probe, before.push_tag_probe);
        assert_ne!(seqs.op_preview, before.op_preview);
        assert_ne!(seqs.nested_scan, before.nested_scan);
        assert_ne!(seqs.conflict_load, before.conflict_load);
        assert_ne!(seqs.stash_preview, before.stash_preview);
        assert_ne!(seqs.stash_diff, before.stash_diff);
        assert_ne!(seqs.multi_commit, before.multi_commit);
        assert_ne!(seqs.file_history, before.file_history);
        assert_ne!(seqs.compare, before.compare);
        assert_ne!(seqs.compare_file_diff, before.compare_file_diff);
        assert_ne!(seqs.github_context, before.github_context);
        assert_ne!(seqs.github_pr_detail, before.github_pr_detail);
        assert_ne!(seqs.pr_template, before.pr_template);
    }
}
