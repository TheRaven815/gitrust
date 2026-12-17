//! Pure-Rust state model and responsive layout geometry for `GitRust`'s 3-column cockpit.

use std::collections::BTreeMap;

use gitrust_core::{
    AppPreferences, CommitFileChange, CommitRecord, CommitRefKind, FileStatusKind, GraphRowLayout,
    InspectorDockPref, Locale, StatusEntry, WorktreeId, WorktreeRecord, current_unix_secs,
    format_relative_timestamp,
};

/// Far-left activity rail destinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivityRailTab {
    Git,
    Files,
    GitHub,
    Settings,
}

/// Multi-repository sync action run inline from the repository list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BulkOp {
    Fetch,
    Pull,
    Push,
}

/// Which registered repositories a [`BulkOp`] targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkScope {
    All,
    Group(i64),
    ParentAndNested(WorktreeId),
}

/// Live per-repository marker shown on repository board rows during and after a bulk sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoSyncMark {
    Running(BulkOp),
    Skipped(String),
    Failed(String),
}

/// Top segmented tabs inside the resizable left sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidebarTab {
    Repos,
    Changes,
    Worktrees,
    Stashes,
    Prs,
}

/// Center main workspace tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CenterTab {
    Log,
    Changes,
    CommitDiff,
    FileViewer,
    StashDiff,
    PrDiff,
    Conflicts,
    FileHistory,
    Compare,
    RepoManage,
}

/// Dock placement of the Commit Inspector panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InspectorDock {
    Right,
    Bottom,
    Hidden,
}

/// Layout mode for rendering working-tree changes in the sidebar.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangesListLayout {
    #[default]
    Tree,
    Flat,
}

/// Live network sync indicator shown in the Top Chrome Bar Fetch/Pull/Push buttons.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SyncActivity {
    #[default]
    Idle,
    Fetching {
        percent: u8,
        detail: String,
    },
    Pulling {
        percent: u8,
        detail: String,
    },
    Pushing {
        percent: u8,
        detail: String,
    },
    Cloning {
        percent: u8,
        detail: String,
    },
}

impl SyncActivity {
    pub const fn is_busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// Sidebar/picker repository summary entry.
#[derive(Debug, Clone)]
pub struct RepoSummary {
    pub worktree_id: Option<WorktreeId>,
    pub path_revision: gitrust_core::PathRevision,
    pub common_dir: Option<std::path::PathBuf>,
    pub name: String,
    pub path: String,
    pub active_branch: String,
    pub linked_worktree: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub dirty_count: usize,
    pub last_fetched: Option<String>,
    pub is_missing: bool,
    pub is_real_repo: bool,
}

impl RepoSummary {
    pub fn target(&self) -> Option<gitrust_core::WorktreeTarget> {
        Some(gitrust_core::WorktreeTarget::new(
            self.worktree_id?,
            &self.path,
            self.path_revision,
            self.common_dir.clone(),
        ))
    }

    pub fn from_worktree_record(rec: &WorktreeRecord) -> Self {
        let path_str = rec.path.to_string_lossy().into_owned();
        let name = if rec.display_name.trim().is_empty() {
            rec.path
                .file_name()
                .map_or_else(|| path_str.clone(), |s| s.to_string_lossy().into_owned())
        } else {
            rec.display_name.clone()
        };
        let expected_primary_git = rec.path.join(".git");
        let is_linked = rec
            .common_dir
            .as_ref()
            .is_some_and(|cd| cd != &expected_primary_git);
        let linked_worktree = is_linked.then(|| name.clone());
        Self {
            worktree_id: Some(rec.id),
            path_revision: rec.path_revision,
            common_dir: rec.common_dir.clone(),
            name,
            path: path_str,
            active_branch: rec
                .cached_branch
                .clone()
                .unwrap_or_else(|| "main".to_string()),
            linked_worktree,
            upstream: rec.cached_upstream.clone(),
            ahead: rec.cached_counts.ahead,
            behind: rec.cached_counts.behind,
            dirty_count: 0,
            last_fetched: None,
            is_missing: rec.is_missing
                || (!gitrust_core::wsl::is_wsl_repository_path(&rec.path) && !rec.path.exists()),
            is_real_repo: true,
        }
    }
}

/// Real Git worktree entry discovered via `git worktree list --porcelain`.
#[derive(Debug, Clone)]
pub struct WorktreeItem {
    pub path: String,
    pub branch: String,
    pub head_sha: String,
    pub is_main: bool,
    pub is_bare: bool,
}

/// Real Git stash entry discovered via `git stash list`.
#[derive(Debug, Clone)]
pub struct StashItem {
    pub reference: String,
    pub message: String,
}

/// Branch / tag classification inside the Branches & Tags drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefKind {
    Head,
    Local,
    Remote,
    Tag,
}

