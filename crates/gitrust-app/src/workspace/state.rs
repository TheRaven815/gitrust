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
use crate::workspace::{operations, repository_board, updater_ui};

/// Sidebar tabs, repository board cache, branch drawer toggles, and filter inputs.
#[cfg(feature = "gui")]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct SidebarUi {
    pub(crate) tab: SidebarTab,
    pub(crate) collapsed_branch_folders: BTreeSet<String>,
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

/// Working-tree changes list, staging state, and commit composer toggles.
#[cfg(feature = "gui")]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct ChangesUi {
    pub(crate) working_files: Vec<ChangedFileEntry>,
    pub(crate) status_entries: Vec<StatusEntry>,
    pub(crate) unified_selection: UnifiedSelection,
    pub(crate) staging_mode: StagingMode,
    pub(crate) changes_layout: ChangesListLayout,
    pub(crate) classic_staged_open: bool,
    pub(crate) classic_unstaged_open: bool,
    pub(crate) collapsed_change_dirs: BTreeSet<String>,
    pub(crate) selected_hunks: BTreeSet<usize>,
    pub(crate) selected_change_idx: usize,
    pub(crate) commit_amend: bool,
    pub(crate) commit_signoff: bool,
    pub(crate) commit_no_verify: bool,
    pub(crate) show_co_author_input: bool,
    pub(crate) show_recent_messages_menu: bool,
    pub(crate) confirm_before_commit: bool,
    pub(crate) files_list_state: VirtualListState,
}

/// Commit graph history, pagination, search input, and commit inspector selection state.
#[cfg(feature = "gui")]
pub(crate) struct HistoryUi {
    pub(crate) scope: HistoryScope,
    pub(crate) commits: Vec<CommitEntry>,
    pub(crate) commit_records: Vec<CommitRecord>,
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
    pub(crate) log_scrollbar_hovered: bool,
    pub(crate) log_scrollbar_grab_offset: f32,
    pub(crate) inspector_files_list_state: VirtualListState,
    pub(crate) inspector_multi_files_list_state: VirtualListState,
    pub(crate) search_input: Entity<TextField>,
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

/// Application update checker state and periodic auto-check generation counter.
#[cfg(feature = "gui")]
pub(crate) struct UpdaterUi {
    pub(crate) state: updater_ui::AppUpdateState,
    pub(crate) auto_check_generation: u64,
}
