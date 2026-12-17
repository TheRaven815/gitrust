//! Floating UI overlays for `GitRust`:
//! - Fuzzy-search **Command Palette** (`Ctrl+Shift+P`)
//! - Quick-switch **Repo Picker** (`Ctrl+O`) and **Branch Picker** (`Ctrl+T`) popovers
//! - Right-click **Context Menu**
//! - **Confirmation Dialog** framework for destructive and remote Git operations

use std::collections::HashSet;
use std::path::PathBuf;

use gitrust_core::{
    CiStatusSummary, CommitPreview, CommitRequest, DiscoveredRepo, GitHubRepoCategory,
    HistoryScope, Locale, MergeMode, MergePreview, PullStrategy, PushPlan, RebasePlanEntry,
    RebasePreview, ResetMode, ResetPreview, StagingMode, StatusEntry, UnifiedSelection, WorktreeId,
    WorktreeSyncPlan, WorktreeSyncStrategy, split_remote_ref_with_remotes,
};

use crate::fuzzy::PreparedQuery;
use crate::keymap::format_keystroke_for_platform;
use crate::strings::UiStrings;
use crate::workspace::model::{BranchEntry, BulkOp, BulkScope, CenterTab, RefKind, RepoSummary};

/// Per-modal owned text input handle (`Entity<TextField>` in GUI builds, `String` in headless tests).
///
/// Storing inputs directly inside [`ActiveOverlay`] variants guarantees strict modal state
/// isolation: opening or dismissing a dialog never leaks text or focus into another dialog.
#[cfg(feature = "gui")]
pub type ModalTextInput = gpui::Entity<crate::text_field::TextField>;
#[cfg(not(feature = "gui"))]
pub type ModalTextInput = String;

/// Semantic identifier of an executable command in the Command Palette or Context Menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandId {
    DetachNestedRepo {
        parent: WorktreeId,
        child: WorktreeId,
    },
    PreviewRegistryRemoval(gitrust_core::registry::RemovalTarget),
    ApplyRegistryRemoval(gitrust_core::registry::RemovalImpact),
    WorktreePathAction {
        path: String,
        action: u8,
    },
    RepoBoardPathAction {
        index: usize,
        action: u8,
    },
    RevertProjectHunk(usize),
    PreviewProjectHunk(usize),
    CopyProjectLocation(String),
    OpenProjectEntryDialog {
        path: String,
        action: gitrust_core::project_files::ProjectEntryAction,
    },
    ApplyProjectEntry {
        path: String,
        action: gitrust_core::project_files::ProjectEntryAction,
    },
    SubmitProjectEntry,
    OpenCommandPalette,
    OpenRepoPicker,
    OpenBranchPicker,
    FocusChanges,
    FocusLog,
    SelectCenterTab(CenterTab),
    ToggleSidebar,
    ToggleDetachedBranches,
    ToggleInspectorDock,
    FetchActive,
    PullActive,
    PushActive,
    CommitStaged,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    CycleTheme,
    ToggleHighContrast,
    ToggleLocale,
    CheckForUpdates,
    OpenSettings,
    OpenShortcutsDialog,
    OpenAboutDialog,
    RenameBranch(Option<String>),
    CopyCommitSha,
    CheckoutBranch(String),
    SwitchRepo(usize),
    DiscardChangesConfirm,
    ForcePushLeaseConfirm,
    // Repo Lifecycle & External Actions
    OpenAddRepoDialog,
    OpenInitRepoDialog,
    OpenCloneRepoDialog,
    RepairMissingRepo(usize),
    RemoveRepo(usize),
    RevealRepoInExplorer,
    OpenRepoInTerminal,
    OpenRepoInEditor,
    CopyRepoPath,
    // File & Changes Actions
    StageFile(String),
    UnstageFile(String),
    StageAllUnstaged,
    UnstageAllStaged,
    CommitOnlyFile(String),
    CommitSelectedHunks,
    StageSelectedHunks,
    UnstageSelectedHunks,
    DiscardFileConfirm(String),
    ExecuteDiscardFile(String),
    AddFileToGitignore {
        path: String,
        by_extension: bool,
    },
    ViewFileHistory(String),
    OpenFileInEditor(String),
    RevealFileInExplorer(String),
    CopyFilePath(String),
    // Commit & Undo
    UndoLastCommit,
    ExecuteUndoLastCommit,
    // Branch, Tag & Sync Dialogs
    OpenCreateBranchDialog,
    OpenCreateBranchAtCommit(String),
    OpenCreateBranchFromRemote(String),
    OpenCreateTagDialog,
    OpenCreateTagAtCommit(String),
    SetBranchUpstream {
        branch: String,
        upstream: Option<String>,
    },
    FastForwardBranchInPlace(String),
    PushBranchInPlace(String),
    DeleteBranchConfirm(String),
    DeleteBranchForceConfirm(String),
    ExecuteDeleteBranch {
        name: String,
        force: bool,
    },
    DeleteRemoteBranchConfirm(String),
    ExecuteDeleteRemoteBranch(String),
    DeleteTagConfirm(String),
    ExecuteDeleteTag(String),
    PushTag(String),
    ExecutePushTag {
        tag: String,
        remote: String,
    },
    SetHistoryScope(HistoryScope),
    ExecutePull(PullStrategy),
    OpenSmartPushDialog(Option<String>),
    ExecuteSmartPush {
        repo_path: PathBuf,
        plan: Box<PushPlan>,
        force_with_lease: bool,
        up_to_commit: Option<String>,
    },
    CancelActiveSync,
    CheckoutDirtyCarry(String),
    CheckoutDirtyStash(String),
    // GitHub Ecosystem, PRs, CI & External Tools
    OpenGitHubAuthDialog,
    OpenCloneFromGitHubDialog,
    OpenPublishGitHubDialog,
    OpenCreatePrDialog,
    RefreshGitHubData,
    SyncActiveFork,
    ViewRepoOnGitHub,
    ViewBranchOnGitHub,
    ViewCommitOnGitHub,
    ViewFileOnGitHub {
        path: String,
        line: Option<u32>,
    },
    CheckoutPrLocally {
        number: u64,
        head_ref: String,
    },
    OpenCiChecksForRef(String),
    OpenUrlExternal(String),
    SetDefaultGitHubAccount(String),
    SignOutGitHubAccount(String),
    // Multi-Repo Groups, Ordering, Nested Discovery & Batch Fetch
    OpenCreateGroupDialog,
    OpenRenameGroupDialog {
        group_id: i64,
        current_name: String,
    },
    DeleteGroup(i64),
    ExecuteDeleteGroup(i64),
    ToggleGroupCollapsed(i64),
    AddRepoToGroup {
        group_id: i64,
        worktree_id: WorktreeId,
    },
    RemoveRepoFromGroup {
        group_id: i64,
        worktree_id: WorktreeId,
    },
    MoveRepoInGroup {
        group_id: i64,
        worktree_id: WorktreeId,
        delta: i32,
    },
    MoveGroupOrder {
        group_id: i64,
        delta: i32,
    },
    ScanNestedReposActive,
    BulkSync(BulkOp, BulkScope),
    // First-Class Git Worktree Management
    OpenCreateWorktreeDialog,
    SwitchToWorktreeContext {
        name: String,
        path: String,
    },
    ReturnToMainWorktree,
    ToggleLockWorktree {
        path: String,
        currently_locked: bool,
    },
    PruneWorktrees,
    RemoveWorktreeConfirm {
        path: String,
        branch: String,
    },
    ExecuteRemoveWorktree {
        path: String,
        delete_branch: Option<String>,
        force: bool,
    },
    OpenWorktreeSyncDialog(String),
    // 3-Way Conflict Resolver & Operation Recovery
    OpenConflictResolver(Option<String>),
    ContinueInProgressOp,
    SkipInProgressOp,
    AbortInProgressOpConfirm,
    ExecuteAbortInProgressOp,
    // Merge, Rebase, Interactive Rebase, Cherry-Pick, Revert & Reset
    OpenMergeDialog(Option<String>),
    OpenStandardRebaseDialog(String),
    CheckoutAndRebaseOntoCurrent(String),
    OpenInteractiveRebaseDialog(String),
    OpenCherryPickDialog(Vec<String>),
    OpenRevertDialog(Vec<String>),
    OpenResetDialog(String),
    // Stash & Independent Patch Shelf
    OpenSaveStashDialog,
    SelectStashRef(String),
    ApplyStash(String),
    PopStash(String),
    DropStashConfirm(String),
    ExecuteDropStash(String),
    OpenStashBranchDialog(String),
    OpenShelveFilesDialog,
    SelectShelfId(String),
    RestoreShelf {
        shelf_id: String,
        keep: bool,
    },
    RestoreSelectedShelfFiles {
        shelf_id: String,
        paths: Vec<String>,
        keep: bool,
    },
    DeleteShelfConfirm(String),
    ExecuteDeleteShelf(String),
    // Multi-Commit, File History, Blame, Compare & Code Viewer
    ViewFileBlame(String),
    OpenCompareTab {
        left: String,
        right: String,
    },
    SelectAllCommits,
    // Surgical File-Level Commit Operations (P1.6)
    OpenExtractCommitFileDialog {
        commit_sha: String,
        path: String,
    },
    DropCommitFile {
        commit_sha: String,
        path: String,
    },
    ExecuteDropCommitFile {
        commit_sha: String,
        path: String,
    },
    CherryPickCommitFile {
        commit_sha: String,
        path: String,
        parent_sha: Option<String>,
    },
    RevertCommitFile {
        commit_sha: String,
        path: String,
        parent_sha: Option<String>,
    },
    GetFileFromRevision {
        commit_sha: String,
        path: String,
    },
    ExecuteGetFileFromRevision {
        commit_sha: String,
        path: String,
    },
    ExecuteDiscardHunk {
        path: String,
        hunk_index: usize,
        expected_diff_fingerprint: u64,
    },
    CompareRevisionFileWithLocal {
        commit_sha: String,
        path: String,
        before_commit: bool,
    },
    CopyPatchFromCommitFile {
        commit_sha: String,
        path: String,
        parent_sha: Option<String>,
    },
    OpenRepositoryFileVersion {
        commit_sha: String,
        path: String,
    },
    // Remotes, Git LFS & Submodules
    OpenRepoManageTab,
    OpenAddRemoteDialog,
    OpenEditRemoteDialog {
        name: String,
        fetch_url: String,
        push_url: String,
    },
    RemoveRemoteConfirm(String),
    ExecuteRemoveRemote(String),
    RunLfsPull,
    RunLfsFetch,
    RunLfsPrune,
    RunSubmoduleInit,
    RunSubmoduleUpdate,
    RunSubmoduleSync,
}