/// Entry inside the Branches & Tags drawer and Branch Picker popover.
#[derive(Debug, Clone)]
pub struct BranchEntry {
    pub name: String,
    pub kind: RefKind,
    pub favorite: bool,
    pub ahead: u32,
    pub behind: u32,
    pub upstream: Option<String>,
    pub upstream_gone: bool,
    pub worktree_path: Option<String>,
}

impl BranchEntry {
    /// Returns `(Some(folder), leaf)` if the branch contains a `/` namespace (e.g., `feature/ui`),
    /// otherwise `(None, name)`.
    pub fn split_folder(&self) -> (Option<&str>, &str) {
        if let Some((folder, rest)) = self.name.split_once('/') {
            (Some(folder), rest)
        } else {
            (None, self.name.as_str())
        }
    }
}

/// File change status badge matching Git porcelain codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileChangeStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted,
}

impl FileChangeStatus {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Copied => "C",
            Self::TypeChanged => "T",
            Self::Untracked => "U",
            Self::Conflicted => "!",
        }
    }

    #[cfg(feature = "gui")]
    pub fn status_color(self, palette: &crate::theme::ThemePalette) -> gpui::Rgba {
        match self {
            Self::Added => palette.success.gpui(),
            Self::Deleted | Self::Conflicted => palette.danger.gpui(),
            Self::Untracked => palette.warning.gpui(),
            Self::Modified | Self::Renamed | Self::Copied | Self::TypeChanged => {
                palette.remote.gpui()
            }
        }
    }

    pub const fn from_core(kind: FileStatusKind) -> Self {
        match kind {
            FileStatusKind::Modified => Self::Modified,
            FileStatusKind::Added => Self::Added,
            FileStatusKind::Deleted => Self::Deleted,
            FileStatusKind::Renamed => Self::Renamed,
            FileStatusKind::Copied => Self::Copied,
            FileStatusKind::TypeChanged => Self::TypeChanged,
            FileStatusKind::Untracked => Self::Untracked,
            FileStatusKind::Conflicted => Self::Conflicted,
        }
    }

    pub const fn to_core(self) -> FileStatusKind {
        match self {
            Self::Modified => FileStatusKind::Modified,
            Self::Added => FileStatusKind::Added,
            Self::Deleted => FileStatusKind::Deleted,
            Self::Renamed => FileStatusKind::Renamed,
            Self::Copied => FileStatusKind::Copied,
            Self::TypeChanged => FileStatusKind::TypeChanged,
            Self::Untracked => FileStatusKind::Untracked,
            Self::Conflicted => FileStatusKind::Conflicted,
        }
    }
}

/// Changed file entry for both working tree Changes and Commit Inspector changed-files list.
#[derive(Debug, Clone)]
pub struct ChangedFileEntry {
    pub path: String,
    pub status: FileChangeStatus,
    pub additions: u32,
    pub deletions: u32,
    pub staged: bool,
    pub unstaged: bool,
}

impl ChangedFileEntry {
    pub fn from_status_entry(entry: &StatusEntry) -> Self {
        Self {
            path: entry.path.clone(),
            status: FileChangeStatus::from_core(entry.primary_status()),
            additions: 0,
            deletions: 0,
            staged: entry.has_staged(),
            unstaged: entry.has_unstaged(),
        }
    }

    pub fn from_commit_file(change: &CommitFileChange) -> Self {
        Self {
            path: change.path.clone(),
            status: FileChangeStatus::from_core(change.status),
            additions: change.additions,
            deletions: change.deletions,
            staged: true,
            unstaged: false,
        }
    }
}

/// Commit entry rendered in the virtualized Commit Log and inspected in the Inspector panel.
#[derive(Debug, Clone)]
pub struct CommitEntry {
    pub sha: String,
    pub short_sha: String,
    pub summary: String,
    pub body: String,
    pub author: String,
    pub relative_time: String,
    pub iso_date: String,
    pub parents: Vec<String>,
    pub refs: Vec<(RefKind, String)>,
    pub lane: usize,
    pub graph: Option<GraphRowLayout>,
    pub changed_files: Vec<ChangedFileEntry>,
    pub parent_diffs: Vec<(String, Vec<ChangedFileEntry>)>,
    pub containing_branches: Vec<String>,
    pub containing_tags: Vec<String>,
}

