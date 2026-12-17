//! Root 3-column desktop cockpit workspace for `GitRust`.

mod bulk_sync;
pub mod center;
#[cfg(feature = "gui")]
mod code_editor_pane;
pub mod diff_view;
pub mod git_actions;
pub mod github_view;
pub mod graph_view;
pub mod inspector;
pub mod model;
pub mod operations;
mod overlays_view;
mod project_view;
mod repository_board;
#[cfg(feature = "gui")]
mod settings_view;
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
#[cfg(any(feature = "gui", test))]
use std::sync::{Arc, Mutex};
#[cfg(feature = "gui")]
use std::time::Duration;

#[cfg(feature = "gui")]
use gpui::{
    App, AppContext, Context, Entity, ExternalPaths, FocusHandle, Focusable, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    AutoFetchScheduler, BlameLine, BlockUndoStack, CancellationToken, CheckoutDirtyStrategy,
    CiStatusSummary, CommitDraftStore, CommitRecord, CompareSummary, ComputedDiff, CoreRuntime,
    DetailedStashEntry, DetectedEditor, DetectedTerminal, DiffOptions, FileGutterDiff,
    FocusRefreshGuard, GitHubRemoteId, GitHubRepoInfo, HighlightedDiff, HistoryScope,
    InProgressOpState, LfsStatus, Locale, LocalePreference, NestedRepoRecord, PrFilter,
    PreferencesStore, ProjectFileEntry, PullRequestDetail, PullRequestSummary, RegistryHandle,
    RemoteInfo, RepoFileWatcher, RepoGroup, ShelfEntry, StagingMode, StashLayerKind,
    StashLayerPreview, SubmoduleInfo, ThemeMode, ThreeWayConflict, UnifiedSelection, WorktreeId,
    active_locale,
};

