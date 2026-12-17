//! `gitrust-core` — Headless pure-Rust Git engine, platform hardening, async runtime,
//! SQLite registry, preferences, and TR/EN localization layer for `GitRust`.

#![cfg_attr(test, allow(unknown_lints, clippy::assert_is_empty))]

pub mod advanced_git;
pub mod analysis;
pub mod commit;
pub mod conflicts;
pub mod diff;
pub mod diff_apply;
pub mod error;
pub mod git_cli;
pub mod git_env;
pub mod github_api;
pub mod github_auth;
pub mod highlight;
pub mod history;
pub mod history_ops;
pub mod i18n;
pub mod markdown;
pub mod ownership;
pub mod perf;
pub mod platform;
pub mod preferences;
pub mod project_files;
pub mod proxy;
pub mod registry;
pub mod remote_sync;
pub mod repo_mgmt;
pub mod repo_ops;
pub mod runtime;
pub mod security;
pub mod staging;
pub mod stash_shelf;
pub mod state_stamp;
pub mod status;
pub mod updater;
pub mod watcher;
pub mod worktree;
pub mod worktree_ops;
pub mod wsl;

pub use advanced_git::{
    AdvancedOpOutcome, CherryPickOptions, InteractiveRebasePlan, MergeMode, MergePreview,
    RebaseAction, RebasePlanEntry, RebasePreview, ResetMode, ResetPreview,
    build_rebase_todo_script, checkout_and_rebase, execute_cherry_pick, execute_interactive_rebase,
    execute_merge, execute_rebase, execute_reset, execute_revert, load_interactive_rebase_entries,
    load_interactive_rebase_plan, preview_merge, preview_rebase, preview_reset,
};
pub use analysis::{
    BlameLine, CompareSummary, CompareTarget, EditorGutterHunk, FileGutterDiff, GutterMarkerKind,
    MultiCommitSummary, ProjectFileEntry, compare_revisions, load_compare_file_diff,
    load_file_blame, load_file_gutter_diff, load_file_history, load_multi_commit_file_diff,
    load_multi_commit_summary, parse_blame_porcelain, read_project_file, rollback_hunk_in_text,
    write_project_file,
};
pub use conflicts::{
    BlockSideChoice, ConflictBlock, ConflictKind, ConflictResolution, InProgressOpKind,
    InProgressOpState, OpRecoveryOutcome, ThreeWayConflict, abort_in_progress_op,
    continue_in_progress_op, detect_in_progress_op, has_conflict_markers, is_reftable_repo,
    list_conflicted_files, load_three_way_conflict, resolve_conflict, resolve_conflict_block,
    resolve_next_conflict_block, skip_in_progress_op, unresolved_conflict_blocks,
};