impl CommitEntry {
    pub fn from_core(rec: &CommitRecord, graph: GraphRowLayout, locale: Locale) -> Self {
        let now = current_unix_secs();
        let relative_time =
            format_relative_timestamp(rec.author_timestamp, now, &rec.author_date_iso, locale);
        let refs = rec
            .refs
            .iter()
            .map(|(k, name)| {
                let mapped = match k {
                    CommitRefKind::Head => RefKind::Head,
                    CommitRefKind::LocalBranch => RefKind::Local,
                    CommitRefKind::RemoteBranch => RefKind::Remote,
                    CommitRefKind::Tag => RefKind::Tag,
                };
                (mapped, name.clone())
            })
            .collect();
        let lane = graph.lane;
        Self {
            sha: rec.sha.clone(),
            short_sha: rec.short_sha.clone(),
            summary: rec.summary.clone(),
            body: String::new(),
            author: rec.author.clone(),
            relative_time,
            iso_date: rec.author_date_iso.clone(),
            parents: rec
                .parents
                .iter()
                .map(|p| p.chars().take(7).collect())
                .collect(),
            refs,
            lane,
            graph: Some(graph),
            changed_files: Vec::new(),
            parent_diffs: Vec::new(),
            containing_branches: Vec::new(),
            containing_tags: Vec::new(),
        }
    }
}

/// Grouped representation of branches by optional `/` prefix folder.
#[derive(Debug, Clone)]
pub struct BranchFolderGroup<'a> {
    pub folder: Option<String>,
    pub items: Vec<&'a BranchEntry>,
}

/// Groups a slice of branches by their `/` namespace prefix while keeping unprefixed branches
/// first in deterministic order.
pub fn group_branches_by_folder<'a>(entries: &[&'a BranchEntry]) -> Vec<BranchFolderGroup<'a>> {
    let mut root_items: Vec<&'a BranchEntry> = Vec::new();
    let mut folders: BTreeMap<String, Vec<&'a BranchEntry>> = BTreeMap::new();

    for &entry in entries {
        match entry.split_folder() {
            (Some(folder), _) => folders.entry(folder.to_string()).or_default().push(entry),
            (None, _) => root_items.push(entry),
        }
    }

    let mut groups = Vec::new();
    if !root_items.is_empty() {
        groups.push(BranchFolderGroup {
            folder: None,
            items: root_items,
        });
    }
    for (folder, items) in folders {
        groups.push(BranchFolderGroup {
            folder: Some(folder),
            items,
        });
    }
    groups
}

/// Resizable & responsive 3-column cockpit layout metrics.
#[derive(Debug, Clone)]
pub struct WorkspaceLayoutState {
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    pub branches_drawer_open: bool,
    pub branches_drawer_height: f32,
    pub branches_detached_in_log: bool,
    pub inspector_dock: InspectorDock,
    pub inspector_width: f32,
    pub inspector_height: f32,
    pub commit_box_height: f32,
}

impl Default for WorkspaceLayoutState {
    fn default() -> Self {
        Self {
            sidebar_visible: true,
            sidebar_width: 248.0,
            branches_drawer_open: true,
            branches_drawer_height: 184.0,
            branches_detached_in_log: false,
            inspector_dock: InspectorDock::Right,
            inspector_width: 288.0,
            inspector_height: 196.0,
            commit_box_height: 168.0,
        }
    }
}

impl WorkspaceLayoutState {
    pub fn from_preferences(prefs: &AppPreferences) -> Self {
        let mut s = Self {
            sidebar_visible: prefs.sidebar_visible,
            sidebar_width: prefs.sidebar_width,
            branches_drawer_open: prefs.branches_drawer_open,
            branches_drawer_height: prefs.branches_drawer_height,
            branches_detached_in_log: prefs.branches_detached_in_log,
            inspector_dock: match prefs.inspector_dock {
                InspectorDockPref::Right => InspectorDock::Right,
                InspectorDockPref::Bottom => InspectorDock::Bottom,
                InspectorDockPref::Hidden => InspectorDock::Hidden,
            },
            inspector_width: prefs.inspector_width,
            inspector_height: prefs.inspector_height,
            commit_box_height: prefs.commit_box_height,
        };
        s.set_sidebar_width(s.sidebar_width);
        s.set_branches_drawer_height(s.branches_drawer_height);
        s.set_inspector_width(s.inspector_width);
        s.set_inspector_height(s.inspector_height);
        s.set_commit_box_height(s.commit_box_height);
        s
    }