/// Entry displayed inside the fuzzy-search Command Palette.
#[derive(Debug, Clone)]
pub struct PaletteCommand {
    pub id: CommandId,
    pub title: String,
    pub category: String,
    pub shortcut: Option<String>,
}

/// Severity level for confirmation modals (controls accent stripe and confirm button styling).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmSeverity {
    Info,
    Warning,
    Danger,
}

/// Data model for the standard confirmation dialog framework.
#[derive(Debug, Clone)]
pub struct ConfirmDialogSpec {
    pub severity: ConfirmSeverity,
    pub title: String,
    pub message: String,
    pub target_summary: Option<String>,
    pub safety_note: Option<String>,
    pub confirm_label: String,
    pub on_confirm: CommandId,
}

/// Single entry inside a right-click context menu.
#[derive(Debug, Clone)]
pub enum ContextMenuItem {
    Header(String),
    Action {
        id: CommandId,
        label: String,
        shortcut: Option<String>,
        danger: bool,
        enabled: bool,
        subtitle: Option<String>,
        checked: Option<bool>,
    },
    Submenu {
        label: String,
        items: Vec<ContextMenuItem>,
    },
    Separator,
}

impl ContextMenuItem {
    /// Builds a standard enabled context menu action.
    pub fn action(
        id: CommandId,
        label: impl Into<String>,
        shortcut: Option<String>,
        danger: bool,
    ) -> Self {
        Self::Action {
            id,
            label: label.into(),
            shortcut,
            danger,
            enabled: true,
            subtitle: None,
            checked: None,
        }
    }

    /// Builds a disabled action with an optional explanatory subtitle.
    pub fn disabled_action(
        id: CommandId,
        label: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self::Action {
            id,
            label: label.into(),
            shortcut: None,
            danger: false,
            enabled: false,
            subtitle: Some(reason.into()),
            checked: None,
        }
    }

    /// Builds a checkable toggle action with a checkmark state.
    pub fn checked_action(id: CommandId, label: impl Into<String>, checked: bool) -> Self {
        Self::Action {
            id,
            label: label.into(),
            shortcut: None,
            danger: false,
            enabled: true,
            subtitle: None,
            checked: Some(checked),
        }
    }

    /// Builds a nested submenu item.
    pub fn submenu(label: impl Into<String>, items: Vec<ContextMenuItem>) -> Self {
        Self::Submenu {
            label: label.into(),
            items,
        }
    }
}

/// Clamped screen-space geometry for a floating context menu popup.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextMenuBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub max_height: f32,
    pub estimated_height: f32,
}

/// Estimates the vertical height (in pixels) of a single context menu item, matching the visual
/// metrics used by [`compute_context_menu_bounds`].
pub const fn estimate_context_menu_item_height(item: &ContextMenuItem) -> f32 {
    match item {
        ContextMenuItem::Header(_) => 20.0,
        ContextMenuItem::Action { subtitle, .. } => {
            if subtitle.is_some() {
                38.0
            } else {
                25.0
            }
        }
        ContextMenuItem::Submenu { .. } => 25.0,
        ContextMenuItem::Separator => 7.0,
    }
}

/// Computes the vertical Y offset (in pixels from the top of the menu card) for `items[target_idx]`,
/// accounting for heterogeneous row heights (`Header`, `Separator`, subtitle actions, and 1px gaps).
pub fn estimate_context_menu_item_offset_y(items: &[ContextMenuItem], target_idx: usize) -> f32 {
    let mut y = 5.0_f32; // matches `.p(px(5.0))` top padding
    for item in items.iter().take(target_idx) {
        y += estimate_context_menu_item_height(item) + 1.0; // 1px flex gap
    }
    y
}

/// Computes clamped context menu position and dimensions so the popup never overflows the viewport.
pub fn compute_context_menu_bounds(
    anchor_x: f32,
    anchor_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    items: &[ContextMenuItem],
) -> ContextMenuBounds {
    let margin = 10.0_f32;
    let mut est_w = 244.0_f32;
    let mut est_h = 12.0_f32;
    for item in items {
        match item {
            ContextMenuItem::Header(title) => {
                let w = (title.chars().count() as f32) * 6.6 + 24.0;
                est_w = est_w.max(w);
            }
            ContextMenuItem::Action {
                label,
                shortcut,
                subtitle,
                checked,
                ..
            } => {
                let sc_w = shortcut
                    .as_ref()
                    .map_or(0.0, |s| (s.chars().count() as f32) * 6.8 + 24.0);
                let chk_w = if checked.is_some() { 18.0 } else { 0.0 };
                let label_w = (label.chars().count() as f32) * 7.2 + sc_w + chk_w + 34.0;
                let sub_w = subtitle
                    .as_ref()
                    .map_or(0.0, |s| (s.chars().count() as f32) * 6.0 + chk_w + 30.0);
                est_w = est_w.max(label_w).max(sub_w);
            }
            ContextMenuItem::Submenu { label, .. } => {
                let w = (label.chars().count() as f32) * 7.2 + 48.0;
                est_w = est_w.max(w);
            }
            ContextMenuItem::Separator => {}
        }
        est_h += estimate_context_menu_item_height(item);
    }
    let width = est_w
        .clamp(244.0, 360.0)
        .min((viewport_w - margin * 2.0).max(180.0));
    let x = anchor_x
        .min((viewport_w - width - margin).max(margin))
        .max(margin);

    let avail_below = (viewport_h - anchor_y - margin).max(0.0);
    let avail_above = (anchor_y - margin).max(0.0);
    let (y, max_height) = if est_h <= avail_below {
        (anchor_y.max(margin), avail_below.max(160.0))
    } else if avail_above > avail_below + 48.0 {
        let top = (anchor_y - est_h.min(avail_above)).max(margin);
        (top, (anchor_y - top).max(160.0))
    } else {
        let top = anchor_y.max(margin);
        (top, (viewport_h - top - margin).max(180.0))
    };

    ContextMenuBounds {
        x,
        y,
        width,
        max_height,
        estimated_height: est_h,
    }
}