pub use commit::{
    CONVENTIONAL_PREFIXES, CommitPreview, CommitRequest, CommitResult, CommitScope,
    RecentCommitMessage, SummaryGuide, SummaryLengthStatus, UndoneCommit,
    apply_conventional_prefix, create_commit, ensure_ordinary_commit, evaluate_summary_guide,
    format_commit_message, prepare_commit_preview, recent_commit_messages, undo_last_commit,
};
pub use diff::{
    BridgeBand, ComputedDiff, DEFAULT_MAX_DIFF_BYTES, DEFAULT_MAX_DIFF_LINES, DiffHunkMeta,
    DiffOptions, DiffTone, DiffViewMode, ImageDiffData, InlineSpan, MAX_FULL_CONTEXT_BYTES,
    OverviewMarker, SplitDiffRow, UnifiedDiffRow, compute_inline_word_diff, is_image_path,
    load_commit_file_diff, load_commit_file_diff_against_parent, load_working_diff,
    parse_unified_diff,
};
pub use diff_apply::{
    BlockApplyMode, BlockUndoStack, MAX_BLOCK_UNDO_BYTES, MAX_BLOCK_UNDO_STEPS,
    apply_block_to_bytes, apply_working_tree_block, restore_working_tree_bytes,
};
pub use error::{CoreError, CoreResult, ErrorKind};
pub use git_cli::{
    CancellationToken, CappedGitOutput, DEFAULT_MAX_STDERR_BYTES, GitCommand, GitOutput,
    GitProgress, ProgressPhase, parse_git_progress_line,
};
pub use git_env::{
    GitCapabilities, GitProbeReport, GitVersion, GitVersionTuple, MIN_REQUIRED_GIT_VERSION,
    RECOMMENDED_GIT_VERSION, probe_git_executable, probe_git_executable_async,
    resolve_git_executable,
};
pub use github_api::{
    CheckRunInfo, CiAggregateState, CiStatusSummary, CreateGitHubRepoRequest,
    CreatePullRequestRequest, GitHubClient, GitHubRepoCategory, GitHubRepoInfo, GitHubRepoParent,
    PrFilter, PrLabel, PrReviewEntry, PrReviewState, PublishedRepoOutcome, PullRequestDetail,
    PullRequestFile, PullRequestSummary, SyncForkResult, aggregate_ci_status,
    checkout_pull_request_locally, ensure_upstream_remote_for_fork, filter_pull_requests,
    load_pull_request_template, publish_local_repo_to_github,
};
pub use github_auth::{
    DEFAULT_GITHUB_HOST, DEFAULT_GITHUB_OAUTH_CLIENT_ID, DEFAULT_OAUTH_SCOPE, DeviceCodeResponse,
    DevicePollOutcome, GitHubAccount, GitHubAuthKind, GitHubRemoteId, GitHubUserProfile,
    KEYRING_SERVICE, MemoryTokenVault, OsKeyringVault, SshHostAliasMap, TokenVault,
    complete_device_sign_in, discover_system_github_token, github_api_base, github_branch_url,
    github_commit_url, github_compare_pr_url, github_file_line_url, github_oauth_apps_url,
    github_pat_creation_url, github_repo_url, github_web_base, is_placeholder_oauth_client_id,
    normalize_github_host, open_url_in_browser, parse_git_credential_password,
    parse_github_remote_url, poll_device_access_token, remove_github_account, request_device_code,
    resolve_oauth_client_id, resolve_primary_github_remote, resolve_repo_github_remotes,
    resolve_repo_github_remotes_with_aliases, select_account_for_host, sign_in_with_pat,
    sign_in_with_system_credentials, upsert_github_account, verify_token_and_fetch_profile,
};
pub use highlight::{
    CircuitBreakerReason, HighlightedDiff, HighlightedDocument, SyntaxHighlightConfig,
    SyntaxTokenSpan, find_syntax_name_for_path, highlight_code_snippet, highlight_computed_diff,
    highlight_document,
};
pub use history::{
    CommitDetail, CommitFileChange, CommitRecord, CommitRefKind, DEFAULT_HISTORY_PAGE_SIZE,
    GraphEdge, GraphRowLayout, HistoryPage, HistoryQuery, HistoryScope, compute_commit_graph,
    compute_commit_graph_iter, current_unix_secs, format_relative_timestamp, load_commit_detail,
    load_commit_files_against_parent, load_commit_history, load_commit_history_raw,
    parse_nul_git_log, split_conventional_prefix,
};
pub use history_ops::{
    ApplyCommitFilesOutcome, DropCommitFilesOutcome, ExtractCommitFilesOutcome,
    apply_commit_file_changes, checkout_file_from_revision, compare_revision_file_with_local,
    create_patch_from_commit_files, drop_commit_files_from_commit,
    extract_commit_files_to_new_commit, read_file_at_revision,
};
pub use i18n::{
    LOCALE_OVERRIDE_ENV, Locale, LocalePreference, LocalizedText, active_locale,
    env_locale_override, set_active_locale,
};
pub use ownership::{CommitDraft, CommitDraftStore, Generation, OwnershipToken, OwnershipTracker};
pub use perf::{PerformanceBudgets, current_process_rss_bytes};
pub use platform::{
    DetectedEditor, DetectedTerminal, TerminalKind, detect_installed_editors,
    detect_installed_terminals,
};
pub use preferences::{
    AppPreferences, AutoFetchInterval, InspectorDockPref, LineHeightDensity, PreferencesStore,
    ThemeMode,
};
pub use registry::{
    CURRENT_SCHEMA_VERSION, NestedRepoRecord, RegistryHandle, RepoGroup, WorktreeRecord,
};
pub use remote_sync::{
    BranchRef, CheckoutDirtyStrategy, CheckoutOutcome, FetchSummary, PullOutcome, PullStrategy,
    PushCommitPreview, PushPlan, RefsSnapshot, TagRef, checkout_branch, checkout_remote_branch,
    checkout_remote_branch_with_strategy, configured_remotes, create_branch, create_tag,
    delete_branch, delete_remote_branch, delete_tag, execute_push, fast_forward_branch_in_place,
    fetch_remote, list_branches_and_tags, parse_fetch_porcelain, prepare_push_plan,
    pull_with_strategy, push_branch_in_place, push_tag, rename_branch, set_branch_upstream,
    split_remote_ref_with_remotes,
};
pub use repo_mgmt::{
    LfsStatus, RemoteInfo, SubmoduleInfo, SubmoduleState, add_remote, inspect_lfs_status,
    lfs_fetch, lfs_prune, lfs_pull, list_remotes, list_submodules, parse_submodule_status,
    remove_remote, rename_remote, set_remote_urls, submodule_init, submodule_sync,
    submodule_update_recursive,
};
pub use repo_ops::{
    BatchFetchItemResult, BatchFetchTarget, CloneOptions, DiscoveredRepo, DropImportReport,
    NestedScanLimits, NestedScanReport, RepoHealth, add_local_repo, audit_registered_repos,
    batch_fetch_repos, check_repo_health, clone_repository, discover_nested_repos,
    discover_nested_repos_pruned, import_dropped_paths, infer_repo_dir_name, init_repository,
    is_explicit_local_clone_source, list_remote_branches, remove_registered_repo,
    repair_missing_repo, resolve_picked_clone_destination, validate_local_repo,
};
pub use runtime::{
    CoalesceMode, CoreRuntime, PoolKind, RepoLockTable, RuntimeConfig, SubmitOutcome, TaskOptions,
    repo_write_lock,
};
pub use security::{redact_sensitive_text, redact_url_secrets};
pub use staging::{
    ChangeBlockRange, GitIndexLock, MergeFileSplitResult, RawFilePatch, RawPatchHunk, RawPatchLine,
    RawPatchLineKind, build_block_patch, build_hunk_patch, build_multi_hunk_patch, discard_block,
    discard_hunk, discard_hunk_with_snapshot, fingerprint_bytes, load_raw_file_patch,
    parse_raw_file_patch, stage_block, stage_hunk, stage_partial_with_merge_file, unstage_block,
    unstage_hunk, update_index_hunks,
};
pub use stash_shelf::{
    DetailedStashEntry, ShelfEntry, ShelfFileRecord, StashLayerFile, StashLayerKind,
    StashLayerPreview, StashObstruction, apply_stash, apply_stash_with_options, branch_from_stash,
    check_stash_obstructions, delete_shelf, drop_stash, has_any_stash_fast, inspect_stash_layers,
    list_shelves, list_stashes_detailed, load_shelf_file_diff, load_stash_layer_file_diff,
    pop_stash, pop_stash_with_options, restore_shelf, restore_shelf_files, save_stash,
    shelf_root_dir, shelve_selected_files,
};
pub use state_stamp::{FileFingerprint, RepoStateStamp, StampProbe};
pub use status::{
    FileStatusKind, StagingMode, StatusEntry, StatusTreeNode, TriCheckState, UnifiedSelection,
    WorkingTreeStatus, add_to_gitignore, build_filtered_compacted_status_tree, build_status_tree,
    compact_status_tree, discard_paths, parse_porcelain_v2_z, read_working_tree_status,
    stage_paths, unstage_paths,
};
pub use updater::{
    AUTO_CHECK_INTERVAL_SECS, CURRENT_APP_VERSION, DEFAULT_UPDATE_REPO_SLUG, PreparedUpdate,
    ReleaseAsset, ReleaseManifest, ReleasePlatform, SemVer, UpdateCheckResult,
    UpdateDownloadProgress, UpdateDownloadStage, UpdateInstallAction, apply_downloaded_update,
    check_for_updates, check_for_updates_from_url, default_updates_cache_dir,
    download_and_prepare_update, download_and_verify_release_asset,
    download_and_verify_release_asset_with_progress, evaluate_update, format_update_bytes,
    parse_github_release_manifest, parse_sha256_manifest, parse_single_sha256_file,
    releases_page_url, select_platform_asset, sha256_file, sha256_hex, should_auto_check,
    verify_sha256_bytes, verify_sha256_file,
};
pub use watcher::{
    AutoFetchScheduler, AutoFetchScope, FocusRefreshDecision, FocusRefreshGuard, RepoFileWatcher,
    WatchEventKind, classify_watch_path, classify_watch_path_in_repo, should_ignore_watch_path,
    should_ignore_watch_path_in_repo,
};
pub use worktree::{
    PathRevision, ResolvedGitDirs, SyncCounts, SyncSnapshot, SyncStatus, UpstreamStatus,
    WorktreeId, WorktreeTarget, resolve_git_dirs, resolve_git_dirs_fast, resolve_git_dirs_via_git,
};
pub use worktree_ops::{
    DetailedWorktreeInfo, WorktreeSyncOutcome, WorktreeSyncPlan, WorktreeSyncStrategy,
    create_worktree, execute_sync_with_main_worktree, list_worktrees_detailed, lock_worktree,
    parse_worktree_porcelain, plan_sync_with_main_worktree, prune_worktrees, remove_worktree,
    unlock_worktree,
};