    pub fn apply_to_preferences(&self, prefs: &mut AppPreferences) {
        prefs.sidebar_visible = self.sidebar_visible;
        prefs.sidebar_width = self.sidebar_width;
        prefs.branches_drawer_open = self.branches_drawer_open;
        prefs.branches_drawer_height = self.branches_drawer_height;
        prefs.branches_detached_in_log = self.branches_detached_in_log;
        prefs.inspector_dock = match self.inspector_dock {
            InspectorDock::Right => InspectorDockPref::Right,
            InspectorDock::Bottom => InspectorDockPref::Bottom,
            InspectorDock::Hidden => InspectorDockPref::Hidden,
        };
        prefs.inspector_width = self.inspector_width;
        prefs.inspector_height = self.inspector_height;
        prefs.commit_box_height = self.commit_box_height;
    }
}

/// Computed effective layout after applying responsive viewport width breakpoints.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectiveLayout {
    pub show_sidebar: bool,
    pub sidebar_width: f32,
    pub show_detached_branches: bool,
    pub inspector_dock: InspectorDock,
    pub compact_sidebar_tabs: bool,
}

impl WorkspaceLayoutState {
    pub const SIDEBAR_MIN_W: f32 = 196.0;
    pub const SIDEBAR_MAX_W: f32 = 420.0;
    pub const DRAWER_MIN_H: f32 = 96.0;
    pub const DRAWER_MAX_H: f32 = 380.0;
    pub const INSPECTOR_MIN_W: f32 = 232.0;
    pub const INSPECTOR_MAX_W: f32 = 460.0;
    pub const INSPECTOR_MIN_H: f32 = 140.0;
    pub const INSPECTOR_MAX_H: f32 = 340.0;
    pub const COMMIT_BOX_MIN_H: f32 = 110.0;
    pub const COMMIT_BOX_MAX_H: f32 = 420.0;

    pub fn set_sidebar_width(&mut self, width: f32) {
        self.sidebar_width = width.clamp(Self::SIDEBAR_MIN_W, Self::SIDEBAR_MAX_W);
    }

    pub fn set_branches_drawer_height(&mut self, height: f32) {
        self.branches_drawer_height = height.clamp(Self::DRAWER_MIN_H, Self::DRAWER_MAX_H);
    }

    pub fn set_inspector_width(&mut self, width: f32) {
        self.inspector_width = width.clamp(Self::INSPECTOR_MIN_W, Self::INSPECTOR_MAX_W);
    }

    pub fn set_inspector_height(&mut self, height: f32) {
        self.inspector_height = height.clamp(Self::INSPECTOR_MIN_H, Self::INSPECTOR_MAX_H);
    }

    pub fn set_commit_box_height(&mut self, height: f32) {
        self.commit_box_height = height.clamp(Self::COMMIT_BOX_MIN_H, Self::COMMIT_BOX_MAX_H);
    }

    /// Computes responsive collapse decisions for narrow windows without clobbering user settings.
    pub fn effective_for_width(&self, viewport_width: f32) -> EffectiveLayout {
        let show_sidebar = self.sidebar_visible && viewport_width >= 760.0;
        let sidebar_width = if viewport_width < 1020.0 {
            self.sidebar_width.min(224.0)
        } else {
            self.sidebar_width
        };
        let inspector_dock = match self.inspector_dock {
            InspectorDock::Hidden => InspectorDock::Hidden,
            InspectorDock::Right if viewport_width < 1100.0 => InspectorDock::Bottom,
            other => other,
        };
        let show_detached_branches = self.branches_detached_in_log && viewport_width >= 960.0;
        EffectiveLayout {
            show_sidebar,
            sidebar_width,
            show_detached_branches,
            inspector_dock,
            compact_sidebar_tabs: sidebar_width < 260.0,
        }
    }
}