/// Floating context menu state anchored at window coordinates `(x, y)`.
#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub x: f32,
    pub y: f32,
    pub items: Vec<ContextMenuItem>,
    pub open_submenu_path: Vec<usize>,
}

/// Kind of quick-picker popover currently open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickPickerKind {
    CommandPalette,
    RepoPicker,
    BranchPicker,
}

/// Mode of the Repo Lifecycle modal dialog (Add Local / Init / Clone / Repair Missing Path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoDialogMode {
    AddLocal,
    InitNew,
    CloneUrl,
    RepairMissing(usize),
}

/// Mode of the Branch / Tag modal dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchDialogMode {
    CreateBranch {
        initial_name: Option<String>,
        start_point: Option<String>,
    },
    RenameBranch {
        old_name: String,
    },
    CreateTag {
        target_sha: Option<String>,
    },
    DirtyCheckout {
        target_branch: String,
        dirty_count: usize,
    },
}

/// Tab inside the GitHub Sign-In modal (Quick Git/gh CLI Sign-In, Personal Access Token, or OAuth Device Flow).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubAuthTab {
    QuickSignIn,
    PersonalAccessToken,
    DeviceFlow,
}

/// Live state of an active OAuth Device Flow authorization attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveDeviceFlow {
    pub host: String,
    pub client_id: String,
    pub label: String,
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval_secs: u64,
    pub expires_in: u64,
    pub status_message: String,
}

/// Pending navigation or close action paused while the built-in file editor has unsaved changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingDirtyAction {
    OpenFile(String),
    CloseFile(String),
    OpenRevision { commit_sha: String, path: String },
    SwitchRepo(usize),
    SwitchWorktree { name: String, path: String },
    ReturnToMainWorktree,
    CloseWindow,
}

/// Unified overlay slot: at most one modal/popover is active at a time (`Esc` dismisses).
#[derive(Debug, Clone)]
pub enum ActiveOverlay {
    RemoveWorktreeDialog {
        path: String,
        branch: String,
        dirty_count: usize,
        force: bool,
        delete_branch: bool,
    },
    ContainerImportDialog {
        containers: Vec<(String, gitrust_core::NestedScanReport)>,
        selected: Vec<bool>,
        target_group: Option<i64>,
    },
    ProjectEntryDialog {
        path: String,
        action: gitrust_core::project_files::ProjectEntryAction,
        name_input: ModalTextInput,
    },
    QuickPicker {
        kind: QuickPickerKind,
        query: String,
        selected_row: usize,
    },
    ContextMenu(ContextMenuState),
    ConfirmDialog(ConfirmDialogSpec),
    DiscardChangesDialog {
        entries: Vec<StatusEntry>,
        include_untracked: bool,
        scope_is_selected: bool,
    },
    RepoDialog {
        mode: RepoDialogMode,
        primary_input: ModalTextInput,
        secondary_input: ModalTextInput,
        auto_inferred_dir: Option<String>,
        dest_edited: bool,
    },
    PullStrategyDialog {
        selected: PullStrategy,
        behind: u32,
        branch: String,
    },
    SmartPushDialog {
        repo_path: PathBuf,
        plan: PushPlan,
        force_with_lease: bool,
        up_to_commit: Option<String>,
    },
    BranchDialog {
        mode: BranchDialogMode,
        primary_input: ModalTextInput,
        secondary_input: ModalTextInput,
    },
    PushTagDialog {
        tag: String,
        remotes: Vec<String>,
        selected_remote: String,
    },
    GitHubAuthDialog {
        tab: GitHubAuthTab,
        device_flow: Option<ActiveDeviceFlow>,
        busy: bool,
        error: Option<String>,
        host_input: ModalTextInput,
        label_input: ModalTextInput,
        token_input: ModalTextInput,
    },
    CloneFromGitHubDialog {
        category: Option<GitHubRepoCategory>,
        use_ssh: bool,
        destination_input: ModalTextInput,
    },
    PublishGitHubDialog {
        private: bool,
        use_ssh: bool,
        busy: bool,
        name_input: ModalTextInput,
        description_input: ModalTextInput,
        remote_input: ModalTextInput,
    },
    CreatePrDialog {
        draft: bool,
        busy: bool,
        title_input: ModalTextInput,
        base_input: ModalTextInput,
        head_input: ModalTextInput,
        body_input: ModalTextInput,
    },
    CiChecksDialog {
        summary: CiStatusSummary,
    },
    ForkSyncConflictDialog {
        fork_full_name: String,
        parent_full_name: String,
        branch: String,
        upstream_branch: String,
        detail: String,
        fork_url: String,
        busy: bool,
    },
    // Advanced Operation Modals
    GroupDialog {
        rename_id: Option<i64>,
        name_input: ModalTextInput,
    },
    NestedReposConfirmDialog {
        parent_worktree_id: WorktreeId,
        parent_name: String,
        discovered: Vec<DiscoveredRepo>,
        selected: Vec<bool>,
        truncated: bool,
    },
    CreateWorktreeDialog {
        create_new_branch: bool,
        path_input: ModalTextInput,
        branch_input: ModalTextInput,
        base_input: ModalTextInput,
    },
    WorktreeSyncDialog {
        plan: WorktreeSyncPlan,
        selected_strategy: WorktreeSyncStrategy,
        use_remote_main: bool,
    },
    MergeDialog {
        preview: MergePreview,
        mode: MergeMode,
        message_input: ModalTextInput,
    },
    RebaseDialog {
        preview: RebasePreview,
        autostash: bool,
    },
    InteractiveRebaseDialog {
        base_ref: String,
        entries: Vec<RebasePlanEntry>,
        editing_msg_idx: Option<usize>,
        message_input: ModalTextInput,
    },
    CherryPickDialog {
        shas: Vec<String>,
        append_origin_x: bool,
        mainline_parent: Option<u32>,
        is_revert: bool,
    },
    ResetDialog {
        preview: ResetPreview,
        mode: ResetMode,
    },
    SaveStashDialog {
        include_untracked: bool,
        keep_index: bool,
        message_input: ModalTextInput,
    },
    StashBranchDialog {
        stash_ref: String,
        branch_input: ModalTextInput,
    },
    ShelveFilesDialog {
        revert_working_tree: bool,
        name_input: ModalTextInput,
    },
    RemoteDialog {
        editing_name: Option<String>,
        name_input: ModalTextInput,
        fetch_url_input: ModalTextInput,
        push_url_input: ModalTextInput,
    },
    UnsavedChangesDialog {
        file_path: String,
        pending: PendingDirtyAction,
    },
    CommitReviewDialog {
        repo_path: PathBuf,
        preview: CommitPreview,
        request: Box<CommitRequest>,
        and_push: bool,
    },
    ExtractCommitFileDialog {
        commit_sha: String,
        path: String,
        message_input: ModalTextInput,
    },
    ShortcutsDialog,
    AboutDialog,
    AppUpdateDialog,
    NoticeLogDialog {
        filter: NoticeLogFilter,
    },
}

