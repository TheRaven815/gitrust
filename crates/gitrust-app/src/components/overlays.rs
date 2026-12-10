//! Floating UI overlays for `GitRust`:
//! - Fuzzy-search **Command Palette** (`Ctrl+Shift+P`)
//! - Quick-switch **Repo Picker** (`Ctrl+O`) and **Branch Picker** (`Ctrl+T`) popovers
//! - Right-click **Context Menu**
//! - **Confirmation Dialog** framework for destructive and remote Git operations

use gitrust_core::{
    BatchFetchItemResult, CiStatusSummary, CommitPreview, CommitRequest, DiscoveredRepo,
    GitHubRepoCategory, HistoryScope, Locale, MergeMode, MergePreview, PullStrategy, PushPlan,
    RebasePlanEntry, RebasePreview, ResetMode, ResetPreview, WorktreeId, WorktreeSyncPlan,
    WorktreeSyncStrategy,
};

use crate::fuzzy::rank_fuzzy;
use crate::keymap::format_keystroke_for_platform;
use crate::strings::UiStrings;
use crate::workspace::model::CenterTab;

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
    OpenPullStrategyDialog,
    ExecutePull(PullStrategy),
    OpenSmartPushDialog(Option<String>),
    ExecuteSmartPush {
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
    BatchFetchGroup(i64),
    BatchFetchParentAndNested(WorktreeId),
    BatchFetchAllRepos,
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
    },
    Separator,
}

/// Floating context menu state anchored at window coordinates `(x, y)`.
#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub x: f32,
    pub y: f32,
    pub items: Vec<ContextMenuItem>,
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
    },
    QuickPicker {
        kind: QuickPickerKind,
        query: String,
        selected_row: usize,
    },
    ContextMenu(ContextMenuState),
    ConfirmDialog(ConfirmDialogSpec),
    RepoDialog {
        mode: RepoDialogMode,
    },
    PullStrategyDialog {
        selected: PullStrategy,
        behind: u32,
        branch: String,
    },
    SmartPushDialog {
        plan: PushPlan,
        force_with_lease: bool,
        up_to_commit: Option<String>,
    },
    BranchDialog {
        mode: BranchDialogMode,
    },
    PushTagDialog {
        tag: String,
        selected_remote: String,
    },
    GitHubAuthDialog {
        tab: GitHubAuthTab,
        device_flow: Option<ActiveDeviceFlow>,
        busy: bool,
        error: Option<String>,
    },
    CloneFromGitHubDialog {
        category: Option<GitHubRepoCategory>,
        use_ssh: bool,
    },
    PublishGitHubDialog {
        private: bool,
        use_ssh: bool,
        busy: bool,
    },
    CreatePrDialog {
        draft: bool,
        busy: bool,
    },
    CiChecksDialog {
        summary: CiStatusSummary,
    },
    // Advanced Operation Modals
    GroupDialog {
        rename_id: Option<i64>,
    },
    NestedReposConfirmDialog {
        parent_worktree_id: WorktreeId,
        parent_name: String,
        discovered: Vec<DiscoveredRepo>,
        selected: Vec<bool>,
        truncated: bool,
    },
    BatchFetchDialog {
        title: String,
        running: bool,
        results: Vec<BatchFetchItemResult>,
    },
    CreateWorktreeDialog {
        create_new_branch: bool,
    },
    WorktreeSyncDialog {
        plan: WorktreeSyncPlan,
        selected_strategy: WorktreeSyncStrategy,
        use_remote_main: bool,
    },
    MergeDialog {
        preview: MergePreview,
        mode: MergeMode,
    },
    RebaseDialog {
        preview: RebasePreview,
        autostash: bool,
    },
    InteractiveRebaseDialog {
        base_ref: String,
        entries: Vec<RebasePlanEntry>,
        editing_msg_idx: Option<usize>,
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
    },
    StashBranchDialog {
        stash_ref: String,
    },
    ShelveFilesDialog {
        revert_working_tree: bool,
    },
    RemoteDialog {
        editing_name: Option<String>,
    },
    UnsavedChangesDialog {
        file_path: String,
        pending: PendingDirtyAction,
    },
    CommitReviewDialog {
        preview: CommitPreview,
        request: Box<CommitRequest>,
        and_push: bool,
    },
    ExtractCommitFileDialog {
        commit_sha: String,
        path: String,
    },
    AppUpdateDialog,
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
            CommandId::BatchFetchAllRepos,
            if locale == Locale::Tr {
                "Tüm Depoları Toplu Fetch Et"
            } else {
                "Batch Fetch All Repositories"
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
            "Conflicts",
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
            "Compare",
            None,
        ),
        (
            CommandId::OpenRepoManageTab,
            if locale == Locale::Tr {
                "Depo Yönetimi: Remote, Git LFS ve Submodule"
            } else {
                "Repo Management: Remotes, Git LFS & Submodules"
            },
            "Repo",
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

/// Filters and fuzzy-ranks [`PickerRow`] entries against `query`.
pub fn filter_picker_rows<'a>(query: &str, rows: &'a [PickerRow]) -> Vec<&'a PickerRow> {
    rank_fuzzy(query, rows, |row| row.primary.as_str())
        .into_iter()
        .map(|(idx, _)| &rows[idx])
        .collect()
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
            target_summary: Some("Working Tree → HEAD".to_string()),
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
            target_summary: Some("origin/main (safe fast-forward)".to_string()),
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
    }
}