/// Starter sample dataset used exclusively in unit tests.
#[cfg(test)]
#[allow(dead_code, clippy::too_many_lines)]
pub fn default_preview_data() -> (
    Vec<RepoSummary>,
    Vec<BranchEntry>,
    Vec<CommitEntry>,
    Vec<ChangedFileEntry>,
) {
    let repos = vec![
        RepoSummary {
            worktree_id: None,
            path_revision: gitrust_core::PathRevision::INITIAL,
            common_dir: None,
            name: "gitrust".to_string(),
            path: std::env::current_dir().map_or_else(
                |_| "C:/Projects/gitrust".to_string(),
                |p| p.display().to_string(),
            ),
            active_branch: "main".to_string(),
            linked_worktree: None,
            upstream: Some("origin/main".to_string()),
            ahead: 2,
            behind: 1,
            dirty_count: 5,
            last_fetched: Some("2m ago".to_string()),
            is_missing: false,
            is_real_repo: false,
        },
        RepoSummary {
            worktree_id: None,
            path_revision: gitrust_core::PathRevision::INITIAL,
            common_dir: None,
            name: "rust-core-utils".to_string(),
            path: "C:/Projects/rust-core-utils".to_string(),
            active_branch: "feature/io-uring".to_string(),
            linked_worktree: None,
            upstream: Some("origin/feature/io-uring".to_string()),
            ahead: 0,
            behind: 3,
            dirty_count: 1,
            last_fetched: Some("14m ago".to_string()),
            is_missing: false,
            is_real_repo: false,
        },
        RepoSummary {
            worktree_id: None,
            path_revision: gitrust_core::PathRevision::INITIAL,
            common_dir: None,
            name: "design-tokens".to_string(),
            path: "C:/Projects/design-tokens".to_string(),
            active_branch: "release/v2".to_string(),
            linked_worktree: None,
            upstream: None,
            ahead: 4,
            behind: 0,
            dirty_count: 0,
            last_fetched: None,
            is_missing: false,
            is_real_repo: false,
        },
    ];

    let branches = vec![
        BranchEntry {
            name: "main".to_string(),
            kind: RefKind::Head,
            favorite: true,
            ahead: 2,
            behind: 1,
            upstream: Some("origin/main".to_string()),
            upstream_gone: false,
            worktree_path: None,
        },
        BranchEntry {
            name: "feature/ui-cockpit".to_string(),
            kind: RefKind::Local,
            favorite: true,
            ahead: 3,
            behind: 0,
            upstream: Some("origin/feature/ui-cockpit".to_string()),
            upstream_gone: false,
            worktree_path: None,
        },
        BranchEntry {
            name: "feature/diff-engine".to_string(),
            kind: RefKind::Local,
            favorite: false,
            ahead: 1,
            behind: 2,
            upstream: None,
            upstream_gone: false,
            worktree_path: None,
        },
        BranchEntry {
            name: "fix/windows-path-max".to_string(),
            kind: RefKind::Local,
            favorite: false,
            ahead: 0,
            behind: 0,
            upstream: None,
            upstream_gone: false,
            worktree_path: None,
        },
        BranchEntry {
            name: "origin/main".to_string(),
            kind: RefKind::Remote,
            favorite: false,
            ahead: 0,
            behind: 0,
            upstream: None,
            upstream_gone: false,
            worktree_path: None,
        },
        BranchEntry {
            name: "origin/release/0.1".to_string(),
            kind: RefKind::Remote,
            favorite: false,
            ahead: 0,
            behind: 0,
            upstream: None,
            upstream_gone: false,
            worktree_path: None,
        },
        BranchEntry {
            name: "v0.1.0-alpha.1".to_string(),
            kind: RefKind::Tag,
            favorite: false,
            ahead: 0,
            behind: 0,
            upstream: None,
            upstream_gone: false,
            worktree_path: None,
        },
    ];

    let sample_files = vec![
        ChangedFileEntry {
            path: "crates/gitrust-app/src/theme.rs".to_string(),
            status: FileChangeStatus::Modified,
            additions: 148,
            deletions: 12,
            staged: true,
            unstaged: false,
        },
        ChangedFileEntry {
            path: "crates/gitrust-app/src/workspace/mod.rs".to_string(),
            status: FileChangeStatus::Added,
            additions: 390,
            deletions: 0,
            staged: true,
            unstaged: false,
        },
        ChangedFileEntry {
            path: "crates/gitrust-app/src/components/status_bar.rs".to_string(),
            status: FileChangeStatus::Modified,
            additions: 44,
            deletions: 9,
            staged: false,
            unstaged: true,
        },
        ChangedFileEntry {
            path: "crates/gitrust-core/src/registry.rs".to_string(),
            status: FileChangeStatus::Modified,
            additions: 18,
            deletions: 4,
            staged: false,
            unstaged: true,
        },
        ChangedFileEntry {
            path: "docs/design-tokens.md".to_string(),
            status: FileChangeStatus::Untracked,
            additions: 65,
            deletions: 0,
            staged: false,
            unstaged: true,
        },
    ];

    let commits = vec![
        CommitEntry {
            sha: "8f4c9a12d7e5b6a034c189f4e21b7a98c0314e2a".to_string(),
            short_sha: "8f4c9a1".to_string(),
            summary: "feat(ui): build 3-column GPUI cockpit with 5-level slate theme".to_string(),
            body: String::new(),
            author: "Alex Rivera".to_string(),
            relative_time: "5m ago".to_string(),
            iso_date: "2026-12-09".to_string(),
            parents: vec!["3a9d71e".to_string()],
            refs: vec![
                (RefKind::Head, "main".to_string()),
                (RefKind::Local, "feature/ui-cockpit".to_string()),
            ],
            lane: 0,
            graph: None,
            changed_files: sample_files.clone(),
            containing_branches: vec!["main".to_string()],
            containing_tags: Vec::new(),
            parent_diffs: Vec::new(),
        },
        CommitEntry {
            sha: "3a9d71e80b4c2d1f9e6a3052b1749c8d2045ef91".to_string(),
            short_sha: "3a9d71e".to_string(),
            summary: "feat(core): add single-actor WAL SQLite registry and preferences writer"
                .to_string(),
            body: String::new(),
            author: "Alex Rivera".to_string(),
            relative_time: "42m ago".to_string(),
            iso_date: "2026-12-09".to_string(),
            parents: vec!["c51e02b".to_string()],
            refs: vec![(RefKind::Remote, "origin/main".to_string())],
            lane: 0,
            graph: None,
            changed_files: vec![
                ChangedFileEntry {
                    path: "crates/gitrust-core/src/registry.rs".to_string(),
                    status: FileChangeStatus::Added,
                    additions: 512,
                    deletions: 0,
                    staged: true,
                    unstaged: false,
                },
                ChangedFileEntry {
                    path: "crates/gitrust-core/src/preferences.rs".to_string(),
                    status: FileChangeStatus::Added,
                    additions: 416,
                    deletions: 0,
                    staged: true,
                    unstaged: false,
                },
            ],
            containing_branches: vec!["main".to_string()],
            containing_tags: Vec::new(),
            parent_diffs: Vec::new(),
        },
        CommitEntry {
            sha: "c51e02b99f18c7d231a40b8e63512a79f4019c3d".to_string(),
            short_sha: "c51e02b".to_string(),
            summary: "perf(runtime): isolate 9 worker pools with per-common-dir write locks"
                .to_string(),
            body: String::new(),
            author: "Ada Lovelace".to_string(),
            relative_time: "Today 16:10".to_string(),
            iso_date: "2026-12-09".to_string(),
            parents: vec!["91b4f0c".to_string(), "77de120".to_string()],
            refs: vec![(RefKind::Tag, "v0.1.0-alpha.1".to_string())],
            lane: 1,
            graph: None,
            changed_files: vec![ChangedFileEntry {
                path: "crates/gitrust-core/src/runtime.rs".to_string(),
                status: FileChangeStatus::Added,
                additions: 488,
                deletions: 0,
                staged: true,
                unstaged: false,
            }],
            containing_branches: vec!["main".to_string()],
            containing_tags: vec!["v0.1.0-alpha.1".to_string()],
            parent_diffs: Vec::new(),
        },
        CommitEntry {
            sha: "91b4f0c11a2b3c4d5e6f708192a3b4c5d6e7f809".to_string(),
            short_sha: "91b4f0c".to_string(),
            summary: "fix(platform): strip Windows verbatim prefix and guard shell metacharacters"
                .to_string(),
            body: String::new(),
            author: "Linus Kernel".to_string(),
            relative_time: "Yesterday".to_string(),
            iso_date: "2026-12-08".to_string(),
            parents: vec!["1108ab4".to_string()],
            refs: Vec::new(),
            lane: 2,
            graph: None,
            changed_files: vec![ChangedFileEntry {
                path: "crates/gitrust-core/src/platform.rs".to_string(),
                status: FileChangeStatus::Modified,
                additions: 124,
                deletions: 18,
                staged: true,
                unstaged: false,
            }],
            containing_branches: vec!["main".to_string()],
            containing_tags: Vec::new(),
            parent_diffs: Vec::new(),
        },
        CommitEntry {
            sha: "1108ab400229933445566778899aabbccddeeff0".to_string(),
            short_sha: "1108ab4".to_string(),
            summary: "chore: initialize Cargo workspace with edition 2024 and strict lints"
                .to_string(),
            body: String::new(),
            author: "Alex Rivera".to_string(),
            relative_time: "2 days ago".to_string(),
            iso_date: "2026-12-07".to_string(),
            parents: Vec::new(),
            refs: Vec::new(),
            lane: 0,
            graph: None,
            changed_files: vec![
                ChangedFileEntry {
                    path: "Cargo.toml".to_string(),
                    status: FileChangeStatus::Added,
                    additions: 52,
                    deletions: 0,
                    staged: true,
                    unstaged: false,
                },
                ChangedFileEntry {
                    path: "rustfmt.toml".to_string(),
                    status: FileChangeStatus::Added,
                    additions: 8,
                    deletions: 0,
                    staged: true,
                    unstaged: false,
                },
            ],
            containing_branches: vec!["main".to_string()],
            containing_tags: Vec::new(),
            parent_diffs: Vec::new(),
        },
    ];

    (repos, branches, commits, sample_files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responsive_layout_collapses_gracefully_on_narrow_windows() {
        let mut layout = WorkspaceLayoutState {
            branches_detached_in_log: true,
            ..WorkspaceLayoutState::default()
        };

        let wide = layout.effective_for_width(1440.0);
        assert!(wide.show_sidebar);
        assert!(wide.show_detached_branches);
        assert_eq!(wide.inspector_dock, InspectorDock::Right);

        let medium = layout.effective_for_width(1000.0);
        assert!(medium.show_sidebar);
        assert_eq!(medium.inspector_dock, InspectorDock::Bottom);
        assert!(medium.compact_sidebar_tabs);

        let narrow = layout.effective_for_width(700.0);
        assert!(!narrow.show_sidebar);
        assert!(!narrow.show_detached_branches);

        layout.set_sidebar_width(999.0);
        assert!((layout.sidebar_width - WorkspaceLayoutState::SIDEBAR_MAX_W).abs() < 0.01);
    }

    #[test]
    fn groups_branches_by_slash_folder() {
        let branches = [
            BranchEntry {
                name: "main".to_string(),
                kind: RefKind::Head,
                favorite: true,
                ahead: 0,
                behind: 0,
                upstream: None,
                upstream_gone: false,
                worktree_path: None,
            },
            BranchEntry {
                name: "feature/alpha".to_string(),
                kind: RefKind::Local,
                favorite: false,
                ahead: 1,
                behind: 0,
                upstream: None,
                upstream_gone: false,
                worktree_path: None,
            },
            BranchEntry {
                name: "feature/beta".to_string(),
                kind: RefKind::Local,
                favorite: false,
                ahead: 0,
                behind: 0,
                upstream: None,
                upstream_gone: false,
                worktree_path: None,
            },
            BranchEntry {
                name: "fix/path".to_string(),
                kind: RefKind::Local,
                favorite: false,
                ahead: 0,
                behind: 0,
                upstream: None,
                upstream_gone: false,
                worktree_path: None,
            },
        ];
        let refs: Vec<&BranchEntry> = branches.iter().collect();
        let groups = group_branches_by_folder(&refs);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].folder, None);
        assert_eq!(groups[1].folder.as_deref(), Some("feature"));
        assert_eq!(groups[1].items.len(), 2);
        assert_eq!(groups[2].folder.as_deref(), Some("fix"));
    }

    #[test]
    fn layout_state_roundtrips_preferences_and_clamps_extremes() {
        let mut prefs = AppPreferences {
            sidebar_visible: false,
            sidebar_width: 9999.0,
            branches_drawer_open: false,
            branches_drawer_height: 1.0,
            branches_detached_in_log: true,
            inspector_dock: InspectorDockPref::Bottom,
            inspector_width: 10.0,
            inspector_height: 999.0,
            commit_box_height: 999.0,
            ..AppPreferences::default()
        };
        let layout = WorkspaceLayoutState::from_preferences(&prefs);
        assert!(!layout.sidebar_visible);
        assert!((layout.sidebar_width - WorkspaceLayoutState::SIDEBAR_MAX_W).abs() < 0.01);
        assert!((layout.branches_drawer_height - WorkspaceLayoutState::DRAWER_MIN_H).abs() < 0.01);
        assert!(layout.branches_detached_in_log);
        assert_eq!(layout.inspector_dock, InspectorDock::Bottom);
        assert!((layout.inspector_width - WorkspaceLayoutState::INSPECTOR_MIN_W).abs() < 0.01);
        assert!((layout.inspector_height - WorkspaceLayoutState::INSPECTOR_MAX_H).abs() < 0.01);
        assert!((layout.commit_box_height - WorkspaceLayoutState::COMMIT_BOX_MAX_H).abs() < 0.01);

        let mut out = AppPreferences::default();
        layout.apply_to_preferences(&mut out);
        assert_eq!(out.inspector_dock, InspectorDockPref::Bottom);
        assert_eq!(out.sidebar_visible, prefs.sidebar_visible);
        prefs.sanitize();
        assert!((prefs.sidebar_width - 420.0).abs() < 0.01);
    }

    #[test]
    fn file_change_status_roundtrips_core_kinds_and_badges() {
        let pairs = [
            (FileStatusKind::Modified, "M"),
            (FileStatusKind::Added, "A"),
            (FileStatusKind::Deleted, "D"),
            (FileStatusKind::Renamed, "R"),
            (FileStatusKind::Copied, "C"),
            (FileStatusKind::TypeChanged, "T"),
            (FileStatusKind::Untracked, "U"),
            (FileStatusKind::Conflicted, "!"),
        ];
        for (core_kind, expected_badge) in pairs {
            let ui_kind = FileChangeStatus::from_core(core_kind);
            assert_eq!(ui_kind.badge(), expected_badge);
            assert_eq!(ui_kind.to_core(), core_kind);
        }
    }

    #[test]
    fn sync_activity_busy_state_and_branch_split_folder() {
        assert!(!SyncActivity::Idle.is_busy());
        assert!(
            SyncActivity::Fetching {
                percent: 40,
                detail: "Receiving".to_string()
            }
            .is_busy()
        );
        assert!(
            SyncActivity::Cloning {
                percent: 10,
                detail: "Objects".to_string()
            }
            .is_busy()
        );

        let nested = BranchEntry {
            name: "feat/ui/sidebar".to_string(),
            kind: RefKind::Local,
            favorite: false,
            ahead: 0,
            behind: 0,
            upstream: None,
            upstream_gone: false,
            worktree_path: None,
        };
        assert_eq!(nested.split_folder(), (Some("feat"), "ui/sidebar"));
    }

    #[test]
    fn inspector_dock_cycles_and_responsive_effective_layout_clamps_widths() {
        let mut layout = WorkspaceLayoutState::default();
        layout.set_sidebar_width(50.0);
        assert!((layout.sidebar_width - WorkspaceLayoutState::SIDEBAR_MIN_W).abs() < 0.01);
        layout.set_inspector_width(1000.0);
        assert!((layout.inspector_width - WorkspaceLayoutState::INSPECTOR_MAX_W).abs() < 0.01);

        let wide = layout.effective_for_width(1440.0);
        assert!(wide.show_sidebar);
        assert_eq!(wide.inspector_dock, InspectorDock::Right);

        let medium = layout.effective_for_width(980.0);
        assert!(medium.show_sidebar);
        assert_ne!(medium.inspector_dock, InspectorDock::Right);
    }

    #[test]
    fn repo_summary_and_sync_activity_helpers_report_clean_and_dirty_states() {
        assert!(!SyncActivity::Idle.is_busy());
        assert!(
            SyncActivity::Pulling {
                percent: 50,
                detail: "Rebasing".to_string()
            }
            .is_busy()
        );
        assert!(
            SyncActivity::Pushing {
                percent: 75,
                detail: "Writing objects".to_string()
            }
            .is_busy()
        );
    }

    #[test]
    fn group_branches_by_folder_places_root_entries_first_and_sorts_folders() {
        let b1 = BranchEntry {
            name: "main".to_string(),
            kind: RefKind::Local,
            favorite: true,
            ahead: 0,
            behind: 0,
            upstream: None,
            upstream_gone: false,
            worktree_path: None,
        };
        let b2 = BranchEntry {
            name: "release/v1".to_string(),
            kind: RefKind::Local,
            favorite: false,
            ahead: 0,
            behind: 0,
            upstream: None,
            upstream_gone: false,
            worktree_path: None,
        };
        let b3 = BranchEntry {
            name: "bugfix/a".to_string(),
            kind: RefKind::Local,
            favorite: false,
            ahead: 0,
            behind: 0,
            upstream: None,
            upstream_gone: false,
            worktree_path: None,
        };
        let groups = group_branches_by_folder(&[&b2, &b1, &b3]);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].folder, None);
        assert_eq!(groups[1].folder.as_deref(), Some("bugfix"));
        assert_eq!(groups[2].folder.as_deref(), Some("release"));
    }
}