/// Active tab filter inside the status-bar Notifications & Errors drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLogFilter {
    All,
    Errors,
    Warnings,
}

/// Lightweight display item fed into the quick-picker fuzzy ranker.
#[derive(Debug, Clone)]
pub struct PickerRow {
    pub id: CommandId,
    pub primary: String,
    pub secondary: Option<String>,
    pub badge: Option<String>,
    pub shortcut: Option<String>,
    pub active: bool,
}

/// Builds the localized command catalog for the Command Palette.
#[allow(clippy::too_many_lines)]
pub fn build_command_palette_items(locale: Locale) -> Vec<PickerRow> {
    let s = UiStrings::for_locale(locale);
    let specs: &[(CommandId, &str, &str, Option<&str>)] = &[
        (
            CommandId::OpenRepoPicker,
            if locale == Locale::Tr {
                "Depo Değiştir"
            } else {
                "Switch Repository"
            },
            s.tab_repos,
            Some("secondary-o"),
        ),
        (
            CommandId::OpenBranchPicker,
            if locale == Locale::Tr {
                "Branch Değiştir / Filtrele"
            } else {
                "Switch / Filter Branch"
            },
            s.branches_drawer_title,
            Some("secondary-t"),
        ),
        (
            CommandId::FocusChanges,
            if locale == Locale::Tr {
                "Değişiklikler ve Commit Görünümü"
            } else {
                "Focus Commit & Changes"
            },
            s.center_tab_changes,
            Some("secondary-k"),
        ),
        (
            CommandId::FocusLog,
            if locale == Locale::Tr {
                "Commit Geçmişi (Log)"
            } else {
                "Focus Commit Log"
            },
            s.center_tab_log,
            Some("secondary-l"),
        ),
        (
            CommandId::FetchActive,
            if locale == Locale::Tr {
                "Uzak Depodan Fetch Et"
            } else {
                "Fetch from Remote"
            },
            s.fetch_label,
            None,
        ),
        (
            CommandId::PullActive,
            if locale == Locale::Tr {
                "Uzak Değişiklikleri Çek (Pull)"
            } else {
                "Pull Remote Changes"
            },
            s.pull_label,
            None,
        ),
        (
            CommandId::PushActive,
            if locale == Locale::Tr {
                "Commit'leri Gönder (Push)"
            } else {
                "Push Commits to Remote"
            },
            s.push_label,
            Some("secondary-shift-k"),
        ),
        (
            CommandId::ToggleSidebar,
            if locale == Locale::Tr {
                "Sol Kenar Çubuğunu Göster / Gizle"
            } else {
                "Toggle Left Sidebar"
            },
            s.rail_git,
            Some("secondary-\\"),
        ),
        (
            CommandId::ToggleDetachedBranches,
            if locale == Locale::Tr {
                "Log İçinde Ayrı Branch Sütununu Aç / Kapat"
            } else {
                "Toggle Detached Branches Column in Log"
            },
            s.branches_drawer_title,
            Some("secondary-b"),
        ),
        (
            CommandId::ToggleInspectorDock,
            if locale == Locale::Tr {
                "Müfettiş Konumunu Değiştir (Sağ / Alt)"
            } else {
                "Toggle Inspector Dock (Right / Bottom)"
            },
            s.inspector_title,
            None,
        ),
        (
            CommandId::CycleTheme,
            if locale == Locale::Tr {
                "Tema Değiştir (Sistem / Koyu / Açık)"
            } else {
                "Cycle Theme (System / Dark / Light)"
            },
            s.settings_theme,
            None,
        ),
        (
            CommandId::ToggleHighContrast,
            if locale == Locale::Tr {
                "Yüksek Kontrast Modunu Aç / Kapat (WCAG AAA)"
            } else {
                "Toggle High Contrast Mode (WCAG AAA)"
            },
            s.settings_theme,
            Some("alt-shift-h"),
        ),
        (
            CommandId::CheckForUpdates,
            if locale == Locale::Tr {
                "Güncellemeleri Denetle (SHA-256 Doğrulamalı)"
            } else {
                "Check for Updates (SHA-256 Verified)"
            },
            s.rail_settings,
            None,
        ),
        (
            CommandId::ToggleLocale,
            if locale == Locale::Tr {
                "Dili Değiştir (Türkçe / English)"
            } else {
                "Switch Language (English / Türkçe)"
            },
            s.settings_language,
            None,
        ),
        (
            CommandId::ZoomIn,
            if locale == Locale::Tr {
                "Arayüzü Yakınlaştır (+5%)"
            } else {
                "Zoom In UI (+5%)"
            },
            s.settings_ui_scale,
            Some("secondary-="),
        ),
        (
            CommandId::ZoomOut,
            if locale == Locale::Tr {
                "Arayüzü Uzaklaştır (-5%)"
            } else {
                "Zoom Out UI (-5%)"
            },
            s.settings_ui_scale,
            Some("secondary--"),
        ),
        (
            CommandId::ZoomReset,
            if locale == Locale::Tr {
                "Arayüz Ölçeğini Sıfırla (%100)"
            } else {
                "Reset UI Scale (100%)"
            },
            s.settings_ui_scale,
            Some("secondary-0"),
        ),
        (
            CommandId::OpenSettings,
            s.rail_settings,
            s.settings_title,
            None,
        ),
        (
            CommandId::OpenAddRepoDialog,
            if locale == Locale::Tr {
                "Yerel Depo Ekle..."
            } else {
                "Add Local Repository..."
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::OpenCloneRepoDialog,
            if locale == Locale::Tr {
                "URL'den Depo Klonla..."
            } else {
                "Clone Repository from URL..."
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::OpenInitRepoDialog,
            if locale == Locale::Tr {
                "Yeni Git Deposu Başlat (git init)..."
            } else {
                "Initialize New Repository (git init)..."
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::OpenCreateBranchDialog,
            if locale == Locale::Tr {
                "Yeni Branch Oluştur..."
            } else {
                "Create New Branch..."
            },
            s.branches_drawer_title,
            None,
        ),
        (
            CommandId::OpenCreateTagDialog,
            if locale == Locale::Tr {
                "Yeni Etiket (Tag) Oluştur..."
            } else {
                "Create New Tag..."
            },
            s.section_tags,
            None,
        ),
        (
            CommandId::UndoLastCommit,
            if locale == Locale::Tr {
                "Son Commit'i Geri Al (Undo — soft reset)"
            } else {
                "Undo Last Commit (soft reset)"
            },
            s.center_tab_changes,
            None,
        ),
        (
            CommandId::RevealRepoInExplorer,
            if locale == Locale::Tr {
                "Depoyu Dosya Gezgininde Göster"
            } else {
                "Reveal Repository in File Manager"
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::OpenRepoInTerminal,
            if locale == Locale::Tr {
                "Depoyu Terminalde Aç"
            } else {
                "Open Repository in Terminal"
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::OpenRepoInEditor,
            if locale == Locale::Tr {
                "Depoyu Harici Editörde Aç"
            } else {
                "Open Repository in External Editor"
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::DiscardChangesConfirm,
            if locale == Locale::Tr {
                "Çalışma Ağacı Değişikliklerini Geri Al..."
            } else {
                "Discard Working Tree Changes..."
            },
            s.center_tab_changes,
            None,
        ),
        (
            CommandId::OpenGitHubAuthDialog,
            if locale == Locale::Tr {
                "GitHub Hesabı Ekle / Giriş Yap (Device Flow / PAT)..."
            } else {
                "Sign In to GitHub (OAuth Device Flow / PAT)..."
            },
            s.rail_github,
            None,
        ),
        (
            CommandId::OpenCloneFromGitHubDialog,
            if locale == Locale::Tr {
                "GitHub'dan Klonla (Kendi / Org / Yıldızlı)..."
            } else {
                "Clone from GitHub (Owned / Org / Starred)..."
            },
            s.rail_github,
            None,
        ),
        (
            CommandId::OpenPublishGitHubDialog,
            if locale == Locale::Tr {
                "Yerel Depoyu GitHub'a Yayınla (Publish to GitHub)..."
            } else {
                "Publish Local Repository to GitHub..."
            },
            s.rail_github,
            None,
        ),
        (
            CommandId::OpenCreatePrDialog,
            if locale == Locale::Tr {
                "Pull Request Oluştur..."
            } else {
                "Create Pull Request..."
            },
            s.tab_prs,
            None,
        ),
        (
            CommandId::SyncActiveFork,
            if locale == Locale::Tr {
                "Fork'u Upstream ile Eşitle (Sync Fork)"
            } else {
                "Sync Fork with Upstream"
            },
            s.rail_github,
            None,
        ),
        (
            CommandId::ViewRepoOnGitHub,
            if locale == Locale::Tr {
                "Depoyu GitHub'da Görüntüle"
            } else {
                "View Repository on GitHub"
            },
            s.rail_github,
            None,
        ),
        (
            CommandId::ViewBranchOnGitHub,
            if locale == Locale::Tr {
                "Aktif Branch'i GitHub'da Görüntüle"
            } else {
                "View Active Branch on GitHub"
            },
            s.rail_github,
            None,
        ),
        (
            CommandId::ViewCommitOnGitHub,
            if locale == Locale::Tr {
                "Seçili Commit'i GitHub'da Görüntüle"
            } else {
                "View Selected Commit on GitHub"
            },
            s.rail_github,
            None,
        ),
        // Advanced Cockpit Commands
        (
            CommandId::OpenCreateGroupDialog,
            if locale == Locale::Tr {
                "Yeni Depo Grubu Oluştur..."
            } else {
                "Create Repository Group..."
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::ScanNestedReposActive,
            if locale == Locale::Tr {
                "İç İçe (Nested) Alt Depoları Tara"
            } else {
                "Scan Nested Sub-Repositories"
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::BulkSync(BulkOp::Fetch, BulkScope::All),
            if locale == Locale::Tr {
                "Tüm Depoları Fetch Et"
            } else {
                "Fetch All Repositories"
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::BulkSync(BulkOp::Pull, BulkScope::All),
            if locale == Locale::Tr {
                "Tüm Depoları Pull Et"
            } else {
                "Pull All Repositories"
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::BulkSync(BulkOp::Push, BulkScope::All),
            if locale == Locale::Tr {
                "Push Bekleyen Tüm Depoları Push Et"
            } else {
                "Push All Repositories With Unpushed Commits"
            },
            s.tab_repos,
            None,
        ),
        (
            CommandId::OpenCreateWorktreeDialog,
            if locale == Locale::Tr {
                "Yeni Git Worktree Oluştur..."
            } else {
                "Create Git Worktree..."
            },
            s.tab_worktrees,
            None,
        ),
        (
            CommandId::PruneWorktrees,
            if locale == Locale::Tr {
                "Eski Worktree Kayıtlarını Temizle (Prune)"
            } else {
                "Prune Stale Worktrees"
            },
            s.tab_worktrees,
            None,
        ),
        (
            CommandId::OpenConflictResolver(None),
            if locale == Locale::Tr {
                "3 Yollu Çakışma Çözücüyü Aç"
            } else {
                "Open 3-Way Conflict Resolver"
            },
            if locale == Locale::Tr {
                "Çakışmalar"
            } else {
                "Conflicts"
            },
            None,
        ),
        (
            CommandId::OpenMergeDialog(None),
            if locale == Locale::Tr {
                "Branch Birleştir (Merge)..."
            } else {
                "Merge Branch..."
            },
            "Git",
            None,
        ),
        (
            CommandId::OpenSaveStashDialog,
            if locale == Locale::Tr {
                "Değişiklikleri Stash Olarak Kaydet..."
            } else {
                "Save Changes to Stash..."
            },
            s.tab_stashes,
            None,
        ),
        (
            CommandId::OpenShelveFilesDialog,
            if locale == Locale::Tr {
                "Seçili Dosyaları Patch Shelf'e Rafa Kaldır..."
            } else {
                "Shelve Selected Files to Patch Shelf..."
            },
            s.tab_stashes,
            None,
        ),
        (
            CommandId::OpenCompareTab {
                left: "HEAD~1".to_string(),
                right: "HEAD".to_string(),
            },
            if locale == Locale::Tr {
                "Revizyonları Karşılaştır (Compare)"
            } else {
                "Compare Revisions"
            },
            if locale == Locale::Tr {
                "Karşılaştır"
            } else {
                "Compare"
            },
            None,
        ),
        (
            CommandId::OpenRepoManageTab,
            if locale == Locale::Tr {
                "Depo Yönetimi: Remote, Git LFS ve Submodule"
            } else {
                "Repo Management: Remotes, Git LFS & Submodules"
            },
            if locale == Locale::Tr { "Depo" } else { "Repo" },
            None,
        ),
        (
            CommandId::OpenShortcutsDialog,
            if locale == Locale::Tr {
                "Klavye Kısayolları Kılavuzu"
            } else {
                "Keyboard Shortcuts Guide"
            },
            if locale == Locale::Tr {
                "Yardım"
            } else {
                "Help"
            },
            Some("secondary-/"),
        ),
        (
            CommandId::OpenAboutDialog,
            if locale == Locale::Tr {
                "GitRust Hakkında"
            } else {
                "About GitRust"
            },
            if locale == Locale::Tr {
                "Yardım"
            } else {
                "Help"
            },
            None,
        ),
    ];

    specs
        .iter()
        .map(|(id, title, cat, shortcut)| PickerRow {
            id: id.clone(),
            primary: (*title).to_string(),
            secondary: Some((*cat).to_string()),
            badge: None,
            shortcut: shortcut.map(format_keystroke_for_platform),
            active: false,
        })
        .collect()
}

/// Builds repository picker rows ordered by MRU `recent_repos` recency, falling back to the
/// registry order for repositories not yet in `recent_repos`.
pub fn build_repo_picker_rows(
    repos: &[RepoSummary],
    recent_repos: &[String],
    active_repo_idx: usize,
) -> Vec<PickerRow> {
    let normalize = |raw: &str| -> String {
        raw.trim()
            .trim_end_matches(['/', '\\'])
            .replace('\\', "/")
            .to_ascii_lowercase()
    };
    let normalized_recent: Vec<String> = recent_repos.iter().map(|p| normalize(p)).collect();

    let mut ordered: Vec<(usize, usize)> = repos
        .iter()
        .enumerate()
        .map(|(idx, repo)| {
            let norm = normalize(&repo.path);
            let rank = normalized_recent
                .iter()
                .position(|r| *r == norm)
                .unwrap_or(usize::MAX);
            (rank, idx)
        })
        .collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    ordered
        .into_iter()
        .map(|(_, idx)| {
            let r = &repos[idx];
            PickerRow {
                id: CommandId::SwitchRepo(idx),
                primary: r.name.clone(),
                secondary: Some(r.path.clone()),
                badge: Some(r.active_branch.clone()),
                shortcut: None,
                active: idx == active_repo_idx,
            }
        })
        .collect()
}

/// Builds branch picker rows (`HEAD`, local, and remote-only branches) in tier order.
///
/// Tags are intentionally excluded from the branch switcher, and remote branches that already
/// correspond to an existing local/`HEAD` branch (either via tracked upstream or matching branch
/// name) are deduplicated so the same branch is never shown as both local and remote.
pub fn build_branch_picker_rows(branches: &[BranchEntry], locale: Locale) -> Vec<PickerRow> {
    build_branch_picker_rows_with_remotes(branches, &[], locale)
}

/// Same as [`build_branch_picker_rows`], using `remotes_longest_first` so remote names containing
/// `/` (such as `team/origin`) are split accurately when deduplicating against local branches.
pub fn build_branch_picker_rows_with_remotes(
    branches: &[BranchEntry],
    remotes_longest_first: &[String],
    locale: Locale,
) -> Vec<PickerRow> {
    let mut local_names: HashSet<&str> = HashSet::new();
    let mut tracked_upstreams: HashSet<&str> = HashSet::new();
    for b in branches {
        if matches!(b.kind, RefKind::Head | RefKind::Local) {
            local_names.insert(b.name.as_str());
            if let Some(up) = b.upstream.as_deref() {
                tracked_upstreams.insert(up);
            }
        }
    }

    let tier = |kind: RefKind| match kind {
        RefKind::Head => 0_u8,
        RefKind::Local => 1_u8,
        RefKind::Remote => 2_u8,
        RefKind::Tag => 3_u8,
    };
    let mut ordered: Vec<(u8, usize)> = branches
        .iter()
        .enumerate()
        .filter(|(_, b)| match b.kind {
            RefKind::Tag => false,
            RefKind::Head | RefKind::Local => true,
            RefKind::Remote => {
                if tracked_upstreams.contains(b.name.as_str()) {
                    return false;
                }
                split_remote_ref_with_remotes(&b.name, remotes_longest_first)
                    .is_none_or(|(_, suffix)| !local_names.contains(suffix))
            }
        })
        .map(|(idx, b)| (tier(b.kind), idx))
        .collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    ordered
        .into_iter()
        .map(|(_, idx)| {
            let b = &branches[idx];
            let badge = match b.kind {
                RefKind::Head => "HEAD",
                RefKind::Local => {
                    if locale == Locale::Tr {
                        "yerel"
                    } else {
                        "local"
                    }
                }
                RefKind::Remote => {
                    if locale == Locale::Tr {
                        "uzak"
                    } else {
                        "remote"
                    }
                }
                RefKind::Tag => unreachable!("tags are filtered out of branch picker"),
            };
            PickerRow {
                id: CommandId::CheckoutBranch(b.name.clone()),
                primary: b.name.clone(),
                secondary: b.upstream.clone(),
                badge: Some(badge.to_string()),
                shortcut: None,
                active: b.kind == RefKind::Head,
            }
        })
        .collect()
}

/// Filters and fuzzy-ranks [`PickerRow`] indices against `query`, searching `primary`,
/// `secondary` (category/path/upstream), `badge`, and `shortcut` while ranking primary matches
/// highest and preserving original order when `query` is empty.
pub fn filter_picker_row_indices(query: &str, rows: &[PickerRow]) -> Vec<usize> {
    let prepared = PreparedQuery::new(query);
    if prepared.is_empty() {
        return (0..rows.len()).collect();
    }

    let mut scored: Vec<(usize, i32)> = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, row)| {
            let mut best: Option<i32> = None;
            let update_best = |best: &mut Option<i32>, score: i32| {
                *best = Some(best.map_or(score, |prev| prev.max(score)));
            };

            if let Some(m) = prepared.match_candidate(&row.primary) {
                update_best(&mut best, m.score + 40);
            }
            if let Some(sec) = row.secondary.as_deref()
                && let Some(m) = prepared.match_candidate(sec)
            {
                update_best(&mut best, m.score);
            }
            if let Some(badge) = row.badge.as_deref()
                && let Some(m) = prepared.match_candidate(badge)
            {
                update_best(&mut best, m.score - 5);
            }
            if let Some(sc) = row.shortcut.as_deref()
                && let Some(m) = prepared.match_candidate(sc)
            {
                update_best(&mut best, m.score - 10);
            }

            if best.is_none() {
                let mut combined = row.primary.clone();
                if let Some(sec) = row.secondary.as_deref() {
                    combined.push(' ');
                    combined.push_str(sec);
                }
                if let Some(badge) = row.badge.as_deref() {
                    combined.push(' ');
                    combined.push_str(badge);
                }
                if let Some(sc) = row.shortcut.as_deref() {
                    combined.push(' ');
                    combined.push_str(sc);
                }
                if let Some(m) = prepared.match_candidate(&combined) {
                    update_best(&mut best, m.score - 20);
                } else if let Some(sec) = row.secondary.as_deref() {
                    let reversed = format!("{sec} {}", row.primary);
                    if let Some(m) = prepared.match_candidate(&reversed) {
                        update_best(&mut best, m.score - 20);
                    }
                }
            }

            best.map(|score| (idx, score))
        })
        .collect();

    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    scored.into_iter().map(|(idx, _)| idx).collect()
}

/// Filters and fuzzy-ranks [`PickerRow`] entries against `query`.
pub fn filter_picker_rows<'a>(query: &str, rows: &'a [PickerRow]) -> Vec<&'a PickerRow> {
    filter_picker_row_indices(query, rows)
        .into_iter()
        .map(|idx| &rows[idx])
        .collect()
}

/// Selects the exact working-tree entries targeted by the bulk Discard dialog.
///
/// - In [`StagingMode::Unified`], only files explicitly checked in `selection` are included
///   (`scope_is_selected = true`), preventing accidental whole-repository wipes.
/// - In [`StagingMode::Classic`], all unstaged or untracked working-tree entries are included
///   (`scope_is_selected = false`), so the dialog can honestly describe the full unstaged scope.
pub fn select_entries_for_discard(
    staging_mode: StagingMode,
    entries: &[StatusEntry],
    selection: &UnifiedSelection,
) -> (Vec<StatusEntry>, bool) {
    match staging_mode {
        StagingMode::Unified => (
            entries
                .iter()
                .filter(|e| selection.is_selected(&e.path))
                .cloned()
                .collect(),
            true,
        ),
        StagingMode::Classic => (
            entries
                .iter()
                .filter(|e| e.has_unstaged() || e.is_untracked)
                .cloned()
                .collect(),
            false,
        ),
    }
}

/// Builds a standardized destructive/remote confirmation dialog spec.
pub fn build_confirm_dialog(locale: Locale, action: CommandId) -> ConfirmDialogSpec {
    match action {
        CommandId::DiscardChangesConfirm => ConfirmDialogSpec {
            severity: ConfirmSeverity::Danger,
            title: if locale == Locale::Tr {
                "Değişiklikleri Geri Al".to_string()
            } else {
                "Discard Local Changes".to_string()
            },
            message: if locale == Locale::Tr {
                "Seçili dosyalardaki kaydedilmemiş çalışma ağacı değişiklikleri kalıcı olarak silinecektir."
                    .to_string()
            } else {
                "Uncommitted working tree changes in the selected files will be permanently discarded."
                    .to_string()
            },
            target_summary: Some(if locale == Locale::Tr {
                "Çalışma Ağacı → HEAD".to_string()
            } else {
                "Working Tree → HEAD".to_string()
            }),
            safety_note: Some(if locale == Locale::Tr {
                "İpucu: Geri dönebilmek için öncesinde Stash alabilirsiniz.".to_string()
            } else {
                "Tip: Create a Stash first if you may need these edits later.".to_string()
            }),
            confirm_label: if locale == Locale::Tr {
                "Değişiklikleri Sil".to_string()
            } else {
                "Discard Changes".to_string()
            },
            on_confirm: CommandId::DiscardChangesConfirm,
        },
        CommandId::ForcePushLeaseConfirm | CommandId::PushActive => ConfirmDialogSpec {
            severity: ConfirmSeverity::Warning,
            title: if locale == Locale::Tr {
                "Uzak Depoya Push Onayı".to_string()
            } else {
                "Confirm Push to Remote".to_string()
            },
            message: if locale == Locale::Tr {
                "Yerel commit'ler uzak branch'e gönderilecek. Hedef remote ve branch bilgisini doğrulayın."
                    .to_string()
            } else {
                "Local commits will be pushed to the remote branch. Verify the target remote and branch below."
                    .to_string()
            },
            target_summary: Some(if locale == Locale::Tr {
                "Aktif uzak dal (güvenli fast-forward / --force-with-lease)".to_string()
            } else {
                "Active remote tracking branch (safe fast-forward / --force-with-lease)".to_string()
            }),
            safety_note: Some(if locale == Locale::Tr {
                "Güvenlik: Yalnızca --force-with-lease ile kilitli gönderim desteklenir."
                    .to_string()
            } else {
                "Safety: Force updates always lock to the previewed tracking OID via --force-with-lease."
                    .to_string()
            }),
            confirm_label: if locale == Locale::Tr {
                "Push Et".to_string()
            } else {
                "Push Now".to_string()
            },
            on_confirm: CommandId::PushActive,
        },
        other => ConfirmDialogSpec {
            severity: ConfirmSeverity::Info,
            title: if locale == Locale::Tr {
                "İşlemi Onayla".to_string()
            } else {
                "Confirm Action".to_string()
            },
            message: if locale == Locale::Tr {
                "Bu Git işlemini yürütmek istediğinize emin misiniz?".to_string()
            } else {
                "Are you sure you want to proceed with this Git operation?".to_string()
            },
            target_summary: None,
            safety_note: None,
            confirm_label: UiStrings::for_locale(locale).confirm_proceed.to_string(),
            on_confirm: other,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_palette_fuzzy_finds_shortcuts_in_both_languages() {
        let en_items = build_command_palette_items(Locale::En);
        let en_hits = filter_picker_rows("branch", &en_items);
        assert!(!en_hits.is_empty());

        let tr_items = build_command_palette_items(Locale::Tr);
        let tr_hits = filter_picker_rows("tema", &tr_items);
        assert!(!tr_hits.is_empty());
        assert_eq!(tr_hits[0].id, CommandId::CycleTheme);
    }

    #[test]
    fn confirm_dialog_assigns_proper_severity() {
        let discard = build_confirm_dialog(Locale::Tr, CommandId::DiscardChangesConfirm);
        assert_eq!(discard.severity, ConfirmSeverity::Danger);
        assert!(discard.safety_note.is_some());

        let push = build_confirm_dialog(Locale::En, CommandId::PushActive);
        assert_eq!(push.severity, ConfirmSeverity::Warning);

        let generic = build_confirm_dialog(Locale::En, CommandId::PruneWorktrees);
        assert_eq!(generic.severity, ConfirmSeverity::Info);
        assert_eq!(generic.on_confirm, CommandId::PruneWorktrees);
    }

    #[test]
    fn context_menu_item_builders_set_enabled_subtitle_checked_and_submenu() {
        let act = ContextMenuItem::action(
            CommandId::FetchActive,
            "Fetch",
            Some("Ctrl+F".to_string()),
            false,
        );
        assert!(matches!(
            act,
            ContextMenuItem::Action {
                enabled: true,
                subtitle: None,
                checked: None,
                danger: false,
                ..
            }
        ));

        let disabled =
            ContextMenuItem::disabled_action(CommandId::PushActive, "Push", "No remote configured");
        assert!(matches!(
            disabled,
            ContextMenuItem::Action {
                enabled: false,
                subtitle: Some(_),
                ..
            }
        ));

        let checked = ContextMenuItem::checked_action(CommandId::ToggleSidebar, "Sidebar", true);
        assert!(matches!(
            checked,
            ContextMenuItem::Action {
                checked: Some(true),
                ..
            }
        ));

        let sub = ContextMenuItem::submenu("More Actions", vec![act]);
        assert!(matches!(sub, ContextMenuItem::Submenu { items, .. } if items.len() == 1));
    }

    #[test]
    fn context_menu_bounds_clamp_right_edge_and_flip_above_near_bottom() {
        let items = vec![
            ContextMenuItem::Header("Branch".to_string()),
            ContextMenuItem::action(CommandId::FetchActive, "Fetch", None, false),
            ContextMenuItem::disabled_action(
                CommandId::PushActive,
                "Push",
                "Disabled while detached HEAD",
            ),
            ContextMenuItem::Separator,
            ContextMenuItem::checked_action(CommandId::ToggleSidebar, "Show Sidebar", true),
            ContextMenuItem::submenu("Advanced", vec![]),
        ];

        // Anchor near bottom-right corner of a 1000x600 viewport.
        let bounds = compute_context_menu_bounds(980.0, 580.0, 1000.0, 600.0, &items);
        assert!(
            bounds.x + bounds.width <= 1000.0 - 9.9,
            "menu must stay inside right viewport edge: {bounds:?}"
        );
        assert!(
            bounds.y < 580.0,
            "menu near bottom edge must flip upward: {bounds:?}"
        );
        assert!(bounds.y >= 10.0);

        // Anchor near top-left corner stays clamped to margin.
        let tl = compute_context_menu_bounds(-20.0, -10.0, 1000.0, 600.0, &items);
        assert!((tl.x - 10.0).abs() < 0.01);
        assert!((tl.y - 10.0).abs() < 0.01);
    }

    #[test]
    fn command_palette_includes_shortcuts_and_about_in_both_locales() {
        for locale in [Locale::En, Locale::Tr] {
            let items = build_command_palette_items(locale);
            assert!(items.iter().any(|r| r.id == CommandId::OpenShortcutsDialog));
            assert!(items.iter().any(|r| r.id == CommandId::OpenAboutDialog));
            assert!(items.iter().any(|r| r.id == CommandId::OpenSettings));
            assert!(items.iter().any(|r| r.id == CommandId::CheckForUpdates));
        }
    }

    #[test]
    fn active_overlay_modal_variants_carry_isolated_input_state() {
        #[cfg(not(feature = "gui"))]
        {
            let repo_modal = ActiveOverlay::RepoDialog {
                mode: RepoDialogMode::CloneUrl,
                primary_input: "https://example.com/a.git".to_string(),
                secondary_input: "/tmp/a".to_string(),
                auto_inferred_dir: Some("a".to_string()),
                dest_edited: false,
            };
            let group_modal = ActiveOverlay::GroupDialog {
                rename_id: None,
                name_input: "Backend".to_string(),
            };
            assert!(matches!(repo_modal, ActiveOverlay::RepoDialog { .. }));
            assert!(matches!(group_modal, ActiveOverlay::GroupDialog { .. }));
        }
    }

    #[test]
    fn context_menu_bounds_handle_tiny_viewports_and_empty_item_lists() {
        let empty = compute_context_menu_bounds(100.0, 100.0, 800.0, 600.0, &[]);
        assert!(empty.width >= 244.0);
        assert!(empty.x >= 10.0);
        assert!(empty.y >= 10.0);

        let tiny = compute_context_menu_bounds(
            180.0,
            180.0,
            220.0,
            220.0,
            &[ContextMenuItem::action(
                CommandId::FetchActive,
                "A very long context menu item label that must clamp",
                Some("Ctrl+Shift+F".to_string()),
                false,
            )],
        );
        assert!(tiny.width <= 200.0);
        assert!(tiny.x >= 10.0);
        assert!(tiny.y >= 10.0);
    }

    #[test]
    fn confirm_dialog_preserves_localized_labels_across_locales() {
        let en = build_confirm_dialog(Locale::En, CommandId::DiscardChangesConfirm);
        let tr = build_confirm_dialog(Locale::Tr, CommandId::DiscardChangesConfirm);
        assert_eq!(en.severity, ConfirmSeverity::Danger);
        assert_eq!(tr.severity, ConfirmSeverity::Danger);
        assert_ne!(en.title, tr.title);
        assert!(en.safety_note.is_some());
        assert!(tr.safety_note.is_some());
    }

    #[test]
    fn select_entries_for_discard_scopes_unified_to_checked_and_classic_to_unstaged() {
        use gitrust_core::FileStatusKind;

        let entries = vec![
            StatusEntry {
                path: "tracked_selected.rs".to_string(),
                orig_path: None,
                index_status: None,
                worktree_status: Some(FileStatusKind::Modified),
                is_untracked: false,
                is_conflicted: false,
            },
            StatusEntry {
                path: "tracked_unselected.rs".to_string(),
                orig_path: None,
                index_status: None,
                worktree_status: Some(FileStatusKind::Modified),
                is_untracked: false,
                is_conflicted: false,
            },
            StatusEntry {
                path: "staged_only.rs".to_string(),
                orig_path: None,
                index_status: Some(FileStatusKind::Modified),
                worktree_status: None,
                is_untracked: false,
                is_conflicted: false,
            },
            StatusEntry {
                path: "untracked.tmp".to_string(),
                orig_path: None,
                index_status: None,
                worktree_status: None,
                is_untracked: true,
                is_conflicted: false,
            },
        ];

        let mut selection = UnifiedSelection::default();
        selection.toggle_file("tracked_selected.rs");

        let (unified_targets, is_selected_scope) =
            select_entries_for_discard(StagingMode::Unified, &entries, &selection);
        assert!(is_selected_scope);
        assert_eq!(unified_targets.len(), 1);
        assert_eq!(unified_targets[0].path, "tracked_selected.rs");

        let (classic_targets, is_selected_scope) =
            select_entries_for_discard(StagingMode::Classic, &entries, &selection);
        assert!(!is_selected_scope);
        let classic_paths: Vec<&str> = classic_targets.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            classic_paths,
            vec![
                "tracked_selected.rs",
                "tracked_unselected.rs",
                "untracked.tmp"
            ]
        );
    }

    #[test]
    fn command_palette_entries_have_non_empty_labels_and_descriptions() {
        for locale in [Locale::En, Locale::Tr] {
            let items = build_command_palette_items(locale);
            assert!(items.len() >= 15);
            for item in &items {
                assert!(!item.primary.trim().is_empty());
                if let Some(sec) = &item.secondary {
                    assert!(!sec.trim().is_empty());
                }
            }
        }
    }

    #[test]
    fn filter_picker_rows_matches_secondary_shortcut_and_combined_fields() {
        let items = build_command_palette_items(Locale::En);
        // Category (`secondary`) match: "Help" should find About & Shortcuts.
        let by_category = filter_picker_rows("Help", &items);
        assert!(
            by_category
                .iter()
                .any(|r| r.id == CommandId::OpenAboutDialog)
        );
        assert!(
            by_category
                .iter()
                .any(|r| r.id == CommandId::OpenShortcutsDialog)
        );

        // Shortcut match: platform-formatted shortcut for OpenShortcutsDialog (`Ctrl+/` or `Cmd+/`).
        let shortcuts_row = items
            .iter()
            .find(|r| r.id == CommandId::OpenShortcutsDialog)
            .expect("shortcuts item");
        let sc = shortcuts_row.shortcut.as_deref().expect("shortcut badge");
        let by_shortcut = filter_picker_rows(sc, &items);
        assert!(
            by_shortcut
                .iter()
                .any(|r| r.id == CommandId::OpenShortcutsDialog),
            "expected shortcut query `{sc}` to match OpenShortcutsDialog"
        );

        // Combined cross-field match ("Help About").
        let combined = filter_picker_rows("Help About", &items);
        assert!(
            combined.iter().any(|r| r.id == CommandId::OpenAboutDialog),
            "expected cross-field query to match OpenAboutDialog"
        );
    }

    #[test]
    fn repo_picker_orders_by_recent_repos_mru() {
        let make_repo = |name: &str, path: &str| RepoSummary {
            worktree_id: None,
            path_revision: gitrust_core::PathRevision(0),
            common_dir: None,
            name: name.to_string(),
            path: path.to_string(),
            active_branch: "main".to_string(),
            linked_worktree: None,
            upstream: None,
            ahead: 0,
            behind: 0,
            dirty_count: 0,
            last_fetched: None,
            is_missing: false,
            is_real_repo: true,
        };
        let repos = vec![
            make_repo("alpha", r"C:\Code\alpha"),
            make_repo("beta", r"C:\Code\beta"),
            make_repo("gamma", r"C:\Code\gamma"),
            make_repo("delta", r"C:\Code\delta"),
        ];
        let recent = vec!["c:/code/gamma/".to_string(), r"C:\Code\alpha".to_string()];

        let rows = build_repo_picker_rows(&repos, &recent, 2);
        let names: Vec<&str> = rows.iter().map(|r| r.primary.as_str()).collect();
        assert_eq!(names, vec!["gamma", "alpha", "beta", "delta"]);
        assert_eq!(rows[0].id, CommandId::SwitchRepo(2));
        assert!(rows[0].active);
        assert_eq!(rows[1].id, CommandId::SwitchRepo(0));
    }

    #[test]
    fn branch_picker_excludes_tags_and_deduplicates_remote_counterparts() {
        let make_branch = |name: &str, kind: RefKind, upstream: Option<&str>| BranchEntry {
            name: name.to_string(),
            kind,
            favorite: false,
            ahead: 0,
            behind: 0,
            upstream: upstream.map(str::to_string),
            upstream_gone: false,
            worktree_path: None,
        };
        let branches = vec![
            make_branch("v3.4.7", RefKind::Tag, None),
            make_branch("v3.4.6", RefKind::Tag, None),
            make_branch("origin/main", RefKind::Remote, None),
            make_branch("origin/rust-rewrite", RefKind::Remote, None),
            make_branch("origin/dev", RefKind::Remote, None),
            make_branch("origin/custom-remote", RefKind::Remote, None),
            make_branch("dev", RefKind::Local, None),
            make_branch("local-alias", RefKind::Local, Some("origin/custom-remote")),
            make_branch("main", RefKind::Head, Some("origin/main")),
        ];

        let rows = build_branch_picker_rows(&branches, Locale::En);
        let summary: Vec<(&str, Option<&str>, Option<&str>)> = rows
            .iter()
            .map(|r| {
                (
                    r.primary.as_str(),
                    r.secondary.as_deref(),
                    r.badge.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("main", Some("origin/main"), Some("HEAD")),
                ("dev", None, Some("local")),
                ("local-alias", Some("origin/custom-remote"), Some("local")),
                ("origin/rust-rewrite", None, Some("remote")),
            ]
        );
        assert!(rows[0].active);
        assert!(!rows[1].active);

        // Slashed remote names (`team/origin`) deduplicate accurately when remotes are provided.
        let slashed_branches = vec![
            make_branch("main", RefKind::Head, None),
            make_branch("team/origin/main", RefKind::Remote, None),
            make_branch("team/origin/feat/new", RefKind::Remote, None),
        ];
        let remotes = vec!["team/origin".to_string(), "origin".to_string()];
        let slashed_rows =
            build_branch_picker_rows_with_remotes(&slashed_branches, &remotes, Locale::Tr);
        let slashed_summary: Vec<(&str, Option<&str>)> = slashed_rows
            .iter()
            .map(|r| (r.primary.as_str(), r.badge.as_deref()))
            .collect();
        assert_eq!(
            slashed_summary,
            vec![
                ("main", Some("HEAD")),
                ("team/origin/feat/new", Some("uzak")),
            ]
        );
    }

    #[test]
    fn context_menu_item_offset_y_accounts_for_headers_separators_and_subtitles() {
        let items = vec![
            ContextMenuItem::Header("Branch Actions".to_string()),
            ContextMenuItem::Separator,
            ContextMenuItem::disabled_action(
                CommandId::UndoLastCommit,
                "Disabled",
                "Explanation subtitle",
            ),
            ContextMenuItem::submenu("More", vec![]),
        ];
        // 5px padding + (20+1) header + (7+1) separator + (38+1) subtitle action = 73px
        let y = estimate_context_menu_item_offset_y(&items, 3);
        assert!((y - 73.0).abs() < 0.01, "expected 73.0px, got {y}");
    }
}
