//! Root 3-column desktop cockpit workspace for `GitRust`.

pub mod center;
pub mod diff_view;
pub mod git_actions;
pub mod github_view;
pub mod graph_view;
pub mod inspector;
pub mod model;
pub mod operations;
mod project_view;
mod repository_board;
pub mod sidebar;
pub(crate) mod state;
pub mod tool_views;
pub mod top_bar;
pub mod updater_ui;
mod worktree_board;

#[cfg(feature = "gui")]
use std::collections::{BTreeSet, HashMap};
#[cfg(feature = "gui")]
use std::path::PathBuf;
#[cfg(feature = "gui")]
use std::sync::Arc;
#[cfg(feature = "gui")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "gui")]
use std::time::Duration;

#[cfg(feature = "gui")]
use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, ExternalPaths, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Render, StatefulInteractiveElement, Styled,
    Subscription, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    AutoFetchScheduler, BlameLine, BlockUndoStack, CancellationToken, CheckoutDirtyStrategy,
    CiStatusSummary, CommitDraftStore, CommitRecord, CompareSummary, ComputedDiff, CoreRuntime,
    DetailedStashEntry, DetectedEditor, DetectedTerminal, DiffOptions, FileGutterDiff,
    FocusRefreshGuard, GitHubRemoteId, GitHubRepoInfo, HighlightedDiff, HistoryScope,
    InProgressOpState, LfsStatus, Locale, LocalePreference, NestedRepoRecord, PrFilter,
    PreferencesStore, ProjectFileEntry, PullRequestDetail, PullRequestSummary, RecentCommitMessage,
    RegistryHandle, RemoteInfo, RepoFileWatcher, RepoGroup, ShelfEntry, StagingMode,
    StashLayerKind, StashLayerPreview, SubmoduleInfo, ThemeMode, ThreeWayConflict,
    UnifiedSelection, WorktreeId, active_locale,
};

#[cfg(feature = "gui")]
use crate::a11y::{FocusOrderState, FocusZone};
#[cfg(feature = "gui")]
use crate::components::overlays::{
    ActiveOverlay, BranchDialogMode, CommandId, ConfirmSeverity, ContextMenuItem, ContextMenuState,
    NoticeLogFilter, PendingDirtyAction, PickerRow, QuickPickerKind, build_command_palette_items,
    compute_context_menu_bounds, filter_picker_rows, select_entries_for_discard,
};
#[cfg(feature = "gui")]
use crate::components::status_bar::{HoveredHintBar, NoticeLevel, StatusBarEvent};
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::components::virtual_list::VirtualListState;
#[cfg(feature = "gui")]
use crate::keymap::gpui_actions::{
    ActivateFocusedZone, CheckForUpdates, CommitAndPush, CommitStaged, CycleTheme, DismissOverlay,
    FetchActive, FocusChanges, FocusLog, FocusNextZone, FocusPrevZone, NavigateNext, NavigatePrev,
    OpenAboutDialog, OpenAddRepo, OpenBranchPicker, OpenCloneRepo, OpenCommandPalette,
    OpenInitRepo, OpenPushDialog, OpenRepoPicker, OpenSettings, OpenShortcutsDialog, PullActive,
    RenameSelected, SelectSidebarTab1, SelectSidebarTab2, SelectSidebarTab3, SelectSidebarTab4,
    SelectSidebarTab5, ToggleDetachedBranches, ToggleHighContrast, ToggleInspectorDock,
    ToggleLocale, ToggleSidebar, ZoomIn, ZoomOut, ZoomReset,
};
#[cfg(feature = "gui")]
use crate::strings::UiStrings;
#[cfg(feature = "gui")]
use crate::text_field::{TextField, TextFieldEvent};
#[cfg(feature = "gui")]
use crate::theme::{
    TypographyMetrics, UI_SCALE_STEP, active_palette, active_style_rev, adjust_ui_scale,
    apply_native_window_appearance, filter_monospace_fonts, high_contrast_enabled,
    resolve_available_code_font, set_active_code_font, set_high_contrast, set_theme_mode,
    sync_gpui_appearance, theme_mode, update_high_contrast_preference, update_theme_preference,
};
#[cfg(feature = "gui")]
use crate::workspace::model::{
    ActivityRailTab, BranchEntry, CenterTab, ChangesListLayout, CommitEntry, InspectorDock,
    RefKind, RepoSummary, SidebarTab, StashItem, SyncActivity, WorkspaceLayoutState,
};
#[cfg(feature = "gui")]
use crate::workspace::state::{
    AsyncRequestSeqs, ChangesUi, EditorUi, HistoryUi, SidebarUi, UpdaterUi, WorktreesUi,
};

/// Active pointer drag target for resizing cockpit panels.
#[cfg(feature = "gui")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DragTarget {
    SidebarWidth,
    BranchesDrawerHeight,
    InspectorSize,
    CommitBoxHeight,
    MarkdownSplit,
    HistoryScrollbar,
}

/// Root GPUI desktop view for `GitRust`.
#[cfg(feature = "gui")]
#[allow(clippy::struct_excessive_bools)]
pub struct CockpitWorkspace {
    pub(crate) prefs_store: PreferencesStore,
    pub(crate) registry: RegistryHandle,
    pub(crate) _runtime: Arc<CoreRuntime>,
    pub(crate) draft_store: CommitDraftStore,
    pub(crate) focus_guard: FocusRefreshGuard,
    pub(crate) file_watcher: Option<RepoFileWatcher>,
    pub(crate) watched_repo_path: Option<PathBuf>,
    pub(crate) watch_dirty: Arc<AtomicBool>,
    pub(crate) auto_fetch: Option<AutoFetchScheduler>,
    pub(crate) active_cancel: Option<CancellationToken>,
    pub(crate) active_sync_id: Option<u64>,
    pub(crate) async_seqs: AsyncRequestSeqs,
    pub(crate) refresh_generation: u64,
    pub(crate) refresh_in_flight: bool,
    pub(crate) refresh_pending: bool,
    pub(crate) write_in_flight: bool,
    pub(crate) initial_repo_loaded: bool,
    pub(crate) typography: TypographyMetrics,
    pub(crate) available_mono_fonts: Vec<String>,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) status_bar: Entity<HoveredHintBar>,

    // Cockpit shell & modular domain UI sub-structs (P3.4)
    pub(crate) rail_tab: ActivityRailTab,
    pub(crate) center_tab: CenterTab,
    pub(crate) layout: WorkspaceLayoutState,
    pub(crate) sync_activity: SyncActivity,
    pub(crate) sidebar: SidebarUi,
    pub(crate) changes: ChangesUi,
    pub(crate) history: HistoryUi,
    pub(crate) editor: EditorUi,
    pub(crate) worktrees: WorktreesUi,
    pub(crate) updater: UpdaterUi,

    // Shared repository domain lists & active context
    pub(crate) repos: Vec<RepoSummary>,
    pub(crate) active_repo_idx: usize,
    pub(crate) branches: Vec<BranchEntry>,
    pub(crate) recent_commit_messages: Vec<RecentCommitMessage>,
    pub(crate) active_head_oid: Option<String>,
    pub(crate) real_stashes: Vec<StashItem>,

    // Diff engine & async syntect highlight state
    pub(crate) diff_options: DiffOptions,
    pub(crate) diff_load_seq: u64,
    pub(crate) active_working_diff: Option<ComputedDiff>,
    pub(crate) active_commit_diff: Option<ComputedDiff>,
    pub(crate) active_diff_highlight: Option<HighlightedDiff>,
    pub(crate) viewing_staged_diff: bool,
    pub(crate) image_diff_overlay: bool,
    pub(crate) block_undo_stack: BlockUndoStack,
    pub(crate) diff_selection_anchor: Option<usize>,
    pub(crate) diff_selection_end: Option<usize>,
    pub(crate) diff_selection_right_side: bool,
    pub(crate) diff_scroll_x: f32,
    pub(crate) readonly_diff_list_state: VirtualListState,
    pub(crate) readonly_diff_highlight_key: Option<(u64, bool, String)>,
    pub(crate) readonly_diff_highlight: Option<Arc<HighlightedDiff>>,
    pub(crate) readonly_diff_highlight_in_flight: Option<(u64, bool, String)>,

    // Persistent workspace inputs & virtualized diff list
    pub(crate) center_tab_scroll: gpui::ScrollHandle,
    pub(crate) diff_list_state: VirtualListState,
    pub(crate) quick_picker_input: Entity<TextField>,
    pub(crate) commit_summary_input: Entity<TextField>,
    pub(crate) commit_body_input: Entity<TextField>,
    pub(crate) co_author_input: Entity<TextField>,
    pub(crate) github_repo_search_input: Entity<TextField>,
    pub(crate) settings_editor_input: Entity<TextField>,
    pub(crate) settings_terminal_input: Entity<TextField>,
    pub(crate) cached_detected_editors: Option<Vec<DetectedEditor>>,
    pub(crate) cached_detected_terminals: Option<Vec<DetectedTerminal>>,
    pub(crate) external_tools_scan_in_flight: bool,

    // GitHub Ecosystem, PRs & CI Actions state
    pub(crate) active_github_remote: Option<GitHubRemoteId>,
    pub(crate) active_github_repo_info: Option<GitHubRepoInfo>,
    pub(crate) cloneable_github_repos: Vec<GitHubRepoInfo>,
    pub(crate) pull_requests: Vec<PullRequestSummary>,
    pub(crate) pr_filter: PrFilter,
    pub(crate) selected_pr_number: Option<u64>,
    pub(crate) active_pr_detail: Option<PullRequestDetail>,
    pub(crate) selected_pr_file_idx: usize,
    pub(crate) ci_by_ref: HashMap<String, CiStatusSummary>,
    pub(crate) github_loading_count: usize,
    pub(crate) github_error: Option<String>,

    // Multi-Repo Groups, Nested Repos, Conflicts, Stash/Shelf, Analysis & Repo Mgmt
    pub(crate) repo_groups: Vec<RepoGroup>,
    pub(crate) group_memberships: HashMap<i64, Vec<WorktreeId>>,
    pub(crate) nested_repos: HashMap<WorktreeId, Vec<NestedRepoRecord>>,
    pub(crate) in_progress_op: Option<InProgressOpState>,
    pub(crate) active_conflict_path: Option<String>,
    pub(crate) active_conflict: Option<ThreeWayConflict>,
    pub(crate) conflict_editor_input: Entity<TextField>,
    pub(crate) conflict_files_list_state: VirtualListState,
    pub(crate) detailed_stashes: Vec<DetailedStashEntry>,
    pub(crate) stash_restore_index: bool,
    pub(crate) selected_shelf_files: BTreeSet<String>,
    pub(crate) selected_stash_preview: Option<StashLayerPreview>,
    pub(crate) selected_stash_layer: StashLayerKind,
    pub(crate) selected_stash_file: Option<String>,
    pub(crate) stash_files_list_state: VirtualListState,
    pub(crate) shelves: Vec<ShelfEntry>,
    pub(crate) selected_shelf_id: Option<String>,
    pub(crate) shelf_files_list_state: VirtualListState,
    pub(crate) active_stash_diff: Option<Arc<ComputedDiff>>,
    pub(crate) file_history_path: Option<String>,
    pub(crate) file_history_commits: Vec<CommitRecord>,
    pub(crate) file_history_list_state: VirtualListState,
    pub(crate) file_blame_lines: Vec<BlameLine>,
    pub(crate) blame_list_state: VirtualListState,
    pub(crate) file_history_show_blame: bool,
    pub(crate) compare_left_input: Entity<TextField>,
    pub(crate) compare_right_input: Entity<TextField>,
    pub(crate) compare_summary: Option<CompareSummary>,
    pub(crate) compare_selected_file: Option<String>,
    pub(crate) compare_files_list_state: VirtualListState,
    pub(crate) compare_file_diff: Option<Arc<ComputedDiff>>,
    pub(crate) project_files: Vec<ProjectFileEntry>,
    pub(crate) project_dirs: std::collections::HashMap<String, Vec<ProjectFileEntry>>,
    pub(crate) project_expanded: std::collections::HashSet<String>,
    pub(crate) project_loading: std::collections::HashSet<String>,
    pub(crate) project_search_input: Entity<TextField>,
    pub(crate) project_search_results: Vec<ProjectFileEntry>,
    pub(crate) project_search_task: Option<gpui::Task<()>>,
    pub(crate) project_status: std::collections::HashMap<String, gitrust_core::FileStatusKind>,
    pub(crate) project_list_state: VirtualListState,
    pub(crate) project_tree_generation: u64,
    pub(crate) remotes: Vec<RemoteInfo>,
    pub(crate) lfs_status: LfsStatus,
    pub(crate) submodules: Vec<SubmoduleInfo>,

    // Accessibility focus ring
    pub(crate) focus_order: FocusOrderState,

    // Active floating overlay & drag resize state
    pub(crate) overlay: Option<ActiveOverlay>,
    pub(crate) active_drag: Option<(DragTarget, Point<Pixels>)>,

    // Live subscriptions (appearance listener + window focus + TextField listeners)
    _subscriptions: Vec<Subscription>,
    pub(crate) modal_subscriptions: Vec<Subscription>,
}

#[cfg(feature = "gui")]
impl std::fmt::Debug for CockpitWorkspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CockpitWorkspace")
            .field("active_repo_idx", &self.active_repo_idx)
            .field("rail_tab", &self.rail_tab)
            .field("sidebar_tab", &self.sidebar.tab)
            .field("center_tab", &self.center_tab)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "gui")]