#[cfg(feature = "gui")]
use crate::a11y::{FocusOrderState, FocusZone};
#[cfg(feature = "gui")]
use crate::components::commit_composer::{CommitComposerEvent, CommitComposerView};
#[cfg(feature = "gui")]
use crate::components::notice_log_dialog::{NoticeLogDialogEvent, NoticeLogDialogView};
#[cfg(any(feature = "gui", test))]
use crate::components::overlays::CommandId;
#[cfg(feature = "gui")]
use crate::components::overlays::{
    ActiveOverlay, BranchDialogMode, ContextMenuItem, ContextMenuState, NoticeLogFilter,
    PendingDirtyAction, QuickPickerKind, select_entries_for_discard,
};
#[cfg(feature = "gui")]
use crate::components::quick_picker::{QuickPickerEvent, QuickPickerView};
#[cfg(feature = "gui")]
use crate::components::status_bar::{HoveredHintBar, NoticeLevel, StatusBarEvent};
#[cfg(feature = "gui")]
use crate::components::virtual_list::{
    VerticalScrollbarDrag, VirtualListState, with_vertical_scrollbar,
};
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
    RepoSummary, SidebarTab, StashItem, SyncActivity, WorkspaceLayoutState,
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
    ProjectTreeWidth,
    MarkdownSplit,
    VirtualScrollbar,
    DiffOverviewRuler,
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
    pub(crate) watch_wake: WatchWakeSender,
    pub(crate) auto_fetch: Option<AutoFetchScheduler>,
    pub(crate) active_cancel: Option<CancellationToken>,
    pub(crate) active_sync_id: Option<u64>,
    pub(crate) async_seqs: AsyncRequestSeqs,
    pub(crate) refresh_generation: u64,
    pub(crate) refresh_in_flight: bool,
    pub(crate) refresh_pending: bool,
    pub(crate) write_in_flight: bool,
    pub(crate) initial_repo_loaded: bool,
    /// Bulk Fetch / Pull / Push currently running across repositories, if any.
    pub(crate) bulk_running: Option<crate::workspace::model::BulkOp>,
    /// Whether the one-time startup "fetch all repositories" pass was already scheduled.
    pub(crate) startup_sync_started: bool,
    /// When all repository status badges were last re-read (throttles focus refreshes).
    pub(crate) last_summaries_refresh: Option<std::time::Instant>,
    /// Live per-repository bulk sync markers keyed by repository path.
    pub(crate) repo_sync_marks: HashMap<String, crate::workspace::model::RepoSyncMark>,
    pub(crate) typography: TypographyMetrics,
    pub(crate) available_mono_fonts: Vec<String>,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) modal_focus_handle: FocusHandle,
    pub(crate) modal_focus_trapped: bool,
    pub(crate) status_bar: Entity<HoveredHintBar>,
    pub(crate) commit_composer: Entity<CommitComposerView>,
    pub(crate) quick_picker: Entity<QuickPickerView>,
    pub(crate) notice_log_dialog: Entity<NoticeLogDialogView>,
    pub(crate) settings_view: Entity<settings_view::SettingsView>,
    pub(crate) code_editor_pane: Entity<code_editor_pane::CodeEditorPane>,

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
    pub(crate) active_head_oid: Option<String>,
    pub(crate) real_stashes: Vec<StashItem>,

    // Diff engine & async syntect highlight state
    pub(crate) diff_options: DiffOptions,
    pub(crate) diff_load_seq: u64,
    pub(crate) active_working_diff: Option<ComputedDiff>,
    pub(crate) active_commit_diff: Option<ComputedDiff>,
    pub(crate) diff_fullscreen: bool,
    pub(crate) diff_search_open: bool,
    pub(crate) diff_search_input: Entity<TextField>,
    pub(crate) diff_search_match_idx: usize,
    pub(crate) active_diff_highlight: Option<HighlightedDiff>,
    pub(crate) viewing_staged_diff: bool,
    pub(crate) image_diff_overlay: bool,
    pub(crate) image_diff_overlay_opacity: f32,
    pub(crate) image_diff_cache: Option<diff_view::ImageDiffCache>,
    pub(crate) diff_ruler_grab_offset: f32,
    pub(crate) diff_ruler_hovered: bool,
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
    pub(crate) active_pr_markdown: Option<(bool, gitrust_core::markdown::Document)>,
    pub(crate) selected_pr_file_idx: usize,
    pub(crate) ci_by_ref: HashMap<String, CiStatusSummary>,
    pub(crate) ci_cache: github_view::CiStatusCache,
    pub(crate) github_loading_count: usize,
    pub(crate) github_error: Option<String>,
    pub(crate) github_device_flow_gen: u64,

    // Multi-Repo Groups, Nested Repos, Conflicts, Stash/Shelf, Analysis & Repo Mgmt
    pub(crate) repo_groups: Vec<RepoGroup>,
    pub(crate) group_memberships: HashMap<i64, Vec<WorktreeId>>,
    pub(crate) nested_repos: HashMap<WorktreeId, Vec<NestedRepoRecord>>,
    pub(crate) in_progress_op: Option<InProgressOpState>,
    pub(crate) active_conflict_path: Option<String>,
    pub(crate) active_conflict: Option<ThreeWayConflict>,
    pub(crate) active_conflict_panes: (gpui::SharedString, gpui::SharedString, gpui::SharedString),
    pub(crate) active_conflict_blocks: Vec<gitrust_core::ConflictBlock>,
    pub(crate) active_conflict_block_idx: usize,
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
    pub(crate) compare_show_commits: bool,
    pub(crate) compare_selected_file: Option<String>,
    pub(crate) compare_files_list_state: VirtualListState,
    pub(crate) compare_file_diff: Option<Arc<ComputedDiff>>,
    pub(crate) project_tree_width: f32,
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
    pub(crate) project_root_failed: Option<String>,
    pub(crate) remotes: Vec<RemoteInfo>,
    pub(crate) can_publish_to_github: bool,
    pub(crate) lfs_status: LfsStatus,
    pub(crate) submodules: Vec<SubmoduleInfo>,

    // Accessibility focus ring
    pub(crate) focus_order: FocusOrderState,

    // Active floating overlay & drag resize state
    pub(crate) overlay: Option<ActiveOverlay>,
    pub(crate) active_drag: Option<(DragTarget, Point<Pixels>)>,
    pub(crate) active_scrollbar_drag: Option<VerticalScrollbarDrag>,
    pub(crate) hovered_scrollbar_id: Option<&'static str>,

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

        let typography = TypographyMetrics::from_preferences(&prefs);
        let preferred_code_font = typography.code_font_family.clone();
        set_active_code_font(preferred_code_font.clone());
        window.set_rem_size(px(typography.rem_size_px));

        // Enumerate system monospace fonts asynchronously off the startup path so window creation
        // never blocks on DirectWrite/CoreText/Fontconfig scanning.
        let text_system_for_scan = cx.text_system().clone();
        let preferred_for_scan = preferred_code_font.clone();
        cx.spawn(async move |this, cx| {
            let (mono_fonts, resolved_font) = cx
                .background_executor()
                .spawn(async move {
                    let available_fonts = text_system_for_scan.all_font_names();
                    let mono_fonts = filter_monospace_fonts(&available_fonts);
                    let resolved_font =
                        resolve_available_code_font(&preferred_for_scan, &available_fonts);
                    (mono_fonts, resolved_font)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.available_mono_fonts = mono_fonts;
                let current_pref = TypographyMetrics::from_preferences(&ws.prefs_store.snapshot())
                    .code_font_family;
                let final_font = if current_pref.eq_ignore_ascii_case(&preferred_code_font) {
                    resolved_font
                } else {
                    resolve_available_code_font(&current_pref, &ws.available_mono_fonts)
                };
                if ws.typography.code_font_family != final_font {
                    ws.typography.code_font_family.clone_from(&final_font);
                    set_active_code_font(final_font);
                }
                cx.notify();
            });
        })
        .detach();
        let available_mono_fonts = Vec::new();

        let has_real_repos = !initial_repos.is_empty();
        let repos = initial_repos;
        let active_path = repos.first().map_or_else(String::new, |r| r.path.clone());

        let locale = active_locale();
        let strings = UiStrings::for_locale(locale);
        let status_bar = cx.new(|_| HoveredHintBar::new(active_path, typography.zoom_percent()));
        let ws_entity = cx.entity();
        let settings_view = cx.new(|cx| settings_view::SettingsView::new(&ws_entity, cx));
        let code_editor_pane = cx.new(|cx| code_editor_pane::CodeEditorPane::new(&ws_entity, cx));
        let commit_composer = cx
            .new(|cx| CommitComposerView::new(status_bar.clone(), prefs.confirm_before_commit, cx));
        let quick_picker =
            cx.new(|cx| QuickPickerView::new(strings.command_palette_placeholder, cx));
        let notice_log_dialog = cx.new(|cx| NoticeLogDialogView::new(status_bar.clone(), cx));
        let branch_filter_input =
            cx.new(|cx| TextField::new(strings.branch_filter_placeholder, false, cx));
        let history_search_input =
            cx.new(|cx| TextField::new(strings.history_search_placeholder, false, cx));
        let github_repo_search_input =
            cx.new(|cx| TextField::new(strings.github_repo_search_placeholder, false, cx));
        let settings_editor_input = cx.new(|cx| {
            let mut tf = TextField::new(strings.settings_editor_placeholder, false, cx);
            if let Some(ref ed) = prefs.external_editor {
                tf.set_text(ed.clone(), cx);
            }
            tf
        });
        let settings_terminal_input = cx.new(|cx| {
            let mut tf = TextField::new(strings.settings_terminal_placeholder, false, cx);
            if let gitrust_core::TerminalKind::Custom(ref cmd) = prefs.external_terminal {
                tf.set_text(cmd.clone(), cx);
            }
            tf
        });
        let conflict_editor_input =
            cx.new(|cx| TextField::new(strings.conflict_editor_placeholder, true, cx));
        let compare_left_input = cx.new(|cx| {
            let mut tf = TextField::new(strings.compare_left_placeholder, false, cx);
            tf.set_text("HEAD~1".to_string(), cx);
            tf
        });
        let compare_right_input = cx.new(|cx| {
            let mut tf = TextField::new(strings.compare_right_placeholder, false, cx);
            tf.set_text("HEAD".to_string(), cx);
            tf
        });
        let initial_code_config = crate::text_field::CodeEditorConfig {
            font_size: px(typography.code_font_size_px),
            line_height: px(typography.code_line_height_px),
            tab_width: typography.tab_width,
            show_whitespace: prefs.show_whitespace,
            soft_wrap: prefs.editor_soft_wrap,
            show_line_numbers: prefs.editor_line_numbers,
            show_git_markers: prefs.editor_git_markers,
        };
        let editor_buffer_input = cx.new(|cx| {
            let mut tf = TextField::new("", true, cx).with_code_editor();
            tf.apply_code_editor_config(initial_code_config, false, cx);
            tf
        });
        let project_search_input =
            cx.new(|cx| TextField::new(strings.project_search_placeholder, false, cx));
        let repo_filter_input =
            cx.new(|cx| TextField::new(strings.repo_filter_placeholder, false, cx));
        let worktree_filter_input =
            cx.new(|cx| TextField::new(strings.worktree_filter_placeholder, false, cx));
        let find_shortcut = crate::keymap::format_keystroke_for_platform("secondary-f");
        let editor_find_placeholder = if locale == Locale::Tr {
            format!("Bul ({find_shortcut})...")
        } else {
            format!("Find ({find_shortcut})...")
        };
        let editor_find_input = cx.new(|cx| TextField::new(editor_find_placeholder, false, cx));
        let editor_replace_input =
            cx.new(|cx| TextField::new(strings.editor_replace_placeholder, false, cx));
        let editor_goto_input =
            cx.new(|cx| TextField::new(strings.editor_goto_placeholder, false, cx));
        let diff_search_input =
            cx.new(|cx| TextField::new(strings.diff_search_placeholder, false, cx));
        let changes_filter_input =
            cx.new(|cx| TextField::new(strings.changes_filter_placeholder, false, cx));

        let runtime = Arc::new(CoreRuntime::with_defaults());
        let (watch_wake, mut watch_wake_rx) = watch_wake_channel();
        let wake_for_autofetch = watch_wake.clone();
        let auto_fetch = AutoFetchScheduler::start(
            Arc::clone(&runtime),
            prefs.auto_fetch,
            prefs.auto_fetch_scope,
            move |_repo, ok| {
                if ok {
                    wake_for_autofetch.notify();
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
        subscriptions.push(
            cx.subscribe_in(
                &status_bar,
                window,
                |this, _, event, window, cx| match event {
                    StatusBarEvent::OpenNoticeLog { errors_only } => {
                        let target = if *errors_only {
                            NoticeLogFilter::Errors
                        } else {
                            NoticeLogFilter::All
                        };
                        let current_filter = this.notice_log_dialog.read(cx).filter();
                        if matches!(this.overlay, Some(ActiveOverlay::NoticeLogDialog { .. }))
                            && current_filter == target
                        {
                            this.clear_overlay();
                        } else {
                            this.notice_log_dialog.update(cx, |dlg, cx| {
                                dlg.set_filter(target, cx);
                            });
                            this.overlay = Some(ActiveOverlay::NoticeLogDialog { filter: target });
                        }
                        cx.notify();
                    }
                    StatusBarEvent::ResetZoom => {
                        this.adjust_zoom(None, window, cx);
                    }
                },
            ),
        );
        subscriptions.push(
            cx.subscribe_in(
                &quick_picker,
                window,
                |this, _, event, window, cx| match event {
                    QuickPickerEvent::Select(cmd) => {
                        this.execute_command(cmd.clone(), window, cx);
                        this.focus_handle.focus(window, cx);
                    }
                    QuickPickerEvent::Dismiss => {
                        this.clear_overlay();
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                    }
                },
            ),
        );
        subscriptions.push(cx.subscribe_in(
            &notice_log_dialog,
            window,
            |this, _, event, window, cx| match event {
                NoticeLogDialogEvent::Dismiss => {
                    this.clear_overlay();
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                }
            },
        ));

        // Re-render branch drawer live when filter query changes.
        subscriptions.push(cx.subscribe(&branch_filter_input, |_, _, event, cx| {
            if matches!(event, TextFieldEvent::Changed(_)) {
                cx.notify();
            }
        }));
        subscriptions.push(cx.subscribe(&changes_filter_input, |_, _, event, cx| {
            if matches!(event, TextFieldEvent::Changed(_)) {
                cx.notify();
            }
        }));
        subscriptions.push(
            cx.subscribe(&diff_search_input, |this, _, event, cx| match event {
                TextFieldEvent::Changed(_) => {
                    this.diff_search_match_idx = 0;
                    this.jump_to_current_diff_search_match(cx);
                }
                TextFieldEvent::Submitted(_) => {
                    this.step_diff_search_match(true, cx);
                }
                TextFieldEvent::GutterMarkerClicked(_) => {}
            }),
        );
        subscriptions.push(cx.subscribe(&settings_editor_input, |this, _, event, cx| {
            if matches!(event, TextFieldEvent::Submitted(_)) {
                this.save_custom_editor_pref(cx);
            }
        }));
        subscriptions.push(
            cx.subscribe(&settings_terminal_input, |this, _, event, cx| {
                if matches!(event, TextFieldEvent::Submitted(_)) {
                    this.save_custom_terminal_pref(cx);
                }
            }),
        );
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
                    this.code_editor_pane.update(cx, |_, cx| cx.notify());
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
        subscriptions.push(
            cx.subscribe(&editor_find_input, |this, _, event, cx| match event {
                TextFieldEvent::Changed(_) => {
                    this.refresh_editor_matches(cx);
                    this.code_editor_pane.update(cx, |_, cx| cx.notify());
                }
                TextFieldEvent::Submitted(_) => {
                    this.refresh_editor_matches(cx);
                    this.find_editor_match(false, cx);
                }
                TextFieldEvent::GutterMarkerClicked(_) => {}
            }),
        );
        subscriptions.push(cx.subscribe_in(
            &editor_goto_input,
            window,
            |this, _, event, window, cx| match event {
                TextFieldEvent::Changed(_) => {
                    this.code_editor_pane.update(cx, |_, cx| cx.notify());
                }
                TextFieldEvent::Submitted(_) => {
                    this.go_editor_line(window, cx);
                }
                TextFieldEvent::GutterMarkerClicked(_) => {}
            },
        ));

        // Live structured history search listener: debounce live typing (200ms) to avoid spawning
        // a `git log` process on every keystroke, while keeping Enter (`Submitted`) immediate.
        subscriptions.push(
            cx.subscribe(&history_search_input, |this, _, event, cx| match event {
                TextFieldEvent::Changed(_) => {
                    this.history.search_debounce_task = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(200))
                            .await;
                        let _ = this.update(cx, |ws, cx| {
                            ws.history.search_debounce_task = None;
                            ws.reload_commit_history(false, cx);
                        });
                    }));
                }
                TextFieldEvent::Submitted(_) => {
                    this.history.search_debounce_task = None;
                    this.reload_commit_history(false, cx);
                }
                TextFieldEvent::GutterMarkerClicked(_) => {}
            }),
        );

        // Handle isolated CommitComposerView events without repainting the cockpit on edits.
        subscriptions.push(cx.subscribe_in(
            &commit_composer,
            window,
            |this, _, event, window, cx| match event {
                CommitComposerEvent::DraftChanged => {
                    this.persist_active_commit_draft(cx);
                }
                CommitComposerEvent::Commit { and_push } => {
                    this.trigger_commit_preview(*and_push, cx);
                }
                CommitComposerEvent::UndoLastCommit => {
                    this.execute_command(CommandId::UndoLastCommit, window, cx);
                }
                CommitComposerEvent::ConfirmBeforeCommitChanged(val) => {
                    let val = *val;
                    let _ = this.prefs_store.update(|p| p.confirm_before_commit = val);
                }
            },
        ));
        subscriptions.push(
            cx.subscribe(&conflict_editor_input, |this, field, event, cx| {
                if matches!(event, TextFieldEvent::Changed(_)) {
                    let text = field.read(cx).text();
                    this.active_conflict_blocks = gitrust_core::unresolved_conflict_blocks(text);
                    cx.notify();
                }
            }),
        );

        // Event-driven bounded(1) file-watcher / auto-fetch wakeup task (zero polling when idle).
        cx.spawn(async move |this, cx| {
            while watch_wake_rx.recv().await {
                let updated = this.update(cx, |ws, cx| {
                    ws.refresh_active_repo_coalesced(cx);
                });
                if updated.is_err() {
                    break;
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
        let modal_focus_handle = cx.focus_handle();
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
            watch_wake,
            auto_fetch,
            active_cancel: None,
            active_sync_id: None,
            async_seqs: AsyncRequestSeqs::default(),
            refresh_generation: 0,
            refresh_in_flight: false,
            refresh_pending: false,
            write_in_flight: false,
            initial_repo_loaded: false,
            bulk_running: None,
            startup_sync_started: false,
            last_summaries_refresh: None,
            repo_sync_marks: HashMap::new(),
            typography,
            available_mono_fonts,
            focus_handle,
            modal_focus_handle,
            modal_focus_trapped: false,
            status_bar,
            commit_composer,
            quick_picker,
            notice_log_dialog,
            settings_view,
            code_editor_pane,
            rail_tab: ActivityRailTab::Git,
            center_tab: CenterTab::Log,
            layout: initial_layout,
            sync_activity: SyncActivity::Idle,
            sidebar: SidebarUi {
                tab: SidebarTab::Repos,
                collapsed_branch_folders: BTreeSet::new(),
                branches_rev: 0,
                collapsed_branch_folders_rev: 0,
                branch_cache: sidebar::BranchDrawerCache::default(),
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
                status_rev: 0,
                selection_rev: 0,
                collapsed_dirs_rev: 0,
                rows_cache: sidebar::ChangesRowsCache::default(),
                staging_mode: StagingMode::Unified,
                changes_layout: ChangesListLayout::Tree,
                classic_staged_open: true,
                classic_unstaged_open: true,
                collapsed_change_dirs: BTreeSet::new(),
                selected_hunks: BTreeSet::new(),
                selected_change_idx: 0,
                filter_input: changes_filter_input,
                files_list_state: VirtualListState::default(),
            },
            history: HistoryUi {
                scope: HistoryScope::Head,
                commits: Vec::new(),
                commit_records: Arc::new(Vec::new()),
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
                inspector_files_list_state: VirtualListState::default(),
                inspector_multi_files_list_state: VirtualListState::default(),
                search_input: history_search_input,
                search_debounce_task: None,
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
                markdown_list: {
                    let list = gpui::ListState::new(0, gpui::ListAlignment::Top, px(450.0));
                    let scroll_view = cx.entity().downgrade();
                    list.set_scroll_handler(move |event, _, cx| {
                        let index = event.visible_range.start;
                        let _ = scroll_view.update(cx, |ws, cx| {
                            if ws.editor.markdown_scroll_index != index {
                                ws.editor.markdown_scroll_index = index;
                                cx.notify();
                            }
                        });
                    });
                    list
                },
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
                download_generation: 0,
            },
            repos,
            active_repo_idx: 0,
            branches: Vec::new(),
            active_head_oid: None,
            real_stashes: Vec::new(),
            diff_options: DiffOptions::default(),
            diff_load_seq: 0,
            active_working_diff: None,
            active_commit_diff: None,
            diff_fullscreen: false,
            diff_search_open: false,
            diff_search_input,
            diff_search_match_idx: 0,
            active_diff_highlight: None,
            viewing_staged_diff: false,
            image_diff_overlay: false,
            image_diff_overlay_opacity: 0.5,
            image_diff_cache: None,
            diff_ruler_grab_offset: 0.0,
            diff_ruler_hovered: false,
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
            active_pr_markdown: None,
            selected_pr_file_idx: 0,
            ci_by_ref: HashMap::new(),
            ci_cache: github_view::CiStatusCache::default(),
            github_loading_count: 0,
            github_error: None,
            github_device_flow_gen: 0,
            repo_groups: Vec::new(),
            group_memberships: HashMap::new(),
            nested_repos: HashMap::new(),
            in_progress_op: None,
            active_conflict_path: None,
            active_conflict: None,
            active_conflict_panes: (
                gpui::SharedString::default(),
                gpui::SharedString::default(),
                gpui::SharedString::default(),
            ),
            active_conflict_blocks: Vec::new(),
            active_conflict_block_idx: 0,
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
            compare_show_commits: false,
            compare_selected_file: None,
            compare_files_list_state: VirtualListState::default(),
            compare_file_diff: None,
            project_tree_width: 235.0,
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
            project_root_failed: None,
            remotes: Vec::new(),
            can_publish_to_github: false,
            lfs_status: LfsStatus::default(),
            submodules: Vec::new(),
            focus_order: FocusOrderState::default(),
            overlay: None,
            active_drag: None,
            active_scrollbar_drag: None,
            hovered_scrollbar_id: None,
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
            self.active_pr_markdown = None;
            self.ci_by_ref.clear();
            self.github_error = None;
            self.active_conflict_path = None;
            self.active_conflict = None;
            self.active_conflict_blocks.clear();
            self.active_conflict_panes = (
                gpui::SharedString::default(),
                gpui::SharedString::default(),
                gpui::SharedString::default(),
            );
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
                        | ActiveOverlay::PullStrategyDialog { .. }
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
                self.clear_overlay();
            }
            self.history.selected_commit_indices.clear();
            self.history.multi_commit_summary = None;
            self.history.search_debounce_task = None;
            self.project_files.clear();
            self.project_dirs.clear();
            self.project_loading.clear();
            self.project_root_failed = None;
            self.diff_fullscreen = false;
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
        self.project_root_failed = None;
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
            self.sidebar.bump_branches_rev();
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
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::CancelActiveSync, window, cx);
                                }))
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
        if !matches!(tab, CenterTab::Changes | CenterTab::CommitDiff) {
            self.diff_fullscreen = false;
        }
        self.center_tab = tab;
        if let Some(idx) = self.visible_center_tabs().iter().position(|t| *t == tab) {
            self.center_tab_scroll.scroll_to_item(idx);
        }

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
        let visibility = compute_panel_visibility(
            effective,
            self.rail_tab,
            self.center_tab,
            !self.repos.is_empty(),
            self.diff_fullscreen,
        );
        let zone = if forward {
            self.focus_order.step_next_for(visibility)
        } else {
            self.focus_order.step_prev_for(visibility)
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

    pub(crate) fn refresh_localized_placeholders(&self, locale: Locale, cx: &mut Context<Self>) {
        let strings = UiStrings::for_locale(locale);
        let find_shortcut = crate::keymap::format_keystroke_for_platform("secondary-f");
        let editor_find_placeholder = if locale == Locale::Tr {
            format!("Bul ({find_shortcut})...")
        } else {
            format!("Find ({find_shortcut})...")
        };
        self.sidebar.branch_filter_input.update(cx, |f, cx| {
            f.set_placeholder(strings.branch_filter_placeholder, cx);
        });
        self.quick_picker.update(cx, |picker, cx| {
            picker.set_placeholder(strings.command_palette_placeholder, cx);
        });
        self.history.search_input.update(cx, |f, cx| {
            f.set_placeholder(strings.history_search_placeholder, cx);
        });
        self.commit_composer.update(cx, |composer, cx| {
            composer.refresh_placeholders(locale, cx);
        });
        self.github_repo_search_input.update(cx, |f, cx| {
            f.set_placeholder(strings.github_repo_search_placeholder, cx);
        });
        self.settings_editor_input.update(cx, |f, cx| {
            f.set_placeholder(strings.settings_editor_placeholder, cx);
        });
        self.settings_terminal_input.update(cx, |f, cx| {
            f.set_placeholder(strings.settings_terminal_placeholder, cx);
        });
        self.conflict_editor_input.update(cx, |f, cx| {
            f.set_placeholder(strings.conflict_editor_placeholder, cx);
        });
        self.compare_left_input.update(cx, |f, cx| {
            f.set_placeholder(strings.compare_left_placeholder, cx);
        });
        self.compare_right_input.update(cx, |f, cx| {
            f.set_placeholder(strings.compare_right_placeholder, cx);
        });
        self.project_search_input.update(cx, |f, cx| {
            f.set_placeholder(strings.project_search_placeholder, cx);
        });
        self.sidebar.repo_filter_input.update(cx, |f, cx| {
            f.set_placeholder(strings.repo_filter_placeholder, cx);
        });
        self.worktrees.filter_input.update(cx, |f, cx| {
            f.set_placeholder(strings.worktree_filter_placeholder, cx);
        });
        self.editor.find_input.update(cx, |f, cx| {
            f.set_placeholder(editor_find_placeholder, cx);
        });
        self.editor.replace_input.update(cx, |f, cx| {
            f.set_placeholder(strings.editor_replace_placeholder, cx);
        });
        self.editor.goto_input.update(cx, |f, cx| {
            f.set_placeholder(strings.editor_goto_placeholder, cx);
        });
        self.diff_search_input.update(cx, |f, cx| {
            f.set_placeholder(strings.diff_search_placeholder, cx);
        });
        self.changes.filter_input.update(cx, |f, cx| {
            f.set_placeholder(strings.changes_filter_placeholder, cx);
        });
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
        self.refresh_localized_placeholders(locale, cx);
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
        self.apply_typography_preferences(&updated, Some(window), true, cx);
        let pct = self.typography.zoom_percent();
        self.status_bar
            .update(cx, |bar, cx| bar.set_zoom_percent(pct, cx));
        cx.notify();
    }

    pub(crate) fn save_custom_editor_pref(&mut self, cx: &mut Context<Self>) {
        let raw = self
            .settings_editor_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        let _ = self.prefs_store.update(|p| {
            p.external_editor = (!raw.is_empty()).then_some(raw);
        });
        let is_tr = active_locale() == Locale::Tr;
        self.push_ok_notice(
            if is_tr {
                "Harici editör ayarı kaydedildi"
            } else {
                "External editor preference saved"
            },
            cx,
        );
        cx.notify();
    }

    pub(crate) fn save_custom_terminal_pref(&mut self, cx: &mut Context<Self>) {
        let raw = self
            .settings_terminal_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        let _ = self.prefs_store.update(|p| {
            p.external_terminal = if raw.is_empty() {
                gitrust_core::TerminalKind::Auto
            } else {
                gitrust_core::TerminalKind::Custom(raw)
            };
        });
        let is_tr = active_locale() == Locale::Tr;
        self.push_ok_notice(
            if is_tr {
                "Harici terminal ayarı kaydedildi"
            } else {
                "External terminal preference saved"
            },
            cx,
        );
        cx.notify();
    }

    pub(crate) fn apply_typography_preferences(
        &mut self,
        prefs: &gitrust_core::AppPreferences,
        window: Option<&mut Window>,
        metrics_changed: bool,
        cx: &mut Context<Self>,
    ) {
        let mut next = TypographyMetrics::from_preferences(prefs);
        // Preserve explicitly chosen custom fonts across zoom/scale updates even if the font
        // isn't in the heuristic `available_mono_fonts` subset (falling back only for empty
        // or default font selection).
        let default_font = gitrust_core::AppPreferences::default().font_family;
        let has_explicit_custom_font = !prefs.font_family.trim().is_empty()
            && !prefs.font_family.eq_ignore_ascii_case(&default_font);
        let resolved = if has_explicit_custom_font || self.available_mono_fonts.is_empty() {
            next.code_font_family.clone()
        } else {
            resolve_available_code_font(&next.code_font_family, &self.available_mono_fonts)
        };
        next.code_font_family.clone_from(&resolved);
        set_active_code_font(resolved);
        self.typography = next;
        if let Some(win) = window {
            win.set_rem_size(px(self.typography.rem_size_px));
        }
        let prev_inline_blame = self.editor.inline_blame;
        self.editor.soft_wrap = prefs.editor_soft_wrap;
        self.editor.show_line_numbers = prefs.editor_line_numbers;
        self.editor.show_git_markers = prefs.editor_git_markers;
        self.editor.inline_blame = prefs.editor_inline_blame;
        let code_config = crate::text_field::CodeEditorConfig {
            font_size: px(self.typography.code_font_size_px),
            line_height: px(self.typography.code_line_height_px),
            tab_width: self.typography.tab_width,
            show_whitespace: prefs.show_whitespace,
            soft_wrap: prefs.editor_soft_wrap,
            show_line_numbers: prefs.editor_line_numbers,
            show_git_markers: prefs.editor_git_markers,
        };
        self.editor.buffer_input.update(cx, |field, cx| {
            field.apply_code_editor_config(code_config, metrics_changed, cx);
        });
        if prev_inline_blame != self.editor.inline_blame {
            self.sync_inline_editor_blame(false, cx);
        }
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
        self.apply_typography_preferences(&updated, None, metrics_changed, cx);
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
        let rows = self.picker_rows_for(kind);
        self.quick_picker.update(cx, |picker, cx| {
            picker.open(kind, placeholder, rows, window, cx);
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
            open_submenu_path: Vec::new(),
        }));
        cx.notify();
    }

    /// Wraps a virtualized list element with the shared vertical scrollbar bound to `state`.
    pub(crate) fn wrap_virtual_list_scrollbar(
        &self,
        id: &'static str,
        state: &VirtualListState,
        list: impl IntoElement,
        row_height_px: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let hovered = self.hovered_scrollbar_id == Some(id);
        let dragging = self
            .active_scrollbar_drag
            .as_ref()
            .is_some_and(|d| d.id == id);
        with_vertical_scrollbar(
            id,
            list,
            &state.scroll_handle,
            row_height_px,
            hovered,
            dragging,
            cx.listener(move |this, is_hovered: &bool, _, cx| {
                let next = if *is_hovered {
                    Some(id)
                } else if this.hovered_scrollbar_id == Some(id) {
                    None
                } else {
                    this.hovered_scrollbar_id
                };
                if this.hovered_scrollbar_id != next {
                    this.hovered_scrollbar_id = next;
                    cx.notify();
                }
            }),
            cx.listener(
                |this, (drag, pos): &(VerticalScrollbarDrag, Point<Pixels>), _, cx| {
                    this.active_scrollbar_drag = Some(drag.clone());
                    this.active_drag = Some((DragTarget::VirtualScrollbar, *pos));
                    cx.notify();
                },
            ),
            cx.listener(|_this, (): &(), _, cx| {
                cx.notify();
            }),
        )
    }

    /// Opens an external HTTP/HTTPS URL in the OS browser on a background thread so UI clicks
    /// never block the main render thread.
    pub(crate) fn open_url_async(url: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { gitrust_core::open_url_in_browser(&url) })
                .await;
            if let Err(err) = res {
                let _ = this.update(cx, |ws, cx| {
                    ws.report_core_error(&err, cx);
                });
            }
        })
        .detach();
    }

    /// Closes the active overlay/modal, drops any modal-scoped input subscriptions, and notifies GPUI.
    pub(crate) fn close_overlay(&mut self, cx: &mut Context<Self>) {
        self.clear_overlay();
        cx.notify();
    }

    /// Clears the active overlay/modal and its modal-scoped subscriptions without notifying GPUI.
    pub(crate) fn clear_overlay(&mut self) {
        self.overlay = None;
        self.modal_subscriptions.clear();
        self.modal_focus_trapped = false;
    }

    /// Takes the active overlay/modal out while clearing modal-scoped subscriptions.
    pub(crate) fn take_overlay(&mut self) -> Option<ActiveOverlay> {
        self.modal_subscriptions.clear();
        self.modal_focus_trapped = false;
        self.overlay.take()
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
        self.clear_overlay();
        if let Some(effect) = apply_layout_or_nav_command(
            &cmd,
            &mut self.rail_tab,
            &mut self.center_tab,
            &mut self.sidebar.tab,
            &mut self.layout,
        ) {
            if effect.persist_layout {
                self.persist_layout_preferences();
            }
            if effect.ensure_working_diff_loaded
                && self.active_working_diff.is_none()
                && !self.changes.working_files.is_empty()
            {
                let target_idx = self
                    .changes
                    .selected_change_idx
                    .min(self.changes.working_files.len() - 1);
                self.select_working_change(target_idx, cx);
                return;
            }
            cx.notify();
            return;
        }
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
            CommandId::PushActive => {
                self.quick_push(cx);
                return;
            }
            CommandId::ForcePushLeaseConfirm => {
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
}

#[cfg(feature = "gui")]
impl Render for CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = active_palette();
        let viewport_width: f32 = window.bounds().size.width.into();
        let effective = self.layout.effective_for_width(viewport_width);
        let panel_vis = compute_panel_visibility(
            effective,
            self.rail_tab,
            self.center_tab,
            !self.repos.is_empty(),
            self.diff_fullscreen,
        );
        self.sync_modal_focus_trap(window, cx);

        let top_bar = self.render_top_chrome_bar(window, cx);
        let rail = self.render_activity_rail(window, cx);
        let left_sidebar = if panel_vis.sidebar_visible {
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

        let active_inspector_dock = if panel_vis.inspector_visible {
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
        let overlay = self.render_active_overlay(window, cx).map(|overlay_el| {
            div()
                .id("modal-overlay-focus-trap")
                .key_context("ModalOverlay")
                .track_focus(&self.modal_focus_handle)
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_key_down(cx.listener(Self::handle_modal_key_down))
                .child(overlay_el)
        });

        div()
            .key_context("CockpitWorkspace")
            .relative()
            .size_full()
            .bg(palette.panel.gpui())
            .text_color(palette.text.gpui())
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                let key = &ev.keystroke;
                if this.overlay.is_none()
                    && (key.modifiers.control || key.modifiers.platform)
                    && key.key.as_str() == "f"
                    && matches!(this.center_tab, CenterTab::Changes | CenterTab::CommitDiff)
                {
                    this.open_diff_search(window, cx);
                    cx.stop_propagation();
                }
            }))
            // Global action bindings
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                if this.overlay.is_none()
                    || matches!(this.overlay, Some(ActiveOverlay::QuickPicker { .. }))
                {
                    this.open_quick_picker(QuickPickerKind::CommandPalette, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenRepoPicker, window, cx| {
                if this.overlay.is_none()
                    || matches!(this.overlay, Some(ActiveOverlay::QuickPicker { .. }))
                {
                    this.open_quick_picker(QuickPickerKind::RepoPicker, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenBranchPicker, window, cx| {
                if this.overlay.is_none()
                    || matches!(this.overlay, Some(ActiveOverlay::QuickPicker { .. }))
                {
                    this.open_quick_picker(QuickPickerKind::BranchPicker, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusChanges, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::FocusChanges, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenPushDialog, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::PushActive, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusLog, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::FocusLog, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleDetachedBranches, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::ToggleDetachedBranches, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::ToggleSidebar, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectSidebarTab1, _, cx| {
                if this.overlay.is_none() {
                    this.select_sidebar_tab(SidebarTab::Repos, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectSidebarTab2, _, cx| {
                if this.overlay.is_none() {
                    this.select_sidebar_tab(SidebarTab::Changes, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectSidebarTab3, _, cx| {
                if this.overlay.is_none() {
                    this.select_sidebar_tab(SidebarTab::Worktrees, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectSidebarTab4, _, cx| {
                if this.overlay.is_none() {
                    this.select_sidebar_tab(SidebarTab::Stashes, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectSidebarTab5, _, cx| {
                if this.overlay.is_none() {
                    this.select_sidebar_tab(SidebarTab::Prs, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CommitStaged, window, cx| {
                if this.overlay.is_none() {
                    this.execute_real_commit(false, Some(window), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CommitAndPush, window, cx| {
                if this.overlay.is_none() {
                    this.execute_real_commit(true, Some(window), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RenameSelected, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::RenameBranch(None), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NavigatePrev, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
                if this.center_tab == CenterTab::CommitDiff {
                    this.step_commit_diff_file(-1, cx);
                } else if !this.changes.working_files.is_empty() {
                    let next = this.changes.selected_change_idx.saturating_sub(1);
                    this.select_working_change(next, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NavigateNext, _, cx| {
                if this.overlay.is_some() {
                    return;
                }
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
                if this.overlay.is_none() {
                    this.toggle_inspector_dock(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CycleTheme, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::CycleTheme, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleHighContrast, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::ToggleHighContrast, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleLocale, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::ToggleLocale, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenAddRepo, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::OpenAddRepoDialog, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenInitRepo, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::OpenInitRepoDialog, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenCloneRepo, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::OpenCloneRepoDialog, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::OpenSettings, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FetchActive, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::FetchActive, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PullActive, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::PullActive, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenShortcutsDialog, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::OpenShortcutsDialog, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenAboutDialog, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::OpenAboutDialog, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CheckForUpdates, window, cx| {
                if this.overlay.is_none() {
                    this.execute_command(CommandId::CheckForUpdates, window, cx);
                }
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
                if this.take_overlay().is_some() {
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                } else if this.diff_search_open {
                    this.diff_search_open = false;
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

/// Computes effective focus-ring panel visibility matching `CockpitWorkspace::render`.
#[cfg(any(feature = "gui", test))]
pub(crate) fn compute_panel_visibility(
    effective: crate::workspace::model::EffectiveLayout,
    rail_tab: crate::workspace::model::ActivityRailTab,
    center_tab: crate::workspace::model::CenterTab,
    has_repos: bool,
    diff_fullscreen: bool,
) -> crate::a11y::FocusPanelVisibility {
    let in_settings = rail_tab == crate::workspace::model::ActivityRailTab::Settings;
    let fullscreen_diff = diff_fullscreen
        && matches!(
            center_tab,
            crate::workspace::model::CenterTab::Changes
                | crate::workspace::model::CenterTab::CommitDiff
        );
    let sidebar_visible = effective.show_sidebar && !in_settings && !fullscreen_diff;
    let center_tabs_visible =
        !in_settings && (has_repos || center_tab == crate::workspace::model::CenterTab::PrDiff);
    let inspector_relevant = !in_settings
        && !fullscreen_diff
        && matches!(
            center_tab,
            crate::workspace::model::CenterTab::Log
                | crate::workspace::model::CenterTab::CommitDiff
                | crate::workspace::model::CenterTab::FileHistory
        );
    let inspector_visible = inspector_relevant
        && effective.inspector_dock != crate::workspace::model::InspectorDock::Hidden;
    crate::a11y::FocusPanelVisibility {
        sidebar_visible,
        center_tabs_visible,
        inspector_visible,
    }
}

#[cfg(any(feature = "gui", test))]
struct WatchWakeInner {
    dirty: bool,
    sender_count: usize,
    waker: Option<std::task::Waker>,
}

/// Bounded(1) coalescing sender that wakes the async UI refresh listener immediately when
/// filesystem or auto-fetch events arrive, without any idle polling timer.
#[cfg(any(feature = "gui", test))]
pub(crate) struct WatchWakeSender {
    inner: Arc<Mutex<WatchWakeInner>>,
}

#[cfg(any(feature = "gui", test))]
impl WatchWakeSender {
    pub(crate) fn notify(&self) {
        let waker = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.dirty = true;
            guard.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

#[cfg(any(feature = "gui", test))]
impl Clone for WatchWakeSender {
    fn clone(&self) -> Self {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sender_count += 1;
        drop(guard);
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

#[cfg(any(feature = "gui", test))]
impl Drop for WatchWakeSender {
    fn drop(&mut self) {
        let waker = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.sender_count = guard.sender_count.saturating_sub(1);
            if guard.sender_count == 0 {
                guard.waker.take()
            } else {
                None
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

#[cfg(any(feature = "gui", test))]
pub(crate) struct WatchWakeReceiver {
    inner: Arc<Mutex<WatchWakeInner>>,
}

#[cfg(any(feature = "gui", test))]
impl WatchWakeReceiver {
    pub(crate) fn recv(&mut self) -> impl std::future::Future<Output = bool> + '_ {
        std::future::poll_fn(|cx| {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.dirty {
                guard.dirty = false;
                return std::task::Poll::Ready(true);
            }
            if guard.sender_count == 0 {
                return std::task::Poll::Ready(false);
            }
            guard.waker = Some(cx.waker().clone());
            std::task::Poll::Pending
        })
    }
}

#[cfg(any(feature = "gui", test))]
pub(crate) fn watch_wake_channel() -> (WatchWakeSender, WatchWakeReceiver) {
    let inner = Arc::new(Mutex::new(WatchWakeInner {
        dirty: false,
        sender_count: 1,
        waker: None,
    }));
    (
        WatchWakeSender {
            inner: Arc::clone(&inner),
        },
        WatchWakeReceiver { inner },
    )
}

#[cfg(any(feature = "gui", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LayoutCommandEffect {
    pub(crate) persist_layout: bool,
    pub(crate) ensure_working_diff_loaded: bool,
}

/// Pure reducer for navigation and layout commands dispatched by [`CockpitWorkspace::execute_command`].
///
/// Returns `Some(effect)` when `cmd` is fully handled by mutating workspace navigation/layout
/// state, or `None` for commands that require asynchronous Git I/O or modal dialogs.
#[cfg(any(feature = "gui", test))]
pub(crate) fn apply_layout_or_nav_command(
    cmd: &CommandId,
    rail_tab: &mut crate::workspace::model::ActivityRailTab,
    center_tab: &mut crate::workspace::model::CenterTab,
    sidebar_tab: &mut crate::workspace::model::SidebarTab,
    layout: &mut crate::workspace::model::WorkspaceLayoutState,
) -> Option<LayoutCommandEffect> {
    use crate::workspace::model::{ActivityRailTab, CenterTab, InspectorDock, SidebarTab};

    match cmd {
        CommandId::FocusChanges => {
            *rail_tab = ActivityRailTab::Git;
            *sidebar_tab = SidebarTab::Changes;
            *center_tab = CenterTab::Changes;
            Some(LayoutCommandEffect {
                persist_layout: false,
                ensure_working_diff_loaded: true,
            })
        }
        CommandId::FocusLog => {
            *rail_tab = ActivityRailTab::Git;
            *center_tab = CenterTab::Log;
            Some(LayoutCommandEffect {
                persist_layout: false,
                ensure_working_diff_loaded: false,
            })
        }
        CommandId::ToggleSidebar => {
            layout.sidebar_visible = !layout.sidebar_visible;
            Some(LayoutCommandEffect {
                persist_layout: true,
                ensure_working_diff_loaded: false,
            })
        }
        CommandId::ToggleDetachedBranches => {
            layout.branches_detached_in_log = !layout.branches_detached_in_log;
            Some(LayoutCommandEffect {
                persist_layout: true,
                ensure_working_diff_loaded: false,
            })
        }
        CommandId::ToggleInspectorDock => {
            layout.inspector_dock = match layout.inspector_dock {
                InspectorDock::Right => InspectorDock::Bottom,
                InspectorDock::Bottom | InspectorDock::Hidden => InspectorDock::Right,
            };
            Some(LayoutCommandEffect {
                persist_layout: true,
                ensure_working_diff_loaded: false,
            })
        }
        CommandId::OpenSettings => {
            *rail_tab = ActivityRailTab::Settings;
            Some(LayoutCommandEffect {
                persist_layout: false,
                ensure_working_diff_loaded: false,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::model::{
        ActivityRailTab, CenterTab, InspectorDock, SidebarTab, WorkspaceLayoutState,
    };

    #[test]
    fn apply_layout_or_nav_command_dispatches_navigation_and_layout_toggles() {
        let mut rail = ActivityRailTab::Settings;
        let mut center = CenterTab::CommitDiff;
        let mut sidebar = SidebarTab::Repos;
        let mut layout = WorkspaceLayoutState::default();

        // FocusChanges switches rail to Git, sidebar to Changes, center to Changes, and requests diff load.
        let eff = apply_layout_or_nav_command(
            &CommandId::FocusChanges,
            &mut rail,
            &mut center,
            &mut sidebar,
            &mut layout,
        )
        .expect("FocusChanges handled");
        assert_eq!(rail, ActivityRailTab::Git);
        assert_eq!(sidebar, SidebarTab::Changes);
        assert_eq!(center, CenterTab::Changes);
        assert!(!eff.persist_layout);
        assert!(eff.ensure_working_diff_loaded);

        // ToggleSidebar flips visibility and requests persistence.
        let before_sidebar = layout.sidebar_visible;
        let eff = apply_layout_or_nav_command(
            &CommandId::ToggleSidebar,
            &mut rail,
            &mut center,
            &mut sidebar,
            &mut layout,
        )
        .expect("ToggleSidebar handled");
        assert_eq!(layout.sidebar_visible, !before_sidebar);
        assert!(eff.persist_layout);

        // ToggleInspectorDock cycles Right -> Bottom -> Right, and Hidden -> Right.
        layout.inspector_dock = InspectorDock::Right;
        let _ = apply_layout_or_nav_command(
            &CommandId::ToggleInspectorDock,
            &mut rail,
            &mut center,
            &mut sidebar,
            &mut layout,
        );
        assert_eq!(layout.inspector_dock, InspectorDock::Bottom);
        let _ = apply_layout_or_nav_command(
            &CommandId::ToggleInspectorDock,
            &mut rail,
            &mut center,
            &mut sidebar,
            &mut layout,
        );
        assert_eq!(layout.inspector_dock, InspectorDock::Right);
        layout.inspector_dock = InspectorDock::Hidden;
        let _ = apply_layout_or_nav_command(
            &CommandId::ToggleInspectorDock,
            &mut rail,
            &mut center,
            &mut sidebar,
            &mut layout,
        );
        assert_eq!(layout.inspector_dock, InspectorDock::Right);

        // ToggleDetachedBranches flips detached branch column flag.
        let before_det = layout.branches_detached_in_log;
        let _ = apply_layout_or_nav_command(
            &CommandId::ToggleDetachedBranches,
            &mut rail,
            &mut center,
            &mut sidebar,
            &mut layout,
        );
        assert_eq!(layout.branches_detached_in_log, !before_det);

        // OpenSettings switches rail; FocusLog returns to Git/Log.
        let _ = apply_layout_or_nav_command(
            &CommandId::OpenSettings,
            &mut rail,
            &mut center,
            &mut sidebar,
            &mut layout,
        );
        assert_eq!(rail, ActivityRailTab::Settings);
        let _ = apply_layout_or_nav_command(
            &CommandId::FocusLog,
            &mut rail,
            &mut center,
            &mut sidebar,
            &mut layout,
        );
        assert_eq!(rail, ActivityRailTab::Git);
        assert_eq!(center, CenterTab::Log);

        // Non-layout async commands return None so execute_command handles them directly.
        assert_eq!(
            apply_layout_or_nav_command(
                &CommandId::FetchActive,
                &mut rail,
                &mut center,
                &mut sidebar,
                &mut layout,
            ),
            None
        );
    }

    #[test]
    fn compute_panel_visibility_matches_settings_empty_and_diff_tabs() {
        let layout = WorkspaceLayoutState::default();
        let wide = layout.effective_for_width(1440.0);

        let log_vis =
            compute_panel_visibility(wide, ActivityRailTab::Git, CenterTab::Log, true, false);
        assert!(log_vis.sidebar_visible);
        assert!(log_vis.center_tabs_visible);
        assert!(log_vis.inspector_visible);

        // Changes tab hides the commit inspector.
        let changes_vis =
            compute_panel_visibility(wide, ActivityRailTab::Git, CenterTab::Changes, true, false);
        assert!(changes_vis.sidebar_visible);
        assert!(changes_vis.center_tabs_visible);
        assert!(!changes_vis.inspector_visible);

        // Fullscreen working diff hides sidebar & inspector while keeping Changes active.
        let fullscreen_vis =
            compute_panel_visibility(wide, ActivityRailTab::Git, CenterTab::Changes, true, true);
        assert!(!fullscreen_vis.sidebar_visible);
        assert!(fullscreen_vis.center_tabs_visible);
        assert!(!fullscreen_vis.inspector_visible);

        // Settings rail hides sidebar, center tabs, and inspector.
        let settings_vis =
            compute_panel_visibility(wide, ActivityRailTab::Settings, CenterTab::Log, true, false);
        assert!(!settings_vis.sidebar_visible);
        assert!(!settings_vis.center_tabs_visible);
        assert!(!settings_vis.inspector_visible);

        // Empty workspace hides center tabs (except PrDiff).
        let empty_vis =
            compute_panel_visibility(wide, ActivityRailTab::Git, CenterTab::Log, false, false);
        assert!(empty_vis.sidebar_visible);
        assert!(!empty_vis.center_tabs_visible);
    }

    #[test]
    fn watch_wake_channel_coalesces_signals_and_wakes_on_drop() {
        use std::pin::pin;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::{Context, Poll, Wake, Waker};

        struct CountWake(AtomicUsize);
        impl Wake for CountWake {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let (tx, mut rx) = watch_wake_channel();
        let tx2 = tx.clone();

        // Multiple signals coalesce into a single wakeup (bounded(1)).
        tx.notify();
        tx2.notify();
        tx.notify();

        let wake_counter = Arc::new(CountWake(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wake_counter));
        let mut cx = Context::from_waker(&waker);

        {
            let mut fut = pin!(rx.recv());
            assert_eq!(fut.as_mut().poll(&mut cx), Poll::Ready(true));
        }

        // Next recv parks cleanly until a new notify arrives.
        {
            let mut fut = pin!(rx.recv());
            assert_eq!(fut.as_mut().poll(&mut cx), Poll::Pending);
            assert_eq!(wake_counter.0.load(Ordering::SeqCst), 0);

            tx2.notify();
            assert_eq!(wake_counter.0.load(Ordering::SeqCst), 1);
            assert_eq!(fut.as_mut().poll(&mut cx), Poll::Ready(true));
        }

        // Dropping only one sender does not close the channel; dropping the last closes and wakes.
        drop(tx2);
        {
            let mut fut = pin!(rx.recv());
            assert_eq!(fut.as_mut().poll(&mut cx), Poll::Pending);
            drop(tx);
            assert_eq!(wake_counter.0.load(Ordering::SeqCst), 2);
            assert_eq!(fut.as_mut().poll(&mut cx), Poll::Ready(false));
        }
    }
}