impl Focusable for CockpitWorkspace {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    pub fn new(
        prefs_store: PreferencesStore,
        registry: RegistryHandle,
        initial_repos: Vec<RepoSummary>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prefs = prefs_store.snapshot();
        set_theme_mode(prefs.theme);
        set_high_contrast(prefs.high_contrast);
        apply_native_window_appearance(prefs.theme, cx);
        let _ = sync_gpui_appearance(window.appearance());

        let mut typography = TypographyMetrics::from_preferences(&prefs);
        let available_fonts = cx.text_system().all_font_names();
        let available_mono_fonts = filter_monospace_fonts(&available_fonts);
        let resolved_code_font =
            resolve_available_code_font(&typography.code_font_family, &available_fonts);
        typography.code_font_family.clone_from(&resolved_code_font);
        set_active_code_font(resolved_code_font);
        window.set_rem_size(px(typography.rem_size_px));

        let has_real_repos = !initial_repos.is_empty();
        let repos = initial_repos;
        let active_path = repos.first().map_or_else(String::new, |r| r.path.clone());

        let locale = active_locale();
        let strings = UiStrings::for_locale(locale);
        let status_bar = cx.new(|_| HoveredHintBar::new(active_path, typography.zoom_percent()));
        let branch_filter_input =
            cx.new(|cx| TextField::new(strings.branch_filter_placeholder, false, cx));
        let quick_picker_input =
            cx.new(|cx| TextField::new(strings.command_palette_placeholder, false, cx));
        let history_search_input = cx.new(|cx| {
            TextField::new(
                if locale == Locale::Tr {
                    "Ara: anahtar kelime, SHA, author:, branch:, after:, path:..."
                } else {
                    "Search: keyword, SHA, author:, branch:, after:, path:..."
                },
                false,
                cx,
            )
        });
        let commit_summary_input =
            cx.new(|cx| TextField::new(strings.commit_summary_placeholder, false, cx));
        let commit_body_input =
            cx.new(|cx| TextField::new(strings.commit_body_placeholder, true, cx));
        let co_author_input =
            cx.new(|cx| TextField::new("Co-authored-by: Name <email@example.com>", false, cx));
        let github_repo_search_input =
            cx.new(|cx| TextField::new("Search GitHub repos...", false, cx));
        let settings_editor_input = cx.new(|cx| {
            let mut tf =
                TextField::new("e.g. code --reuse-window, cursor, zed, nvim...", false, cx);
            if let Some(ref ed) = prefs.external_editor {
                tf.set_text(ed.clone(), cx);
            }
            tf
        });
        let settings_terminal_input = cx.new(|cx| {
            let mut tf = TextField::new("Custom terminal command (optional)...", false, cx);
            if let gitrust_core::TerminalKind::Custom(ref cmd) = prefs.external_terminal {
                tf.set_text(cmd.clone(), cx);
            }
            tf
        });
        let conflict_editor_input =
            cx.new(|cx| TextField::new("Resolved file content...", true, cx));
        let compare_left_input = cx.new(|cx| {
            let mut tf = TextField::new("Left ref (branch/tag/SHA)...", false, cx);
            tf.set_text("HEAD~1".to_string(), cx);
            tf
        });
        let compare_right_input = cx.new(|cx| {
            let mut tf = TextField::new("Right ref or Working Tree...", false, cx);
            tf.set_text("HEAD".to_string(), cx);
            tf
        });
        let editor_buffer_input = cx.new(|cx| TextField::new("", true, cx).with_code_editor());
        let project_search_input = cx.new(|cx| {
            TextField::new(
                if active_locale() == Locale::Tr {
                    "Dosya bul…"
                } else {
                    "Find a file…"
                },
                false,
                cx,
            )
        });
        let repo_filter_input = cx.new(|cx| {
            TextField::new(
                if active_locale() == Locale::Tr {
                    "Depo ara…"
                } else {
                    "Find a repository…"
                },
                false,
                cx,
            )
        });
        let worktree_filter_input = cx.new(|cx| {
            TextField::new(
                if active_locale() == Locale::Tr {
                    "Worktree ara…"
                } else {
                    "Find a worktree…"
                },
                false,
                cx,
            )
        });
        let editor_find_input = cx.new(|cx| TextField::new("Find (Ctrl+F)...", false, cx));
        let editor_replace_input = cx.new(|cx| {
            TextField::new(
                if active_locale() == Locale::Tr {
                    "Yeni metin"
                } else {
                    "Replace with"
                },
                false,
                cx,
            )
        });
        let editor_goto_input = cx.new(|cx| {
            TextField::new(
                if active_locale() == Locale::Tr {
                    "Satır #"
                } else {
                    "Line #"
                },
                false,
                cx,
            )
        });

        let runtime = Arc::new(CoreRuntime::with_defaults());
        let watch_dirty = Arc::new(AtomicBool::new(false));
        let dirty_for_autofetch = Arc::clone(&watch_dirty);
        let auto_fetch = AutoFetchScheduler::start(
            Arc::clone(&runtime),
            prefs.auto_fetch,
            prefs.auto_fetch_scope,
            move |_repo, ok| {
                if ok {
                    dirty_for_autofetch.store(true, Ordering::Release);
                }
            },
        )
        .ok();

        let mut subscriptions = Vec::new();

        // Live OS theme polarity listener (System mode switches immediately on Windows/macOS/Linux).
        let self_handle = cx.entity().downgrade();
        subscriptions.push(window.observe_window_appearance(move |window, cx| {
            let _ = sync_gpui_appearance(window.appearance());
            if let Some(entity) = self_handle.upgrade() {
                entity.update(cx, |_, cx| cx.notify());
            }
        }));

        // Silent stale-while-revalidate refresh when window regains OS focus (`RepoStateStamp`).
        subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.on_window_focus_return(cx);
            }
        }));
        subscriptions.push(cx.subscribe(&status_bar, |this, _, event, cx| match event {
            StatusBarEvent::OpenNoticeLog { errors_only } => {
                let target = if *errors_only {
                    NoticeLogFilter::Errors
                } else {
                    NoticeLogFilter::All
                };
                if matches!(
                    this.overlay,
                    Some(ActiveOverlay::NoticeLogDialog { filter }) if filter == target
                ) {
                    this.overlay = None;
                } else {
                    this.overlay = Some(ActiveOverlay::NoticeLogDialog { filter: target });
                }
                cx.notify();
            }
        }));
        subscriptions.push(cx.observe(&status_bar, |this, _, cx| {
            if matches!(this.overlay, Some(ActiveOverlay::NoticeLogDialog { .. })) {
                cx.notify();
            }
        }));

        // Re-render branch drawer live when filter query changes.
        subscriptions.push(cx.subscribe(&branch_filter_input, |_, _, event, cx| {
            if matches!(event, TextFieldEvent::Changed(_)) {
                cx.notify();
            }
        }));
        subscriptions.push(cx.subscribe(&github_repo_search_input, |_, _, event, cx| {
            if matches!(event, TextFieldEvent::Changed(_)) {
                cx.notify();
            }
        }));
        subscriptions.push(cx.subscribe(
            &editor_buffer_input,
            |this, field, event, cx| match event {
                TextFieldEvent::Changed(_) => {
                    let dirty = this.editor.edit_mode
                        && this.editor.file_path.is_some()
                        && field.read(cx).text() != this.editor.file_content.as_str();
                    this.editor.dirty = dirty;
                    this.schedule_editor_preview(cx);
                    this.refresh_editor_matches(cx);
                    cx.notify();
                }
                TextFieldEvent::GutterMarkerClicked(line) => {
                    this.preview_editor_hunk_for_line(*line, cx);
                }
                TextFieldEvent::Submitted(_) => {}
            },
        ));
        subscriptions.push(
            cx.subscribe(&project_search_input, |this, field, event, cx| {
                if matches!(event, TextFieldEvent::Changed(_)) {
                    let query = field.read(cx).text().to_string();
                    this.search_project_tree(&query, cx);
                }
            }),
        );
        subscriptions.push(cx.subscribe(&repo_filter_input, |_, _, _, cx| cx.notify()));
        subscriptions.push(cx.subscribe(&worktree_filter_input, |_, _, _, cx| cx.notify()));
        subscriptions.push(cx.subscribe_in(
            &editor_find_input,
            window,
            |this, _, event, window, cx| match event {
                TextFieldEvent::Changed(_) => {
                    this.refresh_editor_matches(cx);
                    cx.notify();
                }
                TextFieldEvent::Submitted(_) => {
                    this.refresh_editor_matches(cx);
                    this.find_editor_match(false, window, cx);
                }
                TextFieldEvent::GutterMarkerClicked(_) => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &editor_goto_input,
            window,
            |this, _, event, window, cx| match event {
                TextFieldEvent::Changed(_) => {
                    cx.notify();
                }
                TextFieldEvent::Submitted(_) => {
                    this.go_editor_line(window, cx);
                }
                TextFieldEvent::GutterMarkerClicked(_) => {}
            },
        ));

        // Live structured history search listener.
        subscriptions.push(cx.subscribe(&history_search_input, |this, _, event, cx| {
            if matches!(
                event,
                TextFieldEvent::Changed(_) | TextFieldEvent::Submitted(_)
            ) {
                this.reload_commit_history(false, cx);
            }
        }));

        // Persist per-worktree commit drafts automatically on edit.
        subscriptions.push(cx.subscribe(&commit_summary_input, |this, _, event, cx| {
            if matches!(event, TextFieldEvent::Changed(_)) {
                this.persist_active_commit_draft(cx);
                cx.notify();
            }
        }));
        subscriptions.push(cx.subscribe(&commit_body_input, |this, _, event, cx| {
            if matches!(event, TextFieldEvent::Changed(_)) {
                this.persist_active_commit_draft(cx);
            }
        }));

        // Update quick picker fuzzy results live & execute on Enter.
        subscriptions.push(cx.subscribe_in(
            &quick_picker_input,
            window,
            |this, field, event, window, cx| match event {
                TextFieldEvent::Changed(_) => {
                    let next_q = field.read(cx).text().to_string();
                    if let Some(ActiveOverlay::QuickPicker {
                        query,
                        selected_row,
                        ..
                    }) = &mut this.overlay
                    {
                        *query = next_q;
                        *selected_row = 0;
                        cx.notify();
                    }
                }
                TextFieldEvent::Submitted(_) => {
                    this.confirm_active_quick_picker(window, cx);
                }
                TextFieldEvent::GutterMarkerClicked(_) => {}
            },
        ));

        // Lightweight file-watcher / auto-fetch wakeup loop (zero work when idle).
        let dirty_for_loop = Arc::clone(&watch_dirty);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if dirty_for_loop.swap(false, Ordering::AcqRel) {
                    let updated = this.update(cx, |ws, cx| {
                        ws.refresh_active_repo_coalesced(cx);
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            }
        })
        .detach();

        // Intercept OS window close when the built-in editor has unsaved changes.
        let ws_weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_window, cx| {
            let mut allow_close = true;
            let _ = ws_weak.update(cx, |this, cx| {
                if this.editor.dirty {
                    let file_path = this
                        .editor
                        .file_path
                        .clone()
                        .unwrap_or_else(|| "Untitled".to_string());
                    this.overlay = Some(ActiveOverlay::UnsavedChangesDialog {
                        file_path,
                        pending: PendingDirtyAction::CloseWindow,
                    });
                    cx.notify();
                    allow_close = false;
                }
            });
            allow_close
        });

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let initial_layout = WorkspaceLayoutState::from_preferences(&prefs);
        if let Some(first_repo) = repos.first() {
            let first_path = first_repo.path.clone();
            let _ = prefs_store.update(|p| p.record_recent_repo(&first_path));
        }

        let mut ws = Self {
            prefs_store,
            registry,
            _runtime: runtime,
            draft_store: CommitDraftStore::new(),
            focus_guard: FocusRefreshGuard::new(),
            file_watcher: None,
            watched_repo_path: None,
            watch_dirty,
            auto_fetch,
            active_cancel: None,
            active_sync_id: None,
            async_seqs: AsyncRequestSeqs::default(),
            refresh_generation: 0,
            refresh_in_flight: false,
            refresh_pending: false,
            write_in_flight: false,
            initial_repo_loaded: false,
            typography,
            available_mono_fonts,
            focus_handle,
            status_bar,
            rail_tab: ActivityRailTab::Git,
            center_tab: CenterTab::Log,
            layout: initial_layout,
            sync_activity: SyncActivity::Idle,
            sidebar: SidebarUi {
                tab: SidebarTab::Repos,
                collapsed_branch_folders: BTreeSet::new(),
                branches_favorites_only: prefs.branches_favorites_only,
                branches_show_tags: prefs.branches_show_tags,
                branches_group_by_slash: prefs.branches_group_by_slash,
                branches_click_filters_log: prefs.branches_click_filters_log,
                branch_filter_input,
                repo_board: repository_board::SidebarBoardCache::default(),
                repo_filter_input,
                repo_filter_mode: repository_board::RepoFilterMode::All,
                repo_list_state: VirtualListState::default(),
                branches_docked_list_state: VirtualListState::default(),
                branches_detached_list_state: VirtualListState::default(),
            },
            changes: ChangesUi {
                working_files: Vec::new(),
                status_entries: Vec::new(),
                unified_selection: UnifiedSelection::default(),
                staging_mode: StagingMode::Unified,
                changes_layout: ChangesListLayout::Tree,
                classic_staged_open: true,
                classic_unstaged_open: true,
                collapsed_change_dirs: BTreeSet::new(),
                selected_hunks: BTreeSet::new(),
                selected_change_idx: 0,
                commit_amend: false,
                commit_signoff: false,
                commit_no_verify: false,
                show_co_author_input: false,
                show_recent_messages_menu: false,
                confirm_before_commit: prefs.confirm_before_commit,
                files_list_state: VirtualListState::default(),
            },
            history: HistoryUi {
                scope: HistoryScope::Head,
                commits: Vec::new(),
                commit_records: Vec::new(),
                has_more: false,
                next_skip: 0,
                load_seq: 0,
                detail_seq: 0,
                selected_commit_indices: BTreeSet::new(),
                multi_commit_summary: None,
                selected_commit_file_idx: 0,
                selected_commit_parent_idx: None,
                expanded_commit_body_sha: None,
                inspector_details_expanded: false,
                log_list_state: VirtualListState::new(None),
                log_scrollbar_hovered: false,
                log_scrollbar_grab_offset: 0.0,
                inspector_files_list_state: VirtualListState::default(),
                inspector_multi_files_list_state: VirtualListState::default(),
                search_input: history_search_input,
            },
            editor: EditorUi {
                tabs: Vec::new(),
                tab_buffers: std::collections::HashMap::new(),
                file_path: None,
                file_content: String::new(),
                buffer_input: editor_buffer_input,
                find_input: editor_find_input,
                replace_input: editor_replace_input,
                goto_input: editor_goto_input,
                find_case: false,
                match_ranges: Vec::new(),
                show_replace: false,
                inline_blame: prefs.editor_inline_blame,
                soft_wrap: prefs.editor_soft_wrap,
                show_line_numbers: prefs.editor_line_numbers,
                show_git_markers: prefs.editor_git_markers,
                dirty: false,
                edit_mode: false,
                markdown_mode: operations::MarkdownMode::Source,
                markdown: Arc::default(),
                markdown_list: gpui::ListState::new(0, gpui::ListAlignment::Top, px(450.0)),
                split_ratio: 0.5,
                markdown_scroll_index: 0,
                preview_task: None,
                crlf: false,
                gutter_diff: FileGutterDiff::default(),
                viewer_seq: 0,
                last_style_rev: active_style_rev(),
            },
            worktrees: WorktreesUi {
                items: Vec::new(),
                detailed: Vec::new(),
                active_override: None,
                filter_input: worktree_filter_input,
                list_state: VirtualListState::default(),
                metrics_cancel: CancellationToken::new(),
            },
            updater: UpdaterUi {
                state: updater_ui::AppUpdateState::Idle,
                auto_check_generation: 0,
            },
            repos,
            active_repo_idx: 0,
            branches: Vec::new(),
            recent_commit_messages: Vec::new(),
            active_head_oid: None,
            real_stashes: Vec::new(),
            diff_options: DiffOptions::default(),
            diff_load_seq: 0,
            active_working_diff: None,
            active_commit_diff: None,
            active_diff_highlight: None,
            viewing_staged_diff: false,
            image_diff_overlay: false,
            block_undo_stack: BlockUndoStack::new(),
            diff_selection_anchor: None,
            diff_selection_end: None,
            diff_selection_right_side: true,
            diff_scroll_x: 0.0,
            readonly_diff_list_state: VirtualListState::new(Some(0)),
            readonly_diff_highlight_key: None,
            readonly_diff_highlight: None,
            readonly_diff_highlight_in_flight: None,
            center_tab_scroll: gpui::ScrollHandle::new(),
            diff_list_state: VirtualListState::new(Some(0)),
            quick_picker_input,
            commit_summary_input,
            commit_body_input,
            co_author_input,
            github_repo_search_input,
            settings_editor_input,
            settings_terminal_input,
            cached_detected_editors: None,
            cached_detected_terminals: None,
            external_tools_scan_in_flight: false,
            active_github_remote: None,
            active_github_repo_info: None,
            cloneable_github_repos: Vec::new(),
            pull_requests: Vec::new(),
            pr_filter: PrFilter::AllOpen,
            selected_pr_number: None,
            active_pr_detail: None,
            selected_pr_file_idx: 0,
            ci_by_ref: HashMap::new(),
            github_loading_count: 0,
            github_error: None,
            repo_groups: Vec::new(),
            group_memberships: HashMap::new(),
            nested_repos: HashMap::new(),
            in_progress_op: None,
            active_conflict_path: None,
            active_conflict: None,
            conflict_editor_input,
            conflict_files_list_state: VirtualListState::default(),
            detailed_stashes: Vec::new(),
            stash_restore_index: false,
            selected_shelf_files: BTreeSet::new(),
            selected_stash_preview: None,
            selected_stash_layer: StashLayerKind::Unstaged,
            selected_stash_file: None,
            stash_files_list_state: VirtualListState::default(),
            shelves: Vec::new(),
            selected_shelf_id: None,
            shelf_files_list_state: VirtualListState::default(),
            active_stash_diff: None,
            file_history_path: None,
            file_history_commits: Vec::new(),
            file_history_list_state: VirtualListState::default(),
            file_blame_lines: Vec::new(),
            blame_list_state: VirtualListState::default(),
            file_history_show_blame: false,
            compare_left_input,
            compare_right_input,
            compare_summary: None,
            compare_selected_file: None,
            compare_files_list_state: VirtualListState::default(),
            compare_file_diff: None,
            project_files: Vec::new(),
            project_dirs: std::collections::HashMap::new(),
            project_expanded: std::collections::HashSet::new(),
            project_loading: std::collections::HashSet::new(),
            project_search_input,
            project_search_results: Vec::new(),
            project_search_task: None,
            project_status: std::collections::HashMap::new(),
            project_list_state: VirtualListState::default(),
            project_tree_generation: 0,
            remotes: Vec::new(),
            lfs_status: LfsStatus::default(),
            submodules: Vec::new(),
            focus_order: FocusOrderState::default(),
            overlay: None,
            active_drag: None,
            _subscriptions: subscriptions,
            modal_subscriptions: Vec::new(),
        };

        ws.reload_repo_groups(cx);
        if has_real_repos {
            ws.reconfigure_auto_fetch_targets();
            ws.refresh_active_repo(cx);
            ws.refresh_github_context(cx);
        }
        ws.restart_auto_update_loop(true, cx);
        ws
    }

    pub(crate) fn new_modal_input(
        placeholder: impl Into<String>,
        initial: impl Into<String>,
        multiline: bool,
        cx: &mut Context<Self>,
    ) -> Entity<TextField> {
        let placeholder = placeholder.into();
        let initial = initial.into();
        cx.new(|cx| {
            let mut tf = TextField::new(placeholder, multiline, cx);
            if !initial.is_empty() {
                tf.set_text(initial, cx);
            }
            tf
        })
    }

    pub(crate) fn active_repo(&self) -> Option<&RepoSummary> {
        self.repos.get(self.active_repo_idx)
    }

    pub(crate) fn selected_commit(&self) -> Option<&CommitEntry> {
        self.history
            .log_list_state
            .selected_index
            .and_then(|idx| self.history.commits.get(idx))
    }

    pub(crate) fn persist_layout_preferences(&self) {
        let layout = self.layout.clone();
        let _ = self.prefs_store.update(|p| layout.apply_to_preferences(p));
    }

    pub(crate) fn record_recent_repo_path(&self, path: &str) {
        let p_owned = path.to_string();
        let _ = self.prefs_store.update(|p| p.record_recent_repo(&p_owned));
    }

    /// Returns `true` if the editor has unsaved changes and the action was paused with a prompt.
    pub(crate) fn guard_unsaved_editor(
        &mut self,
        pending: PendingDirtyAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.editor.dirty {
            return false;
        }
        let file_path = self
            .editor
            .file_path
            .clone()
            .unwrap_or_else(|| "Untitled".to_string());
        self.overlay = Some(ActiveOverlay::UnsavedChangesDialog { file_path, pending });
        cx.notify();
        true
    }

    pub(crate) fn execute_pending_dirty_action(
        &mut self,
        pending: PendingDirtyAction,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.editor.dirty = false;
        match pending {
            PendingDirtyAction::OpenFile(rel) => {
                self.open_project_file_in_viewer_unchecked(&rel, cx);
            }
            PendingDirtyAction::CloseFile(rel) => self.close_editor_tab(&rel, cx),
            PendingDirtyAction::OpenRevision { commit_sha, path } => {
                self.open_editor_revision(commit_sha, path, cx);
            }
            PendingDirtyAction::SwitchRepo(index) => {
                self.switch_repo_unchecked(index, cx);
            }
            PendingDirtyAction::SwitchWorktree { name, path } => {
                self.switch_to_worktree_context_unchecked(&name, path, cx);
            }
            PendingDirtyAction::ReturnToMainWorktree => {
                self.exit_linked_worktree_unchecked(cx);
            }
            PendingDirtyAction::CloseWindow => {
                if let Some(win) = window {
                    win.remove_window();
                } else {
                    cx.quit();
                }
            }
        }
    }

    pub(crate) fn switch_repo(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.repos.len() {
            return;
        }
        if index != self.active_repo_idx
            && self.guard_unsaved_editor(PendingDirtyAction::SwitchRepo(index), cx)
        {
            return;
        }
        self.switch_repo_unchecked(index, cx);
    }

    pub(crate) fn is_github_loading(&self) -> bool {
        self.github_loading_count > 0
    }

    pub(crate) fn switch_repo_unchecked(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.repos.len() {
            self.persist_active_commit_draft(cx);
            self.active_repo_idx = index;
            self.worktrees.active_override = None;
            self.async_seqs.invalidate_repo_scoped();
            self.diff_load_seq = self.diff_load_seq.wrapping_add(1);
            self.history.load_seq = self.history.load_seq.wrapping_add(1);
            self.history.detail_seq = self.history.detail_seq.wrapping_add(1);
            self.active_working_diff = None;
            self.active_commit_diff = None;
            self.active_diff_highlight = None;
            self.active_github_remote = None;
            self.active_github_repo_info = None;
            self.pull_requests.clear();
            self.selected_pr_number = None;
            self.active_pr_detail = None;
            self.ci_by_ref.clear();
            self.github_error = None;
            self.active_conflict_path = None;
            self.active_conflict = None;
            self.selected_stash_preview = None;
            self.selected_stash_file = None;
            self.selected_shelf_id = None;
            self.selected_shelf_files.clear();
            self.active_stash_diff = None;
            self.file_history_path = None;
            self.file_history_commits.clear();
            self.file_blame_lines.clear();
            self.compare_summary = None;
            self.compare_selected_file = None;
            self.compare_file_diff = None;
            if matches!(
                self.overlay,
                Some(
                    ActiveOverlay::SmartPushDialog { .. }
                        | ActiveOverlay::CommitReviewDialog { .. }
                        | ActiveOverlay::MergeDialog { .. }
                        | ActiveOverlay::RebaseDialog { .. }
                        | ActiveOverlay::InteractiveRebaseDialog { .. }
                        | ActiveOverlay::CherryPickDialog { .. }
                        | ActiveOverlay::ResetDialog { .. }
                        | ActiveOverlay::WorktreeSyncDialog { .. }
                        | ActiveOverlay::CreateWorktreeDialog { .. }
                        | ActiveOverlay::RemoveWorktreeDialog { .. }
                        | ActiveOverlay::BranchDialog { .. }
                        | ActiveOverlay::PushTagDialog { .. }
                        | ActiveOverlay::RemoteDialog { .. }
                        | ActiveOverlay::SaveStashDialog { .. }
                        | ActiveOverlay::StashBranchDialog { .. }
                        | ActiveOverlay::ShelveFilesDialog { .. }
                        | ActiveOverlay::ExtractCommitFileDialog { .. }
                        | ActiveOverlay::PublishGitHubDialog { .. }
                        | ActiveOverlay::CreatePrDialog { .. }
                        | ActiveOverlay::ForkSyncConflictDialog { .. }
                        | ActiveOverlay::NestedReposConfirmDialog { .. }
                )
            ) {
                self.overlay = None;
                self.modal_subscriptions.clear();
            }
            self.history.selected_commit_indices.clear();
            self.history.multi_commit_summary = None;
            self.project_files.clear();
            self.project_dirs.clear();
            self.project_loading.clear();
            self.project_search_results.clear();
            self.project_status.clear();
            self.editor.tabs.clear();
            self.editor.tab_buffers.clear();
            self.editor.file_path = None;
            self.editor.dirty = false;
            self.restore_active_commit_draft(cx);
            let path = self.repos[index].path.clone();
            let name = self.repos[index].name.clone();
            self.record_recent_repo_path(&path);
            self.status_bar.update(cx, |bar, cx| {
                bar.set_worktree_path(path, cx);
                bar.push_notice(NoticeLevel::Info, format!("Active repo: {name}"), cx);
            });
            self.reconfigure_auto_fetch_targets();
            self.refresh_active_repo(cx);
            self.refresh_github_context(cx);
            cx.notify();
        }
    }

    pub(crate) fn exit_linked_worktree(&mut self, cx: &mut Context<Self>) {
        if self.guard_unsaved_editor(PendingDirtyAction::ReturnToMainWorktree, cx) {
            return;
        }
        self.exit_linked_worktree_unchecked(cx);
    }

    pub(crate) fn exit_linked_worktree_unchecked(&mut self, cx: &mut Context<Self>) {
        self.worktrees.active_override = None;
        self.editor.file_path = None;
        self.editor.dirty = false;
        self.editor.tabs.clear();
        self.editor.tab_buffers.clear();
        self.project_dirs.clear();
        self.project_files.clear();
        self.project_loading.clear();
        if let Some(repo) = self.repos.get_mut(self.active_repo_idx) {
            repo.linked_worktree = None;
            let name = repo.name.clone();
            let path = repo.path.clone();
            self.status_bar.update(cx, |bar, cx| {
                bar.set_worktree_path(path, cx);
                bar.push_notice(
                    NoticeLevel::Info,
                    format!("Returned to primary worktree ({name})"),
                    cx,
                );
            });
            self.refresh_active_repo(cx);
            cx.notify();
        }
    }

    pub(crate) fn checkout_branch(&mut self, branch_name: &str, cx: &mut Context<Self>) {
        self.perform_branch_checkout(branch_name, CheckoutDirtyStrategy::FailIfDirty, cx);
    }

    pub(crate) fn toggle_branch_favorite(&mut self, branch_name: &str, cx: &mut Context<Self>) {
        if let Some(b) = self.branches.iter_mut().find(|b| b.name == branch_name) {
            b.favorite = !b.favorite;
            if let Some(repo_key) = self.active_repo().map(|r| r.path.clone()) {
                let favs: Vec<String> = self
                    .branches
                    .iter()
                    .filter(|br| br.favorite)
                    .map(|br| br.name.clone())
                    .collect();
                let _ = self.prefs_store.update(|p| {
                    if favs.is_empty() {
                        p.favorite_refs.remove(&repo_key);
                    } else {
                        p.favorite_refs.insert(repo_key, favs);
                    }
                });
            }
            cx.notify();
        }
    }

    pub(crate) fn persist_branch_view_preferences(&self) {
        let fav_only = self.sidebar.branches_favorites_only;
        let show_tags = self.sidebar.branches_show_tags;
        let group_slash = self.sidebar.branches_group_by_slash;
        let click_filter = self.sidebar.branches_click_filters_log;
        let _ = self.prefs_store.update(|p| {
            p.branches_favorites_only = fav_only;
            p.branches_show_tags = show_tags;
            p.branches_group_by_slash = group_slash;
            p.branches_click_filters_log = click_filter;
        });
    }

    /// Full-width live progress banner shown directly above the bottom status bar during active
    /// Fetch, Pull, Push, or Clone operations.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_remote_progress_banner(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (kind_label, percent, detail) = match &self.sync_activity {
            SyncActivity::Idle => return None,
            SyncActivity::Fetching { percent, detail } => ("FETCH", *percent, detail.as_str()),
            SyncActivity::Pulling { percent, detail } => ("PULL", *percent, detail.as_str()),
            SyncActivity::Pushing { percent, detail } => ("PUSH", *percent, detail.as_str()),
            SyncActivity::Cloning { percent, detail } => ("CLONE", *percent, detail.as_str()),
        };
        let palette = active_palette();
        let is_tr = active_locale() == Locale::Tr;
        let clamped_pct = f32::from(percent.min(100));
        Some(
            div()
                .id("remote-progress-banner")
                .w_full()
                .h(px(26.0))
                .px(px(10.0))
                .bg(palette.chrome.gpui())
                .border_t_1()
                .border_color(palette.active_border.gpui())
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(palette.primary.gpui())
                                .text_size(px(10.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(palette.primary_text.gpui())
                                .flex_shrink_0()
                                .child(kind_label),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_family(crate::theme::active_code_font())
                                .text_color(palette.text.gpui())
                                .truncate()
                                .child(detail.to_string()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .w(px(120.0))
                                .h(px(6.0))
                                .rounded(px(3.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(px((120.0 * clamped_pct / 100.0).max(4.0)))
                                        .bg(palette.primary.gpui()),
                                ),
                        )
                        .child(
                            div()
                                .w(px(32.0))
                                .text_size(px(10.5))
                                .font_family(crate::theme::active_code_font())
                                .text_color(palette.muted.gpui())
                                .child(format!("{percent}%")),
                        )
                        .child(
                            div()
                                .id("remote-progress-cancel-btn")
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.danger.gpui())
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(palette.primary_text.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::CancelActiveSync,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(if is_tr { "İptal" } else { "Cancel" }),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn select_center_tab(&mut self, tab: CenterTab, cx: &mut Context<Self>) {
        self.rail_tab = match tab {
            CenterTab::FileViewer => ActivityRailTab::Files,
            CenterTab::PrDiff => ActivityRailTab::GitHub,
            _ => ActivityRailTab::Git,
        };
        self.center_tab = tab;
        let idx = match tab {
            CenterTab::Log => 0,
            CenterTab::Changes => 1,
            CenterTab::CommitDiff => 2,
            CenterTab::FileViewer => 3,
            CenterTab::StashDiff => 4,
            CenterTab::PrDiff => 5,
            CenterTab::Conflicts => 6,
            CenterTab::FileHistory => 7,
            CenterTab::Compare => 8,
            CenterTab::RepoManage => 9,
        };
        self.center_tab_scroll.scroll_to_item(idx);

        match tab {
            CenterTab::Changes => {
                self.sidebar.tab = SidebarTab::Changes;
                self.layout.sidebar_visible = true;
                if self.active_working_diff.is_none() && !self.changes.working_files.is_empty() {
                    let target_idx = self
                        .changes
                        .selected_change_idx
                        .min(self.changes.working_files.len() - 1);
                    self.select_working_change(target_idx, cx);
                    return;
                }
            }
            CenterTab::CommitDiff => {
                if self.layout.inspector_dock == InspectorDock::Hidden {
                    self.layout.inspector_dock = InspectorDock::Right;
                }
                if self.active_commit_diff.is_none()
                    && self
                        .selected_commit()
                        .is_some_and(|c| !c.changed_files.is_empty())
                {
                    self.reload_active_diff(true, cx);
                    return;
                }
            }
            CenterTab::StashDiff => {
                self.sidebar.tab = SidebarTab::Stashes;
                self.layout.sidebar_visible = true;
            }
            CenterTab::PrDiff => {
                self.sidebar.tab = SidebarTab::Prs;
                self.layout.sidebar_visible = true;
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn select_sidebar_tab(&mut self, tab: SidebarTab, cx: &mut Context<Self>) {
        self.rail_tab = ActivityRailTab::Git;
        self.sidebar.tab = tab;
        match tab {
            SidebarTab::Changes => {
                self.center_tab = CenterTab::Changes;
                if self.active_working_diff.is_none() && !self.changes.working_files.is_empty() {
                    let target_idx = self
                        .changes
                        .selected_change_idx
                        .min(self.changes.working_files.len() - 1);
                    self.select_working_change(target_idx, cx);
                    return;
                }
            }
            SidebarTab::Stashes => self.center_tab = CenterTab::StashDiff,
            SidebarTab::Prs => self.center_tab = CenterTab::PrDiff,
            SidebarTab::Repos | SidebarTab::Worktrees => {}
        }
        cx.notify();
    }

    pub(crate) fn toggle_inspector_dock(&mut self, cx: &mut Context<Self>) {
        self.layout.inspector_dock = match self.layout.inspector_dock {
            InspectorDock::Right => InspectorDock::Bottom,
            InspectorDock::Bottom | InspectorDock::Hidden => InspectorDock::Right,
        };
        self.persist_layout_preferences();
        cx.notify();
    }

    pub(crate) fn set_theme_pref(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let _ = update_theme_preference(&self.prefs_store, mode);
        apply_native_window_appearance(mode, cx);
        cx.notify();
    }

    pub(crate) fn set_high_contrast_pref(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let _ = update_high_contrast_preference(&self.prefs_store, enabled);
        let locale = active_locale();
        let msg = match (locale, enabled) {
            (Locale::Tr, true) => "Yüksek kontrast modu etkinleştirildi (WCAG AAA)",
            (Locale::Tr, false) => "Yüksek kontrast modu kapatıldı",
            (Locale::En, true) => "High contrast mode enabled (WCAG AAA)",
            (Locale::En, false) => "High contrast mode disabled",
        };
        self.status_bar.update(cx, |bar, cx| {
            bar.push_notice(NoticeLevel::Info, msg, cx);
        });
        cx.notify();
    }

    pub(crate) fn step_focus_zone(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewport_width: f32 = window.bounds().size.width.into();
        let effective = self.layout.effective_for_width(viewport_width);
        let inspector_visible = effective.inspector_dock != InspectorDock::Hidden;
        let zone = if forward {
            self.focus_order
                .step_next(effective.show_sidebar, inspector_visible)
        } else {
            self.focus_order
                .step_prev(effective.show_sidebar, inspector_visible)
        };
        let announcement = zone.a11y().announcement(active_locale());
        self.status_bar.update(cx, |bar, cx| {
            bar.set_hover_hint(Some(announcement), cx);
        });
        cx.notify();
    }

    pub(crate) fn activate_focused_zone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(zone) = self.focus_order.active_zone else {
            return;
        };
        if !self.focus_order.ring_visible {
            return;
        }
        match zone {
            FocusZone::TopBarRepoPicker => {
                self.open_quick_picker(QuickPickerKind::RepoPicker, window, cx);
            }
            FocusZone::TopBarBranchPicker => {
                self.open_quick_picker(QuickPickerKind::BranchPicker, window, cx);
            }
            FocusZone::TopBarSyncControls => {
                self.start_async_fetch(cx);
            }
            FocusZone::ActivityRail => {
                self.rail_tab = match self.rail_tab {
                    ActivityRailTab::Git => ActivityRailTab::Files,
                    ActivityRailTab::Files => ActivityRailTab::GitHub,
                    ActivityRailTab::GitHub => ActivityRailTab::Settings,
                    ActivityRailTab::Settings => ActivityRailTab::Git,
                };
                if self.rail_tab == ActivityRailTab::Files {
                    self.center_tab = CenterTab::FileViewer;
                }
                cx.notify();
            }
            FocusZone::SidebarTabs => {
                let next = match self.sidebar.tab {
                    SidebarTab::Repos => SidebarTab::Changes,
                    SidebarTab::Changes => SidebarTab::Worktrees,
                    SidebarTab::Worktrees => SidebarTab::Stashes,
                    SidebarTab::Stashes => SidebarTab::Prs,
                    SidebarTab::Prs => SidebarTab::Repos,
                };
                self.select_sidebar_tab(next, cx);
            }
            FocusZone::SidebarList => {
                self.select_sidebar_tab(self.sidebar.tab, cx);
            }
            FocusZone::CenterTabStrip => {
                let next = match self.center_tab {
                    CenterTab::Log => CenterTab::Changes,
                    CenterTab::Changes => CenterTab::CommitDiff,
                    CenterTab::CommitDiff => CenterTab::FileViewer,
                    CenterTab::FileViewer => CenterTab::StashDiff,
                    CenterTab::StashDiff => CenterTab::PrDiff,
                    CenterTab::PrDiff => CenterTab::Conflicts,
                    CenterTab::Conflicts => CenterTab::FileHistory,
                    CenterTab::FileHistory => CenterTab::Compare,
                    CenterTab::Compare => CenterTab::RepoManage,
                    CenterTab::RepoManage => CenterTab::Log,
                };
                self.execute_command(CommandId::SelectCenterTab(next), window, cx);
            }
            FocusZone::CenterMainPane => {
                self.focus_handle.focus(window, cx);
            }
            FocusZone::InspectorPanel => {
                self.execute_command(CommandId::CopyCommitSha, window, cx);
            }
        }
    }

    pub(crate) fn set_locale_pref(
        &mut self,
        pref: LocalePreference,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.prefs_store.update(|p| p.locale = pref);
        let locale = active_locale();
        crate::app_menu::install_app_menus(cx, locale);
        let strings = UiStrings::for_locale(locale);
        self.sidebar.branch_filter_input.update(cx, |f, cx| {
            f.set_placeholder(strings.branch_filter_placeholder, cx);
        });
        self.commit_summary_input.update(cx, |f, cx| {
            f.set_placeholder(strings.commit_summary_placeholder, cx);
        });
        self.commit_body_input.update(cx, |f, cx| {
            f.set_placeholder(strings.commit_body_placeholder, cx);
        });
        self.history.search_input.update(cx, |f, cx| {
            f.set_placeholder(
                if locale == Locale::Tr {
                    "Ara: anahtar kelime, SHA, author:, branch:, after:, path:..."
                } else {
                    "Search: keyword, SHA, author:, branch:, after:, path:..."
                },
                cx,
            );
        });
        self.github_repo_search_input.update(cx, |f, cx| {
            f.set_placeholder(
                if locale == Locale::Tr {
                    "GitHub depolarında ara..."
                } else {
                    "Search GitHub repos..."
                },
                cx,
            );
        });
        self.conflict_editor_input.update(cx, |f, cx| {
            f.set_placeholder(
                if locale == Locale::Tr {
                    "Çözümlenmiş dosya içeriği..."
                } else {
                    "Resolved file content..."
                },
                cx,
            );
        });
        self.editor.find_input.update(cx, |f, cx| {
            f.set_placeholder(
                if locale == Locale::Tr {
                    "Bul (Ctrl+F)..."
                } else {
                    "Find (Ctrl+F)..."
                },
                cx,
            );
        });
        self.editor.goto_input.update(cx, |f, cx| {
            f.set_placeholder(
                if locale == Locale::Tr {
                    "Satır #"
                } else {
                    "Line #"
                },
                cx,
            );
        });
        self.status_bar.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub(crate) fn adjust_zoom(
        &mut self,
        delta: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let updated = adjust_ui_scale(&self.prefs_store, delta);
        self.apply_typography_preferences(&updated, Some(window), true);
        let pct = self.typography.zoom_percent();
        self.status_bar
            .update(cx, |bar, cx| bar.set_zoom_percent(pct, cx));
        cx.notify();
    }

    pub(crate) fn apply_typography_preferences(
        &mut self,
        prefs: &gitrust_core::AppPreferences,
        window: Option<&mut Window>,
        metrics_changed: bool,
    ) {
        let mut next = TypographyMetrics::from_preferences(prefs);
        let resolved =
            resolve_available_code_font(&next.code_font_family, &self.available_mono_fonts);
        next.code_font_family.clone_from(&resolved);
        set_active_code_font(resolved);
        self.typography = next;
        if let Some(win) = window {
            win.set_rem_size(px(self.typography.rem_size_px));
        }
        self.editor.soft_wrap = prefs.editor_soft_wrap;
        self.editor.show_line_numbers = prefs.editor_line_numbers;
        self.editor.show_git_markers = prefs.editor_git_markers;
        self.editor.inline_blame = prefs.editor_inline_blame;
        if metrics_changed {
            let rev = crate::theme::bump_style_rev();
            self.editor.last_style_rev = rev;
        }
    }

    pub(crate) fn update_code_typography(
        &mut self,
        metrics_changed: bool,
        mutate: impl FnOnce(&mut gitrust_core::AppPreferences),
        cx: &mut Context<Self>,
    ) {
        let updated = self.prefs_store.update(mutate);
        self.apply_typography_preferences(&updated, None, metrics_changed);
        cx.notify();
    }

    pub(crate) fn open_quick_picker(
        &mut self,
        kind: QuickPickerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let strings = UiStrings::for_locale(active_locale());
        let placeholder = match kind {
            QuickPickerKind::CommandPalette => strings.command_palette_placeholder,
            QuickPickerKind::RepoPicker => strings.repo_picker_placeholder,
            QuickPickerKind::BranchPicker => strings.branch_picker_placeholder,
        };
        self.quick_picker_input.update(cx, |field, cx| {
            field.set_placeholder(placeholder, cx);
            field.clear(cx);
            field.focus(window, cx);
        });
        self.overlay = Some(ActiveOverlay::QuickPicker {
            kind,
            query: String::new(),
            selected_row: 0,
        });
        cx.notify();
    }

    pub(crate) fn open_context_menu(
        &mut self,
        x: f32,
        y: f32,
        items: Vec<ContextMenuItem>,
        cx: &mut Context<Self>,
    ) {
        self.overlay = Some(ActiveOverlay::ContextMenu(ContextMenuState {
            x,
            y,
            items,
            open_submenu_idx: None,
        }));
        cx.notify();
    }

    pub(crate) fn trigger_commit_preview(&mut self, and_push: bool, cx: &mut Context<Self>) {
        self.execute_real_commit(and_push, None, cx);
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn execute_command(
        &mut self,
        cmd: CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlay = None;
        match cmd {
            CommandId::OpenCommandPalette => {
                self.open_quick_picker(QuickPickerKind::CommandPalette, window, cx);
                return;
            }
            CommandId::OpenRepoPicker => {
                self.open_quick_picker(QuickPickerKind::RepoPicker, window, cx);
                return;
            }
            CommandId::OpenBranchPicker => {
                self.open_quick_picker(QuickPickerKind::BranchPicker, window, cx);
                return;
            }
            CommandId::FocusChanges => {
                self.select_sidebar_tab(SidebarTab::Changes, cx);
            }
            CommandId::FocusLog => {
                self.rail_tab = ActivityRailTab::Git;
                self.center_tab = CenterTab::Log;
            }
            CommandId::SelectCenterTab(tab) => {
                self.select_center_tab(tab, cx);
                return;
            }
            CommandId::ToggleSidebar => {
                self.layout.sidebar_visible = !self.layout.sidebar_visible;
                self.persist_layout_preferences();
            }
            CommandId::ToggleDetachedBranches => {
                self.layout.branches_detached_in_log = !self.layout.branches_detached_in_log;
                self.persist_layout_preferences();
            }
            CommandId::ToggleInspectorDock => {
                self.toggle_inspector_dock(cx);
                return;
            }
            CommandId::FetchActive => {
                self.start_async_fetch(cx);
                return;
            }
            CommandId::PullActive => {
                self.execute_command(CommandId::OpenPullStrategyDialog, window, cx);
                return;
            }
            CommandId::PushActive | CommandId::ForcePushLeaseConfirm => {
                self.execute_command(CommandId::OpenSmartPushDialog(None), window, cx);
                return;
            }
            CommandId::DiscardChangesConfirm => {
                let (entries, scope_is_selected) = select_entries_for_discard(
                    self.changes.staging_mode,
                    &self.changes.status_entries,
                    &self.changes.unified_selection,
                );
                if entries.is_empty() {
                    let msg = if active_locale() == Locale::Tr {
                        if scope_is_selected {
                            "Geri alınacak seçili dosya yok."
                        } else {
                            "Geri alınacak çalışma ağacı değişikliği yok."
                        }
                    } else if scope_is_selected {
                        "No selected files to discard."
                    } else {
                        "No working tree changes to discard."
                    };
                    self.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Warning, msg, cx);
                    });
                    return;
                }
                self.overlay = Some(ActiveOverlay::DiscardChangesDialog {
                    entries,
                    include_untracked: false,
                    scope_is_selected,
                });
            }
            CommandId::CommitStaged => {
                self.execute_real_commit(false, Some(window), cx);
                return;
            }
            CommandId::ZoomIn => {
                self.adjust_zoom(Some(UI_SCALE_STEP), window, cx);
                return;
            }
            CommandId::ZoomOut => {
                self.adjust_zoom(Some(-UI_SCALE_STEP), window, cx);
                return;
            }
            CommandId::ZoomReset => {
                self.adjust_zoom(None, window, cx);
                return;
            }
            CommandId::CycleTheme => {
                let next = match theme_mode() {
                    ThemeMode::System => ThemeMode::Dark,
                    ThemeMode::Dark => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::System,
                };
                self.set_theme_pref(next, cx);
                return;
            }
            CommandId::ToggleHighContrast => {
                self.set_high_contrast_pref(!high_contrast_enabled(), cx);
                return;
            }
            CommandId::CheckForUpdates => {
                self.open_update_dialog(cx);
                return;
            }
            CommandId::ToggleLocale => {
                let next = match active_locale() {
                    Locale::En => LocalePreference::Tr,
                    Locale::Tr => LocalePreference::En,
                };
                self.set_locale_pref(next, window, cx);
                return;
            }
            CommandId::OpenSettings => {
                self.rail_tab = ActivityRailTab::Settings;
            }
            CommandId::OpenShortcutsDialog => {
                self.overlay = Some(ActiveOverlay::ShortcutsDialog);
            }
            CommandId::OpenAboutDialog => {
                self.overlay = Some(ActiveOverlay::AboutDialog);
            }
            CommandId::RenameBranch(target) => {
                let old_name = target.unwrap_or_else(|| {
                    self.active_repo()
                        .map_or_else(|| "main".to_string(), |r| r.active_branch.clone())
                });
                self.open_branch_dialog(BranchDialogMode::RenameBranch { old_name }, window, cx);
                return;
            }
            CommandId::CopyCommitSha => {
                if let Some(c) = self.selected_commit() {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(c.sha.clone()));
                }
            }
            CommandId::CheckoutBranch(name) => {
                self.checkout_branch(&name, cx);
                return;
            }
            CommandId::SwitchRepo(idx) => {
                self.switch_repo(idx, cx);
                return;
            }
            other => {
                if !self.handle_git_command(other.clone(), window, cx)
                    && !self.handle_github_command(other.clone(), window, cx)
                {
                    let _ = self.handle_advanced_command(other, window, cx);
                }
            }
        }
        cx.notify();
    }

    fn picker_rows_for(&self, kind: QuickPickerKind) -> Vec<PickerRow> {
        let locale = active_locale();
        match kind {
            QuickPickerKind::CommandPalette => build_command_palette_items(locale),
            QuickPickerKind::RepoPicker => self
                .repos
                .iter()
                .enumerate()
                .map(|(idx, r)| PickerRow {
                    id: CommandId::SwitchRepo(idx),
                    primary: r.name.clone(),
                    secondary: Some(r.path.clone()),
                    badge: Some(r.active_branch.clone()),
                    shortcut: None,
                    active: idx == self.active_repo_idx,
                })
                .collect(),
            QuickPickerKind::BranchPicker => self
                .branches
                .iter()
                .filter(|b| matches!(b.kind, RefKind::Head | RefKind::Local))
                .map(|b| {
                    let badge = match b.kind {
                        RefKind::Head => "HEAD",
                        RefKind::Local => {
                            if locale == Locale::Tr {
                                "yerel"
                            } else {
                                "local"
                            }
                        }
                        RefKind::Remote | RefKind::Tag => "",
                    };
                    PickerRow {
                        id: CommandId::CheckoutBranch(b.name.clone()),
                        primary: b.name.clone(),
                        secondary: None,
                        badge: Some(badge.to_string()),
                        shortcut: None,
                        active: b.kind == RefKind::Head,
                    }
                })
                .collect(),
        }
    }

    fn confirm_active_quick_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ActiveOverlay::QuickPicker {
            kind,
            query,
            selected_row,
        }) = self.overlay.clone()
        else {
            return;
        };
        let all_rows = self.picker_rows_for(kind);
        let filtered = filter_picker_rows(&query, &all_rows);
        if let Some(chosen) = filtered.get(selected_row) {
            let cmd = chosen.id.clone();
            self.execute_command(cmd, window, cx);
            self.focus_handle.focus(window, cx);
        }
    }

    fn handle_overlay_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ActiveOverlay::QuickPicker {
            kind,
            query,
            selected_row,
        }) = self.overlay.clone()
        else {
            return;
        };

        let all_rows = self.picker_rows_for(kind);
        let len = filter_picker_rows(&query, &all_rows).len();
        match event.keystroke.key.as_str() {
            "up" if len > 0 => {
                if let Some(ActiveOverlay::QuickPicker {
                    selected_row: ref mut sel,
                    ..
                }) = self.overlay
                {
                    *sel = if selected_row == 0 {
                        len - 1
                    } else {
                        selected_row - 1
                    };
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "down" if len > 0 => {
                if let Some(ActiveOverlay::QuickPicker {
                    selected_row: ref mut sel,
                    ..
                }) = self.overlay
                {
                    *sel = (selected_row + 1) % len;
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "enter" => {
                self.confirm_active_quick_picker(window, cx);
                cx.stop_propagation();
            }
            "escape" => {
                self.overlay = None;
                self.focus_handle.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((target, last_pos)) = self.active_drag else {
            return;
        };
        let dx: f32 = (event.position.x - last_pos.x).into();
        let dy: f32 = (event.position.y - last_pos.y).into();

        match target {
            DragTarget::SidebarWidth => {
                self.layout
                    .set_sidebar_width(self.layout.sidebar_width + dx);
            }
            DragTarget::BranchesDrawerHeight => {
                self.layout
                    .set_branches_drawer_height(self.layout.branches_drawer_height - dy);
            }
            DragTarget::InspectorSize => match self.layout.inspector_dock {
                InspectorDock::Right => {
                    self.layout
                        .set_inspector_width(self.layout.inspector_width - dx);
                }
                InspectorDock::Bottom => {
                    self.layout
                        .set_inspector_height(self.layout.inspector_height - dy);
                }
                InspectorDock::Hidden => {}
            },
            DragTarget::CommitBoxHeight => {
                self.layout
                    .set_commit_box_height(self.layout.commit_box_height - dy);
            }
            DragTarget::MarkdownSplit => {
                let width =
                    (f32::from(window.viewport_size().width) - 235.0 - self.layout.sidebar_width)
                        .max(300.0);
                self.editor.split_ratio = (self.editor.split_ratio + dx / width).clamp(0.2, 0.8);
            }
            DragTarget::HistoryScrollbar => {
                if event.pressed_button != Some(MouseButton::Left) {
                    self.active_drag = None;
                    cx.notify();
                    return;
                }
                if let Some((track_top, thumb)) =
                    self.history.log_list_state.vertical_scrollbar_metrics(
                        crate::workspace::graph_view::SCROLLBAR_TRACK_PAD_Y,
                        crate::workspace::graph_view::SCROLLBAR_MIN_THUMB_PX,
                    )
                {
                    let next_top = crate::components::virtual_list::scroll_top_for_thumb_drag(
                        f32::from(event.position.y),
                        track_top,
                        self.history.log_scrollbar_grab_offset,
                        thumb,
                    );
                    self.history.log_list_state.set_scroll_top(next_top);
                }
            }
        }
        self.active_drag = Some((target, event.position));
        cx.notify();
    }

    fn handle_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((target, _)) = self.active_drag.take() {
            if !matches!(
                target,
                DragTarget::MarkdownSplit | DragTarget::HistoryScrollbar
            ) {
                self.persist_layout_preferences();
            }
            cx.notify();
        }
    }

    #[allow(clippy::too_many_lines)]
    fn render_active_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let overlay = self.overlay.clone()?;
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());

        match overlay {
            ActiveOverlay::QuickPicker {
                kind,
                query,
                selected_row,
            } => {
                let title = match kind {
                    QuickPickerKind::CommandPalette => strings.command_palette_title,
                    QuickPickerKind::RepoPicker => strings.tab_repos,
                    QuickPickerKind::BranchPicker => strings.branches_drawer_title,
                };
                let all_rows = self.picker_rows_for(kind);
                let filtered = filter_picker_rows(&query, &all_rows);

                let mut rows_col = div()
                    .id("quick-picker-rows")
                    .w_full()
                    .max_h(px(300.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(1.0));

                if filtered.is_empty() {
                    rows_col = rows_col.child(
                        div()
                            .p(px(8.0))
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(strings.no_matches),
                    );
                } else {
                    for (idx, row) in filtered.iter().take(50).enumerate() {
                        let is_sel = idx == selected_row;
                        let cmd = row.id.clone();
                        rows_col = rows_col.child(
                            div()
                                .id(("picker-row", idx))
                                .px(px(8.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .bg(if is_sel {
                                    palette.active.gpui()
                                } else {
                                    gpui::rgba(0x0000_0000)
                                })
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.execute_command(cmd.clone(), window, cx);
                                        this.focus_handle.focus(window, cx);
                                    }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(if row.active {
                                                    gpui::FontWeight::BOLD
                                                } else {
                                                    gpui::FontWeight::NORMAL
                                                })
                                                .text_color(if row.active {
                                                    palette.primary.gpui()
                                                } else {
                                                    palette.text.gpui()
                                                })
                                                .truncate()
                                                .child(row.primary.clone()),
                                        )
                                        .when_some(row.secondary.clone(), |el, sec| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(palette.subtle.gpui())
                                                    .truncate()
                                                    .child(sec),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .flex_shrink_0()
                                        .when_some(row.badge.clone(), |el, badge| {
                                            el.child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(palette.card.gpui())
                                                    .font_family(crate::theme::active_code_font())
                                                    .text_xs()
                                                    .text_color(palette.muted.gpui())
                                                    .child(badge),
                                            )
                                        })
                                        .when_some(row.shortcut.clone(), |el, sc| {
                                            el.child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(palette.chrome.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .font_family(crate::theme::active_code_font())
                                                    .text_xs()
                                                    .text_color(palette.muted.gpui())
                                                    .child(sc),
                                            )
                                        }),
                                ),
                        );
                    }
                }

                Some(
                    div()
                        .id("quick-picker-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(gpui::rgba(0x00_00_00_66))
                        .flex()
                        .items_start()
                        .justify_center()
                        .pt(px(42.0))
                        .px(px(14.0))
                        .on_key_down(cx.listener(Self::handle_overlay_key_down))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.overlay = None;
                                this.focus_handle.focus(window, cx);
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .id("quick-picker-card")
                                .w_full()
                                .max_w(px(480.0))
                                .p(px(8.0))
                                .rounded(px(8.0))
                                .bg(palette.popup.gpui())
                                .border_1()
                                .border_color(palette.border_strong.gpui())
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .text_xs()
                                        .child(
                                            div()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.muted.gpui())
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_color(palette.subtle.gpui())
                                                .child("↑↓ · Enter · Esc"),
                                        ),
                                )
                                .child(self.quick_picker_input.clone())
                                .child(rows_col),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::ContextMenu(menu) => {
                let viewport_w: f32 = window.bounds().size.width.into();
                let viewport_h: f32 = window.bounds().size.height.into();
                let bounds = compute_context_menu_bounds(
                    menu.x,
                    menu.y,
                    viewport_w,
                    viewport_h,
                    &menu.items,
                );
                let open_submenu_idx = menu.open_submenu_idx;

                let mut col = div()
                    .id("context-menu-card")
                    .absolute()
                    .left(px(bounds.x))
                    .top(px(bounds.y))
                    .w(px(bounds.width))
                    .max_h(px(bounds.max_height))
                    .overflow_y_scroll()
                    .p(px(5.0))
                    .rounded(px(8.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

                let mut submenu_panel: Option<gpui::AnyElement> = None;

                for (idx, item) in menu.items.into_iter().enumerate() {
                    match item {
                        ContextMenuItem::Header(title) => {
                            col = col.child(
                                div()
                                    .w_full()
                                    .px(px(8.0))
                                    .pt(px(4.0))
                                    .pb(px(1.5))
                                    .text_size(px(10.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.subtle.gpui())
                                    .truncate()
                                    .child(title),
                            );
                        }
                        ContextMenuItem::Separator => {
                            col = col.child(
                                div()
                                    .w_full()
                                    .h(px(1.0))
                                    .my(px(2.5))
                                    .bg(palette.border.gpui()),
                            );
                        }
                        ContextMenuItem::Action {
                            id,
                            label,
                            shortcut,
                            danger,
                            enabled,
                            subtitle,
                            checked,
                        } => {
                            let text_color = if !enabled {
                                palette.subtle.gpui()
                            } else if danger {
                                palette.danger.gpui()
                            } else {
                                palette.text.gpui()
                            };
                            col = col.child(
                                div()
                                    .id(("ctx-menu-item", idx))
                                    .w_full()
                                    .min_w_0()
                                    .px(px(8.0))
                                    .py(px(3.5))
                                    .rounded(px(4.0))
                                    .when(enabled, |el| {
                                        el.hover(|s| s.bg(palette.hover.gpui()))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    this.execute_command(id.clone(), window, cx);
                                                }),
                                            )
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .text_xs()
                                    .text_color(text_color)
                                    .when_some(checked, |el, is_checked| {
                                        el.child(
                                            div()
                                                .w(px(12.0))
                                                .flex_shrink_0()
                                                .text_size(px(10.0))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(if is_checked {
                                                    palette.primary.gpui()
                                                } else {
                                                    palette.subtle.gpui()
                                                })
                                                .child(if is_checked { "✓" } else { "" }),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(div().truncate().child(label))
                                            .when_some(subtitle, |el, sub| {
                                                el.child(
                                                    div()
                                                        .text_size(px(10.0))
                                                        .text_color(palette.subtle.gpui())
                                                        .truncate()
                                                        .child(sub),
                                                )
                                            }),
                                    )
                                    .when_some(shortcut, |el, sc| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(4.5))
                                                .py(px(0.5))
                                                .rounded(px(3.0))
                                                .bg(palette.chrome.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .font_family(crate::theme::active_code_font())
                                                .text_size(px(10.0))
                                                .text_color(palette.muted.gpui())
                                                .child(sc),
                                        )
                                    }),
                            );
                        }
                        ContextMenuItem::Submenu { label, items } => {
                            let is_open = open_submenu_idx == Some(idx);
                            col = col.child(
                                div()
                                    .id(("ctx-menu-sub", idx))
                                    .w_full()
                                    .min_w_0()
                                    .px(px(8.0))
                                    .py(px(3.5))
                                    .rounded(px(4.0))
                                    .when(is_open, |s| s.bg(palette.hover.gpui()))
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            if let Some(ActiveOverlay::ContextMenu(ref mut st)) =
                                                this.overlay
                                            {
                                                st.open_submenu_idx =
                                                    if st.open_submenu_idx == Some(idx) {
                                                        None
                                                    } else {
                                                        Some(idx)
                                                    };
                                                cx.notify();
                                            }
                                        }),
                                    )
                                    .child(div().flex_1().min_w_0().truncate().child(label))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(10.0))
                                            .text_color(palette.muted.gpui())
                                            .child("▸"),
                                    ),
                            );
                            if is_open {
                                let sub_anchor_x = if bounds.x + bounds.width + 240.0 < viewport_w {
                                    bounds.x + bounds.width + 4.0
                                } else {
                                    (bounds.x - 244.0).max(10.0)
                                };
                                let sub_anchor_y = bounds.y + (idx as f32) * 24.0;
                                let sub_bounds = compute_context_menu_bounds(
                                    sub_anchor_x,
                                    sub_anchor_y,
                                    viewport_w,
                                    viewport_h,
                                    &items,
                                );
                                let mut sub_col = div()
                                    .id("context-submenu-card")
                                    .absolute()
                                    .left(px(sub_bounds.x))
                                    .top(px(sub_bounds.y))
                                    .w(px(sub_bounds.width))
                                    .max_h(px(sub_bounds.max_height))
                                    .overflow_y_scroll()
                                    .p(px(5.0))
                                    .rounded(px(8.0))
                                    .bg(palette.popup.gpui())
                                    .border_1()
                                    .border_color(palette.border_strong.gpui())
                                    .shadow_lg()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    });
                                for (sidx, sitem) in items.into_iter().enumerate() {
                                    if let ContextMenuItem::Action {
                                        id,
                                        label,
                                        danger,
                                        enabled,
                                        subtitle,
                                        checked,
                                        ..
                                    } = sitem
                                    {
                                        sub_col = sub_col.child(
                                            div()
                                                .id(("ctx-sub-item", sidx))
                                                .w_full()
                                                .px(px(8.0))
                                                .py(px(3.5))
                                                .rounded(px(4.0))
                                                .when(enabled, |el| {
                                                    el.hover(|s| s.bg(palette.hover.gpui()))
                                                        .cursor_pointer()
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.execute_command(
                                                                        id.clone(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            ),
                                                        )
                                                })
                                                .flex()
                                                .items_center()
                                                .gap(px(6.0))
                                                .text_xs()
                                                .text_color(if !enabled {
                                                    palette.subtle.gpui()
                                                } else if danger {
                                                    palette.danger.gpui()
                                                } else {
                                                    palette.text.gpui()
                                                })
                                                .when_some(checked, |el, is_chk| {
                                                    el.child(if is_chk { "✓" } else { " " })
                                                })
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .flex()
                                                        .flex_col()
                                                        .child(div().truncate().child(label))
                                                        .when_some(subtitle, |el, sub| {
                                                            el.child(
                                                                div()
                                                                    .text_size(px(10.0))
                                                                    .text_color(
                                                                        palette.subtle.gpui(),
                                                                    )
                                                                    .truncate()
                                                                    .child(sub),
                                                            )
                                                        }),
                                                ),
                                        );
                                    }
                                }
                                submenu_panel = Some(sub_col.into_any_element());
                            }
                        }
                    }
                }

                Some(
                    div()
                        .id("context-menu-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, _, _, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        )
                        .child(col)
                        .when_some(submenu_panel, ParentElement::child)
                        .into_any_element(),
                )
            }
            ActiveOverlay::ConfirmDialog(spec) => {
                let accent = match spec.severity {
                    ConfirmSeverity::Info => palette.primary.gpui(),
                    ConfirmSeverity::Warning => palette.warning.gpui(),
                    ConfirmSeverity::Danger => palette.danger.gpui(),
                };
                Some(
                    div()
                        .id("confirm-dialog-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(gpui::rgba(0x00_00_00_78))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .id("confirm-dialog-card")
                                .w(px(400.0))
                                .p(px(12.0))
                                .rounded(px(8.0))
                                .bg(palette.popup.gpui())
                                .border_1()
                                .border_color(accent)
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(accent)
                                        .child(spec.title),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .child(spec.message),
                                )
                                .when_some(spec.target_summary, |el, target| {
                                    el.child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(5.0))
                                            .rounded(px(6.0))
                                            .bg(palette.chrome.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .font_family(crate::theme::active_code_font())
                                            .text_xs()
                                            .text_color(palette.muted.gpui())
                                            .child(target),
                                    )
                                })
                                .when_some(spec.safety_note, |el, note| {
                                    el.child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.subtle.gpui())
                                            .child(note),
                                    )
                                })
                                .child(
                                    div()
                                        .pt(px(4.0))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id("confirm-cancel-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.overlay = None;
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(strings.confirm_cancel),
                                        )
                                        .child(
                                            div()
                                                .id("confirm-proceed-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(accent)
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(MouseButton::Left, {
                                                    let on_confirm = spec.on_confirm.clone();
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.overlay = None;
                                                        this.execute_command(
                                                            on_confirm.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                        cx.notify();
                                                    })
                                                })
                                                .child(spec.confirm_label),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::DiscardChangesDialog {
                entries,
                include_untracked,
                scope_is_selected,
            } => {
                let is_tr = active_locale() == Locale::Tr;
                let tracked_count = entries.iter().filter(|e| !e.is_untracked).count();
                let untracked_count = entries.iter().filter(|e| e.is_untracked).count();
                let effective_count = tracked_count
                    + if include_untracked {
                        untracked_count
                    } else {
                        0
                    };
                let can_confirm = effective_count > 0;
                let accent = palette.danger.gpui();

                let title = if is_tr {
                    if scope_is_selected {
                        format!("Seçili Değişiklikleri Geri Al ({effective_count} dosya)")
                    } else {
                        format!(
                            "Tüm Çalışma Ağacı Değişikliklerini Geri Al ({effective_count} dosya)"
                        )
                    }
                } else if scope_is_selected {
                    format!("Discard Selected Changes ({effective_count} file(s))")
                } else {
                    format!("Discard All Unstaged Changes ({effective_count} file(s))")
                };

                let message = if is_tr {
                    if scope_is_selected {
                        format!(
                            "Yalnızca seçili dosyalar işlenecektir ({tracked_count} takipli, {untracked_count} takip edilmeyen). Takipli dosyalardaki kaydedilmemiş değişiklikler kalıcı olarak silinir."
                        )
                    } else {
                        format!(
                            "Stage edilmemiş tüm çalışma ağacı değişiklikleri geri alınacaktır ({tracked_count} takipli, {untracked_count} takip edilmeyen). Bu işlem geri alınamaz."
                        )
                    }
                } else if scope_is_selected {
                    format!(
                        "Only the selected files will be affected ({tracked_count} tracked, {untracked_count} untracked). Uncommitted edits in tracked files will be permanently discarded."
                    )
                } else {
                    format!(
                        "All unstaged working tree changes will be discarded ({tracked_count} tracked, {untracked_count} untracked). This cannot be undone."
                    )
                };

                let preview_lines: Vec<(String, bool)> = entries
                    .iter()
                    .take(6)
                    .map(|e| (e.path.clone(), e.is_untracked))
                    .collect();
                let overflow_count = entries.len().saturating_sub(preview_lines.len());
                let entries_for_confirm = entries;

                Some(
                    div()
                        .id("discard-dialog-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(gpui::rgba(0x00_00_00_78))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .id("discard-dialog-card")
                                .w(px(440.0))
                                .p(px(12.0))
                                .rounded(px(8.0))
                                .bg(palette.popup.gpui())
                                .border_1()
                                .border_color(accent)
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(accent)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .child(message),
                                )
                                .child(
                                    div()
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .rounded(px(6.0))
                                        .bg(palette.chrome.gpui())
                                        .border_1()
                                        .border_color(palette.border.gpui())
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .children(preview_lines.into_iter().map(|(p, untracked)| {
                                            let label = if untracked {
                                                if include_untracked {
                                                    format!("{p}  [untracked — delete]")
                                                } else {
                                                    format!("{p}  [untracked — kept]")
                                                }
                                            } else {
                                                p
                                            };
                                            div()
                                                .font_family(crate::theme::active_code_font())
                                                .text_xs()
                                                .text_color(if untracked && !include_untracked {
                                                    palette.subtle.gpui()
                                                } else if untracked {
                                                    palette.danger.gpui()
                                                } else {
                                                    palette.muted.gpui()
                                                })
                                                .truncate()
                                                .child(label)
                                        }))
                                        .when(overflow_count > 0, |el| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(palette.subtle.gpui())
                                                    .child(if is_tr {
                                                        format!("+{overflow_count} dosya daha...")
                                                    } else {
                                                        format!("+{overflow_count} more file(s)...")
                                                    }),
                                            )
                                        }),
                                )
                                .when(untracked_count > 0, |el| {
                                    el.child(
                                        div()
                                            .id("discard-include-untracked-toggle")
                                            .px(px(8.0))
                                            .py(px(6.0))
                                            .rounded(px(6.0))
                                            .bg(if include_untracked {
                                                palette.select_soft.gpui()
                                            } else {
                                                palette.card.gpui()
                                            })
                                            .border_1()
                                            .border_color(if include_untracked {
                                                palette.danger.gpui()
                                            } else {
                                                palette.border.gpui()
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    if let Some(
                                                        ActiveOverlay::DiscardChangesDialog {
                                                            include_untracked: flag,
                                                            ..
                                                        },
                                                    ) = &mut this.overlay
                                                    {
                                                        *flag = !*flag;
                                                        cx.notify();
                                                    }
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::BOLD)
                                                    .text_color(if include_untracked {
                                                        palette.danger.gpui()
                                                    } else {
                                                        palette.muted.gpui()
                                                    })
                                                    .child(if include_untracked { "[x]" } else { "[ ]" }),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(if include_untracked {
                                                        palette.danger.gpui()
                                                    } else {
                                                        palette.text.gpui()
                                                    })
                                                    .child(if is_tr {
                                                        format!(
                                                            "Takip edilmeyen (untracked) {untracked_count} dosyayı da diskten kalıcı olarak sil"
                                                        )
                                                    } else {
                                                        format!(
                                                            "Also permanently delete {untracked_count} untracked file(s) from disk"
                                                        )
                                                    }),
                                            ),
                                    )
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.subtle.gpui())
                                        .child(if is_tr {
                                            "İpucu: Geri dönebilmek için öncesinde Stash alabilirsiniz."
                                        } else {
                                            "Tip: Create a Stash first if you may need these edits later."
                                        }),
                                )
                                .child(
                                    div()
                                        .pt(px(4.0))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id("discard-cancel-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.overlay = None;
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(strings.confirm_cancel),
                                        )
                                        .child(
                                            div()
                                                .id("discard-proceed-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(if can_confirm {
                                                    accent
                                                } else {
                                                    palette.card.gpui()
                                                })
                                                .border_1()
                                                .border_color(if can_confirm {
                                                    accent
                                                } else {
                                                    palette.border.gpui()
                                                })
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(if can_confirm {
                                                    palette.primary_text.gpui()
                                                } else {
                                                    palette.subtle.gpui()
                                                })
                                                .when(can_confirm, |el| {
                                                    el.cursor_pointer().on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.overlay = None;
                                                            if let Some(repo) =
                                                                this.active_real_repo_path()
                                                            {
                                                                let to_discard: Vec<_> =
                                                                    entries_for_confirm
                                                                        .iter()
                                                                        .filter(|e| {
                                                                            !e.is_untracked
                                                                                || include_untracked
                                                                        })
                                                                        .cloned()
                                                                        .collect();
                                                                let count = to_discard.len();
                                                                let msg = if is_tr {
                                                                    format!(
                                                                        "{count} dosyadaki değişiklikler geri alındı"
                                                                    )
                                                                } else {
                                                                    format!(
                                                                        "Discarded changes in {count} file(s)"
                                                                    )
                                                                };
                                                                this.spawn_repo_write(
                                                                    "Discarding changes...",
                                                                    move || {
                                                                        gitrust_core::discard_paths(
                                                                            &repo,
                                                                            &to_discard,
                                                                            include_untracked,
                                                                        )
                                                                    },
                                                                    move |ws, res, cx| {
                                                                        ws.report_core_result(
                                                                            res,
                                                                            Some(msg),
                                                                            cx,
                                                                        );
                                                                        ws.refresh_active_repo(cx);
                                                                    },
                                                                    cx,
                                                                );
                                                            }
                                                            cx.notify();
                                                        }),
                                                    )
                                                })
                                                .child(if is_tr {
                                                    format!("Değişiklikleri Sil ({effective_count})")
                                                } else {
                                                    format!("Discard ({effective_count})")
                                                }),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::UnsavedChangesDialog { file_path, pending } => {
                let is_tr = active_locale() == Locale::Tr;
                let pending_save = pending.clone();
                let pending_discard = pending;
                Some(
                    div()
                        .id("unsaved-changes-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(gpui::rgba(0x00_00_00_78))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.overlay = None;
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .id("unsaved-changes-card")
                                .w(px(430.0))
                                .p(px(14.0))
                                .rounded(px(8.0))
                                .bg(palette.popup.gpui())
                                .border_1()
                                .border_color(palette.warning.gpui())
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.warning.gpui())
                                        .child(if is_tr {
                                            "Kaydedilmemiş Değişiklikler"
                                        } else {
                                            "Unsaved Changes"
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .child(if is_tr {
                                            format!(
                                                "'{file_path}' dosyasında kaydedilmemiş değişiklikler var. Devam etmeden önce kaydetmek ister misiniz?"
                                            )
                                        } else {
                                            format!(
                                                "'{file_path}' has unsaved changes. Save before continuing?"
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .pt(px(6.0))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id("unsaved-cancel-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.overlay = None;
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(if is_tr { "İptal" } else { "Cancel" }),
                                        )
                                        .child(
                                            div()
                                                .id("unsaved-discard-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(palette.danger.gpui())
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.overlay = None;
                                                        this.execute_pending_dirty_action(
                                                            pending_discard.clone(),
                                                            Some(window),
                                                            cx,
                                                        );
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(if is_tr {
                                                    "Kaydetmeden Geç"
                                                } else {
                                                    "Discard"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("unsaved-save-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(palette.primary.gpui())
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        this.overlay = None;
                                                        this.save_active_project_file_then(
                                                            Some(pending_save.clone()),
                                                            cx,
                                                        );
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(if is_tr {
                                                    "Kaydet ve Devam Et"
                                                } else {
                                                    "Save & Continue"
                                                }),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::ShortcutsDialog => Some(Self::render_shortcuts_dialog(cx)),
            ActiveOverlay::AboutDialog => Some(Self::render_about_dialog(cx)),
            ActiveOverlay::AppUpdateDialog => Some(self.render_app_update_dialog(window, cx)),
            ActiveOverlay::NoticeLogDialog { filter } => {
                Some(self.render_notice_log_dialog(filter, cx))
            }
            other => self
                .render_git_modal(other.clone(), cx)
                .or_else(|| self.render_github_modal(other.clone(), cx))
                .or_else(|| self.render_advanced_modal(other, cx)),
        }
    }
    #[allow(clippy::too_many_lines)]
    fn render_notice_log_dialog(
        &self,
        filter: NoticeLogFilter,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let palette = active_palette();
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;
        let now_secs = gitrust_core::current_unix_secs();

        let snapshot = self.status_bar.read(cx).state().clone();
        let total_count = snapshot.entries.len();
        let error_count = snapshot.error_count;
        let warning_count = snapshot
            .entries
            .iter()
            .filter(|e| e.level == NoticeLevel::Warning)
            .count();

        let filtered: Vec<_> = snapshot
            .entries
            .iter()
            .rev()
            .filter(|e| match filter {
                NoticeLogFilter::All => true,
                NoticeLogFilter::Errors => e.level == NoticeLevel::Error,
                NoticeLogFilter::Warnings => e.level == NoticeLevel::Warning,
            })
            .cloned()
            .collect();

        let filter_pill =
            |id: &'static str, target: NoticeLogFilter, label: String, accent: gpui::Rgba| {
                let active = filter == target;
                div()
                    .id(id)
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .bg(if active {
                        palette.active.gpui()
                    } else {
                        palette.card.gpui()
                    })
                    .border_1()
                    .border_color(if active {
                        accent
                    } else {
                        palette.border.gpui()
                    })
                    .text_size(px(11.0))
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .text_color(if active { accent } else { palette.muted.gpui() })
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.overlay = Some(ActiveOverlay::NoticeLogDialog { filter: target });
                            cx.notify();
                        }),
                    )
                    .child(label)
            };

        let mut list = div()
            .id("notice-log-list")
            .w_full()
            .max_h(px(340.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pr(px(2.0));

        if filtered.is_empty() {
            list = list.child(
                div()
                    .w_full()
                    .py(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(palette.subtle.gpui())
                    .child(match (filter, is_tr) {
                        (NoticeLogFilter::Errors, true) => "Kayıtlı hata yok.",
                        (NoticeLogFilter::Errors, false) => "No recorded errors.",
                        (NoticeLogFilter::Warnings, true) => "Kayıtlı uyarı yok.",
                        (NoticeLogFilter::Warnings, false) => "No recorded warnings.",
                        (NoticeLogFilter::All, true) => "Henüz kayıtlı bildirim yok.",
                        (NoticeLogFilter::All, false) => "No notifications yet.",
                    }),
            );
        } else {
            for entry in filtered {
                let (icon, accent, badge_label) = match entry.level {
                    NoticeLevel::Error => (
                        UiIcon::Warning,
                        palette.danger.gpui(),
                        if is_tr { "Hata" } else { "Error" },
                    ),
                    NoticeLevel::Warning => (
                        UiIcon::Warning,
                        palette.warning.gpui(),
                        if is_tr { "Uyarı" } else { "Warning" },
                    ),
                    NoticeLevel::Success => (
                        UiIcon::Check,
                        palette.success.gpui(),
                        if is_tr { "Başarılı" } else { "Success" },
                    ),
                    NoticeLevel::Info => (
                        UiIcon::Info,
                        palette.remote.gpui(),
                        if is_tr { "Bilgi" } else { "Info" },
                    ),
                };
                let time_label = gitrust_core::format_relative_timestamp(
                    entry.timestamp_unix,
                    now_secs,
                    "",
                    locale,
                );
                let copy_payload = entry
                    .detail
                    .clone()
                    .unwrap_or_else(|| entry.summary.clone());
                let entry_id = entry.id;

                let mut card = div()
                    .id(("notice-entry", entry_id))
                    .w_full()
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(if entry.level == NoticeLevel::Error {
                        palette.danger.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(render_ui_icon(icon, 12.0, accent))
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(accent)
                                            .child(badge_label),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(palette.subtle.gpui())
                                            .child(time_label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .id(("notice-copy", entry_id))
                                            .px(px(5.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .bg(palette.chrome.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .hover(|s| s.bg(palette.hover.gpui()))
                                            .flex()
                                            .items_center()
                                            .gap(px(3.0))
                                            .text_size(px(10.0))
                                            .text_color(palette.muted.gpui())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |_this, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(
                                                            copy_payload.clone(),
                                                        ),
                                                    );
                                                }),
                                            )
                                            .child(render_ui_icon(
                                                UiIcon::Copy,
                                                10.0,
                                                palette.muted.gpui(),
                                            ))
                                            .child(if is_tr { "Kopyala" } else { "Copy" }),
                                    )
                                    .child(
                                        div()
                                            .id(("notice-dismiss", entry_id))
                                            .px(px(4.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .hover(|s| s.bg(palette.hover.gpui()))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.status_bar.update(cx, |bar, cx| {
                                                        bar.remove_notice(entry_id, cx);
                                                    });
                                                    cx.notify();
                                                }),
                                            )
                                            .child(render_ui_icon(
                                                UiIcon::Close,
                                                10.0,
                                                palette.subtle.gpui(),
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .child(entry.summary),
                    );

                if let Some(detail) = entry.detail {
                    card = card.child(
                        div()
                            .id(("notice-detail", entry_id))
                            .w_full()
                            .max_h(px(140.0))
                            .overflow_y_scroll()
                            .px(px(7.0))
                            .py(px(5.0))
                            .rounded(px(4.0))
                            .bg(palette.chrome.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .font_family(crate::theme::active_code_font())
                            .text_size(px(10.5))
                            .text_color(palette.muted.gpui())
                            .child(detail),
                    );
                }

                list = list.child(card);
            }
        }

        div()
            .id("notice-log-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::rgba(0x00_00_00_30))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.overlay = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("notice-log-drawer")
                    .absolute()
                    .bottom(px(28.0))
                    .right(px(10.0))
                    .w(px(540.0))
                    .max_h(px(460.0))
                    .p(px(12.0))
                    .rounded(px(8.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(render_ui_icon(
                                        if error_count > 0 {
                                            UiIcon::Warning
                                        } else {
                                            UiIcon::Info
                                        },
                                        14.0,
                                        if error_count > 0 {
                                            palette.danger.gpui()
                                        } else {
                                            palette.primary.gpui()
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(palette.text.gpui())
                                            .child(if is_tr {
                                                "Bildirimler ve Hatalar"
                                            } else {
                                                "Notifications & Errors"
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .id("notice-log-close-btn")
                                    .p(px(4.0))
                                    .rounded(px(4.0))
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.overlay = None;
                                            cx.notify();
                                        }),
                                    )
                                    .child(render_ui_icon(
                                        UiIcon::Close,
                                        12.0,
                                        palette.muted.gpui(),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(filter_pill(
                                        "notice-filter-all",
                                        NoticeLogFilter::All,
                                        if is_tr {
                                            format!("Tümü ({total_count})")
                                        } else {
                                            format!("All ({total_count})")
                                        },
                                        palette.primary.gpui(),
                                    ))
                                    .child(filter_pill(
                                        "notice-filter-errors",
                                        NoticeLogFilter::Errors,
                                        if is_tr {
                                            format!("Hatalar ({error_count})")
                                        } else {
                                            format!("Errors ({error_count})")
                                        },
                                        palette.danger.gpui(),
                                    ))
                                    .child(filter_pill(
                                        "notice-filter-warnings",
                                        NoticeLogFilter::Warnings,
                                        if is_tr {
                                            format!("Uyarılar ({warning_count})")
                                        } else {
                                            format!("Warnings ({warning_count})")
                                        },
                                        palette.warning.gpui(),
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .when(
                                        filter == NoticeLogFilter::Errors && error_count > 0,
                                        |el| {
                                            el.child(
                                                div()
                                                    .id("notice-clear-errors-btn")
                                                    .px(px(7.0))
                                                    .py(px(3.0))
                                                    .rounded(px(5.0))
                                                    .bg(palette.card.gpui())
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .hover(|s| s.bg(palette.hover.gpui()))
                                                    .text_size(px(10.5))
                                                    .text_color(palette.danger.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.status_bar.update(
                                                                cx,
                                                                |bar, cx| {
                                                                    bar.clear_errors(cx);
                                                                },
                                                            );
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .child(if is_tr {
                                                        "Hataları Temizle"
                                                    } else {
                                                        "Clear Errors"
                                                    }),
                                            )
                                        },
                                    )
                                    .when(total_count > 0, |el| {
                                        el.child(
                                            div()
                                                .id("notice-clear-all-btn")
                                                .px(px(7.0))
                                                .py(px(3.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .hover(|s| s.bg(palette.hover.gpui()))
                                                .text_size(px(10.5))
                                                .text_color(palette.muted.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.status_bar.update(cx, |bar, cx| {
                                                            bar.clear_notices(cx);
                                                        });
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(if is_tr {
                                                    "Tümünü Temizle"
                                                } else {
                                                    "Clear All"
                                                }),
                                        )
                                    }),
                            ),
                    )
                    .child(list),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_lines)]
    fn render_shortcuts_dialog(cx: &mut Context<Self>) -> gpui::AnyElement {
        let palette = active_palette();
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;

        let mut grouped: std::collections::BTreeMap<
            &'static str,
            Vec<&crate::keymap::ShortcutSpec>,
        > = std::collections::BTreeMap::new();
        for spec in crate::keymap::COCKPIT_SHORTCUTS {
            grouped.entry(spec.category(locale)).or_default().push(spec);
        }

        let mut list = div()
            .id("shortcuts-dialog-list")
            .max_h(px(420.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.0));

        for (category, specs) in grouped {
            let mut section = div().flex().flex_col().gap(px(3.0)).child(
                div()
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(palette.primary.gpui())
                    .child(category),
            );
            for spec in specs {
                section = section.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .px(px(8.0))
                        .py(px(3.5))
                        .rounded(px(5.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text.gpui())
                                .child(spec.label(locale)),
                        )
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(palette.chrome.gpui())
                                .border_1()
                                .border_color(palette.border_strong.gpui())
                                .font_family(crate::theme::active_code_font())
                                .text_size(px(10.5))
                                .text_color(palette.muted.gpui())
                                .child(spec.display_badge()),
                        ),
                );
            }
            list = list.child(section);
        }

        div()
            .id("shortcuts-dialog-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::rgba(0x00_00_00_88))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.overlay = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w(px(540.0))
                    .p(px(16.0))
                    .rounded(px(10.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(palette.text.gpui())
                                    .child(if is_tr {
                                        "Klavye Kısayolları Kılavuzu"
                                    } else {
                                        "Keyboard Shortcuts Guide"
                                    }),
                            )
                            .child(
                                div()
                                    .id("shortcuts-dlg-close")
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(palette.card.gpui())
                                    .border_1()
                                    .border_color(palette.border.gpui())
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.overlay = None;
                                            cx.notify();
                                        }),
                                    )
                                    .child(if is_tr { "Kapat" } else { "Close" }),
                            ),
                    )
                    .child(list),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_lines)]
    fn render_about_dialog(cx: &mut Context<Self>) -> gpui::AnyElement {
        let palette = active_palette();
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;
        let version = gitrust_core::CURRENT_APP_VERSION;
        let os_arch = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);

        div()
            .id("about-dialog-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::rgba(0x00_00_00_88))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.overlay = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w(px(430.0))
                    .p(px(18.0))
                    .rounded(px(10.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(palette.text.gpui())
                                    .child("GitRust"),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(palette.select_soft.gpui())
                                    .border_1()
                                    .border_color(palette.active_border.gpui())
                                    .font_family(crate::theme::active_code_font())
                                    .text_xs()
                                    .text_color(palette.primary.gpui())
                                    .child(format!("v{version}")),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(if is_tr {
                                "GPU hızlandırmalı, %100 güvenli Rust (unsafe_code = \"forbid\") + GPUI masaüstü Git istemcisi."
                            } else {
                                "GPU-accelerated native Rust (unsafe_code = \"forbid\") + GPUI desktop Git client."
                            }),
                    )
                    .child(
                        div()
                            .p(px(10.0))
                            .rounded(px(6.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(format!("Platform: {os_arch}"))
                            .child(format!(
                                "{}: MIT",
                                if is_tr { "Lisans" } else { "License" }
                            ))
                            .child(if is_tr {
                                "Özellikler: 3-Way Conflict Resolver, Interactive Rebase, Patch Shelf, GitHub PR/CI, LFS & Submodules"
                            } else {
                                "Features: 3-Way Conflict Resolver, Interactive Rebase, Patch Shelf, GitHub PR/CI, LFS & Submodules"
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("about-dlg-updates")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(palette.card.gpui())
                                    .border_1()
                                    .border_color(palette.border.gpui())
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.open_update_dialog(cx);
                                        }),
                                    )
                                    .child(if is_tr {
                                        "Güncellemeleri Denetle"
                                    } else {
                                        "Check for Updates"
                                    }),
                            )
                            .child(
                                div()
                                    .id("about-dlg-close")
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(palette.primary.gpui())
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.primary_text.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.overlay = None;
                                            cx.notify();
                                        }),
                                    )
                                    .child(if is_tr { "Tamam" } else { "OK" }),
                            ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(feature = "gui")]
impl Render for CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = active_palette();
        let viewport_width: f32 = window.bounds().size.width.into();
        let effective = self.layout.effective_for_width(viewport_width);

        let top_bar = self.render_top_chrome_bar(window, cx);
        let rail = self.render_activity_rail(window, cx);
        let left_sidebar = if effective.show_sidebar && self.rail_tab != ActivityRailTab::Settings {
            Some(self.render_left_sidebar(effective, window, cx))
        } else {
            None
        };
        let center = self.render_center_workspace(effective, window, cx);

        let inspector_handle_vertical = div()
            .id("inspector-resize-v")
            .w(px(3.0))
            .h_full()
            .bg(palette.panel.gpui())
            .border_l_1()
            .border_color(palette.border.gpui())
            .hover(|s| s.bg(palette.active_border.gpui()))
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.active_drag = Some((DragTarget::InspectorSize, ev.position));
                    cx.notify();
                }),
            );

        let inspector_handle_horizontal = div()
            .id("inspector-resize-h")
            .w_full()
            .h(px(3.0))
            .bg(palette.panel.gpui())
            .border_t_1()
            .border_color(palette.border.gpui())
            .hover(|s| s.bg(palette.active_border.gpui()))
            .cursor_row_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.active_drag = Some((DragTarget::InspectorSize, ev.position));
                    cx.notify();
                }),
            );

        let inspector_relevant = self.rail_tab != ActivityRailTab::Settings
            && matches!(
                self.center_tab,
                CenterTab::Log | CenterTab::CommitDiff | CenterTab::FileHistory
            );
        let active_inspector_dock = if inspector_relevant {
            effective.inspector_dock
        } else {
            InspectorDock::Hidden
        };

        let center_plus_inspector = match active_inspector_dock {
            InspectorDock::Right => div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .overflow_hidden()
                .child(center)
                .child(inspector_handle_vertical)
                .child(self.render_inspector_panel(InspectorDock::Right, window, cx)),
            InspectorDock::Bottom => div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(center)
                .child(inspector_handle_horizontal)
                .child(self.render_inspector_panel(InspectorDock::Bottom, window, cx)),
            InspectorDock::Hidden => div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .overflow_hidden()
                .child(center),
        };

        let recovery_banner = self.render_in_progress_recovery_banner(cx);
        let progress_banner = self.render_remote_progress_banner(cx);
        let overlay = self.render_active_overlay(window, cx);

        div()
            .key_context("CockpitWorkspace")
            .relative()
            .size_full()
            .bg(palette.panel.gpui())
            .text_color(palette.text.gpui())
            .flex()
            .flex_col()
            .overflow_hidden()
            // Global action bindings
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                this.open_quick_picker(QuickPickerKind::CommandPalette, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenRepoPicker, window, cx| {
                this.open_quick_picker(QuickPickerKind::RepoPicker, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenBranchPicker, window, cx| {
                this.open_quick_picker(QuickPickerKind::BranchPicker, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusChanges, window, cx| {
                this.execute_command(CommandId::FocusChanges, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenPushDialog, window, cx| {
                this.execute_command(CommandId::PushActive, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusLog, window, cx| {
                this.execute_command(CommandId::FocusLog, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleDetachedBranches, window, cx| {
                this.execute_command(CommandId::ToggleDetachedBranches, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                this.execute_command(CommandId::ToggleSidebar, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectSidebarTab1, _, cx| {
                this.select_sidebar_tab(SidebarTab::Repos, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectSidebarTab2, _, cx| {
                this.select_sidebar_tab(SidebarTab::Changes, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectSidebarTab3, _, cx| {
                this.select_sidebar_tab(SidebarTab::Worktrees, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectSidebarTab4, _, cx| {
                this.select_sidebar_tab(SidebarTab::Stashes, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectSidebarTab5, _, cx| {
                this.select_sidebar_tab(SidebarTab::Prs, cx);
            }))
            .on_action(cx.listener(|this, _: &CommitStaged, window, cx| {
                this.execute_real_commit(false, Some(window), cx);
            }))
            .on_action(cx.listener(|this, _: &CommitAndPush, window, cx| {
                this.execute_real_commit(true, Some(window), cx);
            }))
            .on_action(cx.listener(|this, _: &RenameSelected, window, cx| {
                this.execute_command(CommandId::RenameBranch(None), window, cx);
            }))
            .on_action(cx.listener(|this, _: &NavigatePrev, _, cx| {
                if this.center_tab == CenterTab::CommitDiff {
                    this.step_commit_diff_file(-1, cx);
                } else if !this.changes.working_files.is_empty() {
                    let next = this.changes.selected_change_idx.saturating_sub(1);
                    this.select_working_change(next, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NavigateNext, _, cx| {
                if this.center_tab == CenterTab::CommitDiff {
                    this.step_commit_diff_file(1, cx);
                } else if !this.changes.working_files.is_empty() {
                    let next = (this.changes.selected_change_idx + 1).min(this.changes.working_files.len() - 1);
                    this.select_working_change(next, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| {
                this.adjust_zoom(Some(UI_SCALE_STEP), window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| {
                this.adjust_zoom(Some(-UI_SCALE_STEP), window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, window, cx| {
                this.adjust_zoom(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleInspectorDock, _, cx| {
                this.toggle_inspector_dock(cx);
            }))
            .on_action(cx.listener(|this, _: &CycleTheme, window, cx| {
                this.execute_command(CommandId::CycleTheme, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleHighContrast, window, cx| {
                this.execute_command(CommandId::ToggleHighContrast, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleLocale, window, cx| {
                this.execute_command(CommandId::ToggleLocale, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenAddRepo, window, cx| {
                this.execute_command(CommandId::OpenAddRepoDialog, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenInitRepo, window, cx| {
                this.execute_command(CommandId::OpenInitRepoDialog, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenCloneRepo, window, cx| {
                this.execute_command(CommandId::OpenCloneRepoDialog, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.execute_command(CommandId::OpenSettings, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FetchActive, window, cx| {
                this.execute_command(CommandId::FetchActive, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PullActive, window, cx| {
                this.execute_command(CommandId::PullActive, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenShortcutsDialog, window, cx| {
                this.execute_command(CommandId::OpenShortcutsDialog, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenAboutDialog, window, cx| {
                this.execute_command(CommandId::OpenAboutDialog, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CheckForUpdates, window, cx| {
                this.execute_command(CommandId::CheckForUpdates, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusNextZone, window, cx| {
                if this.overlay.is_none() {
                    this.step_focus_zone(true, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusPrevZone, window, cx| {
                if this.overlay.is_none() {
                    this.step_focus_zone(false, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ActivateFocusedZone, window, cx| {
                if this.overlay.is_none() {
                    this.activate_focused_zone(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                if this.overlay.take().is_some() {
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                } else if this.focus_order.ring_visible {
                    this.focus_order.clear_ring();
                    this.status_bar.update(cx, |bar, cx| bar.set_hover_hint(None, cx));
                    cx.notify();
                }
            }))
            // OS Explorer / Finder folder drag-and-drop import
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_external_paths_drop(paths.paths(), window, cx);
            }))
            // Drag resize tracking
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            // 1. Top Chrome Bar + Persistent In-Progress Op Recovery Banner
            .child(top_bar)
            .when_some(recovery_banner, ParentElement::child)
            // 2. Main 3-column body (Activity Rail + Left Sidebar + Center/Inspector)
            // Focus tracking lives here rather than on the outer root so `WM_NCLBUTTONDOWN`
            // on the custom titlebar (`Drag`, `Min`, `Max`, `Close`) is not swallowed by
            // GPUI's focus-transfer `window.prevent_default()`.
            .child(
                div()
                    .track_focus(&self.focus_handle)
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .when(
                                self.focus_order.is_ring_active(FocusZone::ActivityRail),
                                |el| el.border_1().border_color(palette.focus_ring.gpui()),
                            )
                            .child(rail),
                    )
                    .when_some(left_sidebar, |el, sb| {
                        let focused = self.focus_order.is_ring_active(FocusZone::SidebarTabs)
                            || self.focus_order.is_ring_active(FocusZone::SidebarList);
                        el.child(
                            div()
                                .h_full()
                                .flex()
                                .when(focused, |w| {
                                    w.border_1().border_color(palette.focus_ring.gpui())
                                })
                                .child(sb),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .overflow_hidden()
                            .when(
                                self.focus_order.is_ring_active(FocusZone::CenterMainPane)
                                    || self.focus_order.is_ring_active(FocusZone::InspectorPanel),
                                |w| w.border_1().border_color(palette.focus_ring.gpui()),
                            )
                            .child(center_plus_inspector),
                    ),
            )
            // 3. Live Remote Progress Banner + Isolated Bottom Status Bar (`HoveredHintBar` entity)
            .when_some(progress_banner, ParentElement::child)
            .child(self.status_bar.clone())
            // 4. Floating overlays (Command Palette, Pickers, Context Menu, Confirm Dialog)
            .when_some(overlay, ParentElement::child)
    }
}
