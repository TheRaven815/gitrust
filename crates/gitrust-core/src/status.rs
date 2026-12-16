//! Working tree status (`git status --porcelain=v2 -z`), dual-mode staging models
//! (Unified pure-UI selection vs Classic Staged/Unstaged tri-state tree), `.gitignore` editing,
//! and safe discard/stage/unstage commands.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::platform::{
    contains_nested_git, is_reparse_or_symlink_dir, resolve_nofollow_leaf,
    resolve_path_no_symlink_ancestors, strip_verbatim_prefix, validate_worktree_relative_path,
};
use crate::runtime::repo_write_lock;
use crate::worktree::{SyncCounts, resolve_git_dirs};

/// File change classification matching Git porcelain status badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileStatusKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted,
}

impl FileStatusKind {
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
}

/// Dual-mode commit tree staging UX.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StagingMode {
    /// Default modern mode: checkboxes live in UI state, rows never jump on toggle, atomic commit.
    #[default]
    Unified,
    /// Classic mode: directly mirrors Git's Staged (index) and Unstaged (working tree) sections.
    Classic,
}

/// Tri-state checkbox state for directories and partially-staged files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriCheckState {
    Unchecked,
    Partial,
    Checked,
}

impl TriCheckState {
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Unchecked => " ",
            Self::Partial => "−",
            Self::Checked => "✓",
        }
    }
}

/// Single file entry parsed from `git status --porcelain=v2 -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    pub path: String,
    pub orig_path: Option<String>,
    pub index_status: Option<FileStatusKind>,
    pub worktree_status: Option<FileStatusKind>,
    pub is_untracked: bool,
    pub is_conflicted: bool,
}

impl StatusEntry {
    /// Returns the most prominent status badge for Unified list/tree rendering.
    pub const fn primary_status(&self) -> FileStatusKind {
        if self.is_conflicted {
            return FileStatusKind::Conflicted;
        }
        if self.is_untracked {
            return FileStatusKind::Untracked;
        }
        if let Some(ws) = self.worktree_status {
            return ws;
        }
        if let Some(is) = self.index_status {
            return is;
        }
        FileStatusKind::Modified
    }

    pub const fn has_staged(&self) -> bool {
        self.index_status.is_some()
    }

    pub const fn has_unstaged(&self) -> bool {
        self.worktree_status.is_some() || self.is_untracked || self.is_conflicted
    }

    /// Classic-mode tri-state representing this file's Git index staging status.
    pub const fn classic_check_state(&self) -> TriCheckState {
        match (self.has_staged(), self.has_unstaged()) {
            (true, false) => TriCheckState::Checked,
            (true, true) => TriCheckState::Partial,
            (false, _) => TriCheckState::Unchecked,
        }
    }
}

/// Full parsed working tree + branch header snapshot.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorkingTreeStatus {
    pub branch: Option<String>,
    pub head_oid: Option<String>,
    pub upstream: Option<String>,
    pub counts: SyncCounts,
    pub is_detached: bool,
    pub is_unborn: bool,
    pub has_conflicts: bool,
    pub entries: Vec<StatusEntry>,
}

/// Hierarchical folder tree node for rendering changes in tree view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusTreeNode {
    Directory {
        name: String,
        full_path: String,
        check_state: TriCheckState,
        children: Vec<Self>,
    },
    File {
        name: String,
        entry_index: usize,
        check_state: TriCheckState,
    },
}

/// Pure-UI selection state for **Unified View** so checking/unchecking files or folders never
/// causes rows to jump between sections.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UnifiedSelection {
    selected: BTreeSet<String>,
}

impl UnifiedSelection {
    /// Initializes Unified selection with all non-conflicted changed files checked by default.
    pub fn select_all_from(entries: &[StatusEntry]) -> Self {
        let selected = entries
            .iter()
            .filter(|e| !e.is_conflicted)
            .map(|e| e.path.clone())
            .collect();
        Self { selected }
    }

    /// Synchronizes selection with a freshly refreshed status list: drops disappeared paths while
    /// preserving existing toggles and optionally auto-selecting newly appeared files.
    pub fn reconcile(&mut self, entries: &[StatusEntry], known_paths: &BTreeSet<String>) {
        let selectable_set: BTreeSet<&str> = entries
            .iter()
            .filter(|e| !e.is_conflicted)
            .map(|e| e.path.as_str())
            .collect();
        self.selected
            .retain(|p| selectable_set.contains(p.as_str()));
        for entry in entries {
            if !entry.is_conflicted && !known_paths.contains(&entry.path) {
                self.selected.insert(entry.path.clone());
            }
        }
    }

    pub fn is_selected(&self, path: &str) -> bool {
        self.selected.contains(path)
    }

    pub fn toggle_file(&mut self, path: &str) {
        if !self.selected.remove(path) {
            self.selected.insert(path.to_string());
        }
    }

    pub fn toggle_directory(&mut self, dir_prefix: &str, entries: &[StatusEntry]) {
        let prefix = if dir_prefix.ends_with('/') {
            dir_prefix.to_string()
        } else {
            format!("{dir_prefix}/")
        };
        let matching: Vec<&str> = entries
            .iter()
            .filter(|e| !e.is_conflicted && e.path.starts_with(&prefix))
            .map(|e| e.path.as_str())
            .collect();
        let all_selected =
            !matching.is_empty() && matching.iter().all(|p| self.selected.contains(*p));
        if all_selected {
            for p in matching {
                self.selected.remove(p);
            }
        } else {
            for p in matching {
                self.selected.insert(p.to_string());
            }
        }
    }

    pub fn selected_paths(&self) -> Vec<String> {
        self.selected.iter().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.selected.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }
}

/// Runs `git status --porcelain=v2 -z --branch --untracked-files=all` and parses the output.
pub fn read_working_tree_status(repo_root: &Path) -> CoreResult<WorkingTreeStatus> {
    let clean = strip_verbatim_prefix(repo_root);
    let out = GitCommand::in_repo(&clean)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
        ])
        .run_checked()?;
    Ok(parse_porcelain_v2_z(&out.stdout))
}

/// Lightweight tracked/untracked summary for inactive worktrees. Untracked folders count as one.
pub fn read_local_changes_count(repo: &Path) -> CoreResult<(usize, usize)> {
    let out = GitCommand::in_repo(repo)
        .read_only()
        .args([
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=normal",
            "--no-renames",
        ])
        .run_stdout_capped(2 * 1024 * 1024)?;
    if out.stdout_truncated {
        return Err(CoreError::invalid_input(
            "local status exceeds the summary size limit",
        ));
    }
    let mut changed = 0;
    let mut conflicts = 0;
    for record in out.stdout.split(|byte| *byte == 0) {
        if matches!(record.first(), Some(b'1' | b'u' | b'?')) {
            changed += 1;
        }
        if record.first() == Some(&b'u') {
            conflicts += 1;
        }
    }
    Ok((changed, conflicts))
}

/// Parses raw NUL-delimited bytes emitted by `git status --porcelain=v2 -z --branch`.
pub fn parse_porcelain_v2_z(raw: &[u8]) -> WorkingTreeStatus {
    let mut status = WorkingTreeStatus::default();
    let records: Vec<&[u8]> = raw.split(|&b| b == 0).collect();
    let mut i = 0;

    while i < records.len() {
        let rec = records[i];
        i += 1;
        if rec.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(rec);

        if let Some(rest) = text.strip_prefix("# ") {
            parse_branch_header(rest, &mut status);
            continue;
        }

        if let Some(rest) = text.strip_prefix("1 ") {
            // Ordinary changed entry: `1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>`
            let mut parts = rest.splitn(8, ' ');
            let xy = parts.next().unwrap_or("..");
            let path = parts.nth(6).unwrap_or("");
            if !path.is_empty() {
                let (index_status, worktree_status) = parse_xy(xy);
                status.entries.push(StatusEntry {
                    path: path.to_string(),
                    orig_path: None,
                    index_status,
                    worktree_status,
                    is_untracked: false,
                    is_conflicted: false,
                });
            }
            continue;
        }

        if let Some(rest) = text.strip_prefix("2 ") {
            // Renamed or copied entry: `2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>\0<origPath>\0`
            let mut parts = rest.splitn(9, ' ');
            let xy = parts.next().unwrap_or("..");
            let path = parts.nth(7).unwrap_or("");
            let orig_path = records
                .get(i)
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .filter(|s| !s.is_empty());
            if i < records.len() {
                i += 1;
            }
            if !path.is_empty() {
                let (mut index_status, worktree_status) = parse_xy(xy);
                if index_status.is_none() {
                    index_status = Some(FileStatusKind::Renamed);
                }
                status.entries.push(StatusEntry {
                    path: path.to_string(),
                    orig_path,
                    index_status,
                    worktree_status,
                    is_untracked: false,
                    is_conflicted: false,
                });
            }
            continue;
        }

        if let Some(rest) = text.strip_prefix("u ") {
            // Unmerged (conflicted) entry: `u <xy> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>`
            let mut parts = rest.splitn(10, ' ');
            let path = parts.nth(9).unwrap_or("");
            if !path.is_empty() {
                status.has_conflicts = true;
                status.entries.push(StatusEntry {
                    path: path.to_string(),
                    orig_path: None,
                    index_status: Some(FileStatusKind::Conflicted),
                    worktree_status: Some(FileStatusKind::Conflicted),
                    is_untracked: false,
                    is_conflicted: true,
                });
            }
            continue;
        }

        if let Some(path) = text.strip_prefix("? ")
            && !path.is_empty()
        {
            status.entries.push(StatusEntry {
                path: path.to_string(),
                orig_path: None,
                index_status: None,
                worktree_status: None,
                is_untracked: true,
                is_conflicted: false,
            });
        }
    }

    status.entries.sort_by(|a, b| a.path.cmp(&b.path));
    status
}

fn parse_branch_header(rest: &str, status: &mut WorkingTreeStatus) {
    if let Some(oid) = rest.strip_prefix("branch.oid ") {
        let trimmed = oid.trim();
        if trimmed == "(initial)" {
            status.is_unborn = true;
            status.head_oid = None;
        } else {
            status.head_oid = Some(trimmed.to_string());
        }
    } else if let Some(head) = rest.strip_prefix("branch.head ") {
        let trimmed = head.trim();
        if trimmed == "(detached)" {
            status.is_detached = true;
            status.branch = None;
        } else {
            status.is_detached = false;
            status.branch = Some(trimmed.to_string());
        }
    } else if let Some(up) = rest.strip_prefix("branch.upstream ") {
        let trimmed = up.trim();
        if !trimmed.is_empty() {
            status.upstream = Some(trimmed.to_string());
        }
    } else if let Some(ab) = rest.strip_prefix("branch.ab ") {
        let mut iter = ab.split_whitespace();
        let ahead = iter
            .next()
            .and_then(|s| s.strip_prefix('+'))
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let behind = iter
            .next()
            .and_then(|s| s.strip_prefix('-'))
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        status.counts = SyncCounts { ahead, behind };
    }
}

fn parse_xy(xy: &str) -> (Option<FileStatusKind>, Option<FileStatusKind>) {
    let mut chars = xy.chars();
    let x = chars.next().unwrap_or('.');
    let y = chars.next().unwrap_or('.');
    (map_porcelain_code(x), map_porcelain_code(y))
}

const fn map_porcelain_code(ch: char) -> Option<FileStatusKind> {
    match ch {
        'M' => Some(FileStatusKind::Modified),
        'T' => Some(FileStatusKind::TypeChanged),
        'A' => Some(FileStatusKind::Added),
        'D' => Some(FileStatusKind::Deleted),
        'R' => Some(FileStatusKind::Renamed),
        'C' => Some(FileStatusKind::Copied),
        'U' => Some(FileStatusKind::Conflicted),
        _ => None,
    }
}

/// Builds a sorted folder tree from `entries`, aggregating exact tri-state checkboxes for every
/// directory based on `file_check_state`.
pub fn build_status_tree<F>(entries: &[StatusEntry], file_check_state: F) -> Vec<StatusTreeNode>
where
    F: Fn(&StatusEntry) -> TriCheckState,
{
    #[derive(Default)]
    struct DirBuilder {
        dirs: BTreeMap<String, DirBuilder>,
        files: Vec<(String, usize, TriCheckState)>,
    }

    impl DirBuilder {
        fn build(self, prefix: &str) -> (Vec<StatusTreeNode>, TriCheckState) {
            let mut nodes = Vec::new();
            let mut saw_checked = false;
            let mut saw_unchecked = false;
            let mut saw_partial = false;

            for (dir_name, child) in self.dirs {
                let full_path = if prefix.is_empty() {
                    dir_name.clone()
                } else {
                    format!("{prefix}/{dir_name}")
                };
                let (children, state) = child.build(&full_path);
                record_state(
                    state,
                    &mut saw_checked,
                    &mut saw_unchecked,
                    &mut saw_partial,
                );
                nodes.push(StatusTreeNode::Directory {
                    name: dir_name,
                    full_path,
                    check_state: state,
                    children,
                });
            }

            let mut files = self.files;
            files.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, entry_index, state) in files {
                record_state(
                    state,
                    &mut saw_checked,
                    &mut saw_unchecked,
                    &mut saw_partial,
                );
                nodes.push(StatusTreeNode::File {
                    name,
                    entry_index,
                    check_state: state,
                });
            }

            let combined = combine_states(saw_checked, saw_unchecked, saw_partial);
            (nodes, combined)
        }
    }

    let mut root = DirBuilder::default();
    for (idx, entry) in entries.iter().enumerate() {
        let state = file_check_state(entry);
        let segments: Vec<&str> = entry.path.split('/').filter(|s| !s.is_empty()).collect();
        let Some((file_name, dirs)) = segments.split_last() else {
            continue;
        };
        let mut cursor = &mut root;
        for &dir in dirs {
            cursor = cursor.dirs.entry(dir.to_string()).or_default();
        }
        cursor.files.push(((*file_name).to_string(), idx, state));
    }

    root.build("").0
}

/// Compacts single-child directory chains (`a` -> `b` -> `c`) into combined nodes (`a/b/c`).
pub fn compact_status_tree(nodes: Vec<StatusTreeNode>) -> Vec<StatusTreeNode> {
    nodes
        .into_iter()
        .map(|node| match node {
            StatusTreeNode::File { .. } => node,
            StatusTreeNode::Directory {
                mut name,
                mut full_path,
                mut check_state,
                mut children,
            } => {
                children = compact_status_tree(children);
                while children.len() == 1
                    && matches!(children.first(), Some(StatusTreeNode::Directory { .. }))
                {
                    if let Some(StatusTreeNode::Directory {
                        name: child_name,
                        full_path: child_full,
                        check_state: child_state,
                        children: grand_children,
                    }) = children.pop()
                    {
                        name.push('/');
                        name.push_str(&child_name);
                        full_path = child_full;
                        check_state = child_state;
                        children = grand_children;
                    }
                }
                StatusTreeNode::Directory {
                    name,
                    full_path,
                    check_state,
                    children,
                }
            }
        })
        .collect()
}

/// Builds a compacted hierarchical status tree over a filtered subset of `(original_index, &StatusEntry)`
/// pairs (used for Classic mode separate Staged / Unstaged sections while preserving original indices).
pub fn build_filtered_compacted_status_tree<F>(
    indexed_entries: &[(usize, &StatusEntry)],
    file_check_state: F,
) -> Vec<StatusTreeNode>
where
    F: Fn(&StatusEntry) -> TriCheckState,
{
    #[derive(Default)]
    struct DirBuilder {
        dirs: BTreeMap<String, DirBuilder>,
        files: Vec<(String, usize, TriCheckState)>,
    }

    impl DirBuilder {
        fn build(self, prefix: &str) -> (Vec<StatusTreeNode>, TriCheckState) {
            let mut nodes = Vec::new();
            let mut saw_checked = false;
            let mut saw_unchecked = false;
            let mut saw_partial = false;

            for (dir_name, child) in self.dirs {
                let full_path = if prefix.is_empty() {
                    dir_name.clone()
                } else {
                    format!("{prefix}/{dir_name}")
                };
                let (children, state) = child.build(&full_path);
                record_state(
                    state,
                    &mut saw_checked,
                    &mut saw_unchecked,
                    &mut saw_partial,
                );
                nodes.push(StatusTreeNode::Directory {
                    name: dir_name,
                    full_path,
                    check_state: state,
                    children,
                });
            }

            let mut files = self.files;
            files.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, entry_index, state) in files {
                record_state(
                    state,
                    &mut saw_checked,
                    &mut saw_unchecked,
                    &mut saw_partial,
                );
                nodes.push(StatusTreeNode::File {
                    name,
                    entry_index,
                    check_state: state,
                });
            }

            let combined = combine_states(saw_checked, saw_unchecked, saw_partial);
            (nodes, combined)
        }
    }

    let mut root = DirBuilder::default();
    for &(orig_idx, entry) in indexed_entries {
        let state = file_check_state(entry);
        let segments: Vec<&str> = entry.path.split('/').filter(|s| !s.is_empty()).collect();
        let Some((file_name, dirs)) = segments.split_last() else {
            continue;
        };
        let mut cursor = &mut root;
        for &dir in dirs {
            cursor = cursor.dirs.entry(dir.to_string()).or_default();
        }
        cursor
            .files
            .push(((*file_name).to_string(), orig_idx, state));
    }

    compact_status_tree(root.build("").0)
}

const fn record_state(
    state: TriCheckState,
    saw_checked: &mut bool,
    saw_unchecked: &mut bool,
    saw_partial: &mut bool,
) {
    match state {
        TriCheckState::Checked => *saw_checked = true,
        TriCheckState::Unchecked => *saw_unchecked = true,
        TriCheckState::Partial => *saw_partial = true,
    }
}

const fn combine_states(
    saw_checked: bool,
    saw_unchecked: bool,
    saw_partial: bool,
) -> TriCheckState {
    if saw_partial || (saw_checked && saw_unchecked) {
        TriCheckState::Partial
    } else if saw_checked {
        TriCheckState::Checked
    } else {
        TriCheckState::Unchecked
    }
}

/// Encodes relative paths as a NUL-separated byte buffer for `--pathspec-from-file=- --pathspec-file-nul`.
pub(crate) fn encode_nul_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<u8> {
    let mut buf = Vec::new();
    for path in paths {
        buf.extend_from_slice(path.as_bytes());
        buf.push(0);
    }
    buf
}

fn repo_has_head(worktree_root: &Path, git_dir: &Path) -> CoreResult<bool> {
    Ok(GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?
        .success())
}

/// Maps staged renamed new paths -> their original `HEAD` paths so unstaging a rename also
/// unstages the paired deletion of `orig_path`.
fn collect_staged_rename_orig_paths(
    worktree_root: &Path,
    git_dir: &Path,
) -> CoreResult<BTreeMap<String, String>> {
    let out = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args([
            "diff",
            "--cached",
            "--name-status",
            "-z",
            "-M",
            "--diff-filter=R",
        ])
        .output()?;
    if !out.success() || out.stdout.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut map = BTreeMap::new();
    let mut tokens = out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty());
    while let Some(status_tok) = tokens.next() {
        if !status_tok.starts_with(b"R") {
            continue;
        }
        let Some(old_bytes) = tokens.next() else {
            break;
        };
        let Some(new_bytes) = tokens.next() else {
            break;
        };
        let old_path = String::from_utf8_lossy(old_bytes).into_owned();
        let new_path = String::from_utf8_lossy(new_bytes).into_owned();
        map.insert(new_path, old_path);
    }
    Ok(map)
}

/// Checks via a single stdin-driven `git cat-file --batch-check` which `paths` exist in `HEAD`.
fn paths_existing_in_head(
    worktree_root: &Path,
    git_dir: &Path,
    paths: &[String],
) -> CoreResult<BTreeSet<String>> {
    let mut batch_paths = Vec::with_capacity(paths.len());
    let mut stdin_buf = Vec::new();
    for path in paths {
        if path.contains('\n') || path.contains('\r') {
            continue;
        }
        batch_paths.push(path);
        stdin_buf.extend_from_slice(b"HEAD:");
        stdin_buf.extend_from_slice(path.as_bytes());
        stdin_buf.push(b'\n');
    }

    let mut present = BTreeSet::new();
    if batch_paths.is_empty() {
        return Ok(present);
    }

    let out = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args(["cat-file", "--batch-check=%(objecttype)"])
        .stdin_bytes(stdin_buf)
        .run_checked()?;

    let text = out.stdout_lossy();
    for (path, line) in batch_paths.into_iter().zip(text.lines()) {
        if !line.trim().ends_with("missing") {
            present.insert(path.clone());
        }
    }
    Ok(present)
}

fn remove_worktree_path_safely(worktree_root: &Path, rel: &str) -> CoreResult<()> {
    let full = resolve_path_no_symlink_ancestors(worktree_root, rel)?;
    let Ok(meta) = std::fs::symlink_metadata(&full) else {
        return Ok(());
    };
    if is_reparse_or_symlink_dir(&full) {
        // Unlink the directory symlink/junction itself without recursing into its target.
        #[cfg(windows)]
        {
            std::fs::remove_dir(&full)
                .map_err(|e| CoreError::io(format!("removing untracked symlink {rel}"), e))?;
        }
        #[cfg(not(windows))]
        {
            std::fs::remove_file(&full)
                .map_err(|e| CoreError::io(format!("removing untracked symlink {rel}"), e))?;
        }
    } else if meta.file_type().is_symlink() {
        std::fs::remove_file(&full)
            .map_err(|e| CoreError::io(format!("removing untracked symlink {rel}"), e))?;
    } else if meta.is_dir() {
        if contains_nested_git(&full) {
            return Err(CoreError::invalid_input(format!(
                "refusing to delete untracked directory `{rel}` because it contains a nested `.git` repository"
            )));
        }
        std::fs::remove_dir_all(&full)
            .map_err(|e| CoreError::io(format!("removing untracked dir {rel}"), e))?;
    } else if meta.is_file() {
        std::fs::remove_file(&full)
            .map_err(|e| CoreError::io(format!("removing untracked file {rel}"), e))?;
    }
    Ok(())
}

/// Stages one or more paths into the Git index (`git add --all --pathspec-from-file=-`).
pub fn stage_paths(repo_root: &Path, paths: &[String]) -> CoreResult<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let stdin_paths = encode_nul_paths(paths.iter().map(String::as_str));
    GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .args([
            "--literal-pathspecs",
            "add",
            "--all",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ])
        .stdin_bytes(stdin_paths)
        .run_checked()?;
    Ok(())
}

/// Unstages one or more paths from the Git index (handles unborn `HEAD` safely via `git rm --cached`
/// and automatically includes paired `orig_path` entries for staged renames).
pub fn unstage_paths(repo_root: &Path, paths: &[String]) -> CoreResult<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let has_head = repo_has_head(&dirs.worktree_root, &dirs.git_dir)?;

    let mut expanded: BTreeSet<String> = paths.iter().cloned().collect();
    if has_head {
        let renames = collect_staged_rename_orig_paths(&dirs.worktree_root, &dirs.git_dir)?;
        for path in paths {
            if let Some(orig_path) = renames.get(path) {
                expanded.insert(orig_path.clone());
            }
        }
    }

    let stdin_paths = encode_nul_paths(expanded.iter().map(String::as_str));
    if has_head {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args([
                "--literal-pathspecs",
                "reset",
                "-q",
                "HEAD",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ])
            .stdin_bytes(stdin_paths)
            .run_checked()?;
    } else {
        GitCommand::in_repo(&dirs.worktree_root)
            .anchored_git_dir(&dirs.git_dir)
            .args([
                "--literal-pathspecs",
                "rm",
                "--cached",
                "-q",
                "--ignore-unmatch",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ])
            .stdin_bytes(stdin_paths)
            .run_checked()?;
    }
    Ok(())
}

/// Discards working-tree and staged changes for the given paths.
///
/// Files present in `HEAD` (including staged modifications, staged deletions, and rename sources)
/// are restored in both index and worktree via `git restore --source=HEAD --staged --worktree`;
/// newly staged files absent from `HEAD` are removed from the index and working tree; untracked
/// files are deleted from disk only when `remove_untracked` is `true`.
pub fn discard_paths(
    repo_root: &Path,
    entries: &[StatusEntry],
    remove_untracked: bool,
) -> CoreResult<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let has_head = repo_has_head(&dirs.worktree_root, &dirs.git_dir)?;

    let mut tracked_candidates = BTreeSet::new();
    let mut fallback_not_in_head = BTreeSet::new();
    let mut untracked_paths = Vec::new();

    for entry in entries {
        if entry.is_untracked {
            untracked_paths.push(entry.path.clone());
        } else {
            tracked_candidates.insert(entry.path.clone());
            if entry.index_status == Some(FileStatusKind::Added) {
                fallback_not_in_head.insert(entry.path.clone());
            }
            if let Some(orig) = &entry.orig_path {
                tracked_candidates.insert(orig.clone());
            }
        }
    }

    if !tracked_candidates.is_empty() {
        let candidate_vec: Vec<String> = tracked_candidates.into_iter().collect();
        let in_head = if has_head {
            paths_existing_in_head(&dirs.worktree_root, &dirs.git_dir, &candidate_vec)?
        } else {
            BTreeSet::new()
        };

        let mut restore_from_head = Vec::new();
        let mut staged_only_paths = Vec::new();

        for path in candidate_vec {
            let exists_in_head = if !has_head {
                false
            } else if path.contains('\n') || path.contains('\r') {
                !fallback_not_in_head.contains(&path)
            } else {
                in_head.contains(&path)
            };

            if exists_in_head {
                restore_from_head.push(path);
            } else {
                staged_only_paths.push(path);
            }
        }

        if !restore_from_head.is_empty() {
            let stdin_paths = encode_nul_paths(restore_from_head.iter().map(String::as_str));
            GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .args([
                    "--literal-pathspecs",
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ])
                .stdin_bytes(stdin_paths)
                .run_checked()?;
        }

        if !staged_only_paths.is_empty() {
            let stdin_paths = encode_nul_paths(staged_only_paths.iter().map(String::as_str));
            GitCommand::in_repo(&dirs.worktree_root)
                .anchored_git_dir(&dirs.git_dir)
                .args([
                    "--literal-pathspecs",
                    "rm",
                    "--cached",
                    "-f",
                    "-q",
                    "--ignore-unmatch",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ])
                .stdin_bytes(stdin_paths)
                .run_checked()?;
            for rel in &staged_only_paths {
                remove_worktree_path_safely(&dirs.worktree_root, rel)?;
            }
        }
    }

    if remove_untracked {
        for rel in untracked_paths {
            remove_worktree_path_safely(&dirs.worktree_root, &rel)?;
        }
    }

    Ok(())
}

/// Appends a file path or extension pattern (`*.ext`) to `<repo_root>/.gitignore` without
/// duplicating existing rules, returning the exact pattern written.
pub fn add_to_gitignore(
    repo_root: &Path,
    relative_path: &str,
    by_extension: bool,
) -> CoreResult<String> {
    let dirs = resolve_git_dirs(repo_root)?;
    let lock = repo_write_lock(&dirs.common_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let normalized = relative_path.replace('\\', "/");
    if normalized.is_empty()
        || normalized.trim().is_empty()
        || normalized.contains('\n')
        || normalized.contains('\r')
    {
        return Err(CoreError::invalid_input(
            "path for .gitignore is empty or contains newlines",
        ));
    }
    let _ = validate_worktree_relative_path(&normalized)?;

    let pattern = if by_extension {
        let ext = Path::new(&normalized)
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::invalid_input(format!("`{normalized}` has no file extension"))
            })?;
        format!("*.{}", escape_gitignore_glob_chars(ext))
    } else {
        let escaped = escape_gitignore_pattern(&normalized);
        if normalized.contains('/') {
            escaped
        } else {
            format!("/{escaped}")
        }
    };

    let gitignore_path = resolve_nofollow_leaf(&dirs.worktree_root, ".gitignore")?;
    let mut existing = if gitignore_path.is_file() {
        std::fs::read_to_string(&gitignore_path)
            .map_err(|e| CoreError::io("reading .gitignore", e))?
    } else {
        String::new()
    };

    if existing.lines().any(|line| line == pattern) {
        return Ok(pattern);
    }

    let newline = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if !existing.is_empty() && !existing.ends_with('\n') {
        existing.push_str(newline);
    }
    existing.push_str(&pattern);
    existing.push_str(newline);

    std::fs::write(&gitignore_path, existing)
        .map_err(|e| CoreError::io("writing .gitignore", e))?;
    Ok(pattern)
}

fn escape_gitignore_glob_chars(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '*' | '?' | '[' | ']') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn escape_gitignore_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    let mut chars = raw.chars().peekable();
    if let Some(&first) = chars.peek()
        && matches!(first, '#' | '!')
    {
        out.push('\\');
    }
    while let Some(ch) = chars.next() {
        if matches!(ch, '\\' | '*' | '?' | '[' | ']') || (ch == ' ' && chars.peek().is_none()) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_repo(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gitrust_status_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).expect("create src");

        GitCommand::in_repo(&dir)
            .args(["init", "-b", "main"])
            .run_checked()
            .expect("init");
        GitCommand::in_repo(&dir)
            .args(["config", "user.email", "test@gitrust.dev"])
            .run_checked()
            .expect("email");
        GitCommand::in_repo(&dir)
            .args(["config", "user.name", "GitRust Test"])
            .run_checked()
            .expect("name");
        std::fs::write(dir.join("src").join("lib.rs"), "pub fn a() {}\n").expect("write lib");
        std::fs::write(dir.join("src").join("main.rs"), "fn main() {}\n").expect("write main");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "initial"])
            .run_checked()
            .expect("commit");
        dir
    }

    #[test]
    fn parses_status_builds_tri_state_tree_and_manages_gitignore() {
        let repo = create_test_repo("tree");

        // Modify src/lib.rs and stage it; modify src/main.rs unstaged; add untracked temp.log
        std::fs::write(repo.join("src").join("lib.rs"), "pub fn a() -> i32 { 1 }\n").expect("mod");
        stage_paths(&repo, &["src/lib.rs".to_string()]).expect("stage lib.rs");
        std::fs::write(
            repo.join("src").join("main.rs"),
            "fn main() { println!(\"hi\"); }\n",
        )
        .expect("mod main");
        std::fs::write(repo.join("debug.log"), "trace\n").expect("write log");

        let status = read_working_tree_status(&repo).expect("read status");
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.entries.len(), 3);

        // Build Classic tri-state tree: `src` has one staged (`lib.rs`) + one unstaged (`main.rs`) -> Partial!
        let tree = build_status_tree(&status.entries, StatusEntry::classic_check_state);
        let src_node = tree
            .iter()
            .find(|n| matches!(n, StatusTreeNode::Directory { name, .. } if name == "src"))
            .expect("src directory node");
        assert!(matches!(
            src_node,
            StatusTreeNode::Directory {
                check_state: TriCheckState::Partial,
                ..
            }
        ));

        // Add `*.log` to .gitignore -> debug.log disappears from untracked list
        let pattern = add_to_gitignore(&repo, "debug.log", true).expect("gitignore");
        assert_eq!(pattern, "*.log");
        let after_ignore = read_working_tree_status(&repo).expect("status after ignore");
        assert!(after_ignore.entries.iter().all(|e| e.path != "debug.log"));

        // Discard unstaged modification to src/main.rs
        let main_entry = after_ignore
            .entries
            .iter()
            .find(|e| e.path == "src/main.rs")
            .cloned()
            .expect("main.rs entry");
        discard_paths(&repo, &[main_entry], false).expect("discard main.rs");
        let after_discard = read_working_tree_status(&repo).expect("status after discard");
        assert!(
            after_discard
                .entries
                .iter()
                .all(|e| e.path != "src/main.rs")
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn unified_selection_toggles_without_jumping() {
        let entries = vec![
            StatusEntry {
                path: "src/a.rs".into(),
                orig_path: None,
                index_status: None,
                worktree_status: Some(FileStatusKind::Modified),
                is_untracked: false,
                is_conflicted: false,
            },
            StatusEntry {
                path: "src/b.rs".into(),
                orig_path: None,
                index_status: None,
                worktree_status: None,
                is_untracked: true,
                is_conflicted: false,
            },
        ];

        let mut sel = UnifiedSelection::select_all_from(&entries);
        assert_eq!(sel.len(), 2);
        sel.toggle_file("src/a.rs");
        assert!(!sel.is_selected("src/a.rs"));
        assert!(sel.is_selected("src/b.rs"));

        sel.toggle_directory("src", &entries);
        assert_eq!(sel.len(), 2);
        sel.toggle_directory("src", &entries);
        assert!(sel.is_empty());

        // Reconcile must drop any previously selected file that becomes conflicted.
        let mut sel2 = UnifiedSelection::select_all_from(&entries);
        assert!(sel2.is_selected("src/a.rs"));
        let mut conflicted_entries = entries.clone();
        conflicted_entries[0].is_conflicted = true;
        let known: BTreeSet<String> = entries.iter().map(|e| e.path.clone()).collect();
        sel2.reconcile(&conflicted_entries, &known);
        assert!(!sel2.is_selected("src/a.rs"));
        assert!(sel2.is_selected("src/b.rs"));
    }

    #[test]
    fn add_to_gitignore_anchors_root_files_and_preserves_trailing_space() {
        let repo = create_test_repo("gitignore_root_anchor");
        let p_root = add_to_gitignore(&repo, "secret.env", false).expect("root file");
        assert_eq!(p_root, "/secret.env");

        let p_nested = add_to_gitignore(&repo, "src/local.env", false).expect("nested file");
        assert_eq!(p_nested, "src/local.env");

        let p_trailing = add_to_gitignore(&repo, "notes ", false).expect("trailing space");
        assert_eq!(p_trailing, r"/notes\ ");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn discard_and_unstage_handle_staged_deletes_adds_renames_and_large_batches() {
        let repo = create_test_repo("discard_unstage_edge");

        // 1. Staged deletion + staged modification + staged addition must all discard cleanly.
        GitCommand::in_repo(&repo)
            .args(["rm", "src/lib.rs"])
            .run_checked()
            .expect("git rm lib.rs");
        std::fs::write(
            repo.join("src").join("main.rs"),
            "fn main() { /* staged */ }\n",
        )
        .expect("edit main");
        std::fs::write(repo.join("staged_new.txt"), "brand new staged\n").expect("write new");
        stage_paths(
            &repo,
            &["src/main.rs".to_string(), "staged_new.txt".to_string()],
        )
        .expect("stage main and new");

        let status = read_working_tree_status(&repo).expect("status before discard");
        assert_eq!(status.entries.len(), 3);
        discard_paths(&repo, &status.entries, false).expect("discard staged changes");

        let after_discard = read_working_tree_status(&repo).expect("status after discard");
        assert!(
            after_discard.entries.is_empty(),
            "expected clean working tree, got {:?}",
            after_discard.entries
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("src").join("lib.rs"))
                .expect("lib restored")
                .replace("\r\n", "\n"),
            "pub fn a() {}\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("src").join("main.rs"))
                .expect("main restored")
                .replace("\r\n", "\n"),
            "fn main() {}\n"
        );
        assert!(!repo.join("staged_new.txt").exists());

        // 2. Unstaging a staged rename by its new path must also unstage `orig_path`.
        GitCommand::in_repo(&repo)
            .args(["mv", "src/lib.rs", "src/renamed_lib.rs"])
            .run_checked()
            .expect("git mv");
        unstage_paths(&repo, &["src/renamed_lib.rs".to_string()]).expect("unstage rename");
        let after_unstage = read_working_tree_status(&repo).expect("status after unstage");
        assert!(
            after_unstage.entries.iter().all(|e| !e.has_staged()),
            "rename unstage left staged entries: {:?}",
            after_unstage.entries
        );

        // Re-stage rename and discard it -> restores src/lib.rs and removes src/renamed_lib.rs.
        stage_paths(
            &repo,
            &["src/lib.rs".to_string(), "src/renamed_lib.rs".to_string()],
        )
        .expect("restage rename");
        let rename_status = read_working_tree_status(&repo).expect("rename status");
        discard_paths(&repo, &rename_status.entries, false).expect("discard rename");
        assert!(
            read_working_tree_status(&repo)
                .expect("post rename discard")
                .entries
                .is_empty()
        );
        assert!(repo.join("src").join("lib.rs").is_file());
        assert!(!repo.join("src").join("renamed_lib.rs").exists());

        // 3. Large batch (>40 KiB of pathspecs, exceeding Windows' 32 KiB command-line limit).
        let bulk_dir = repo.join("very_long_directory_segment_for_windows_cmdline_limit_test");
        std::fs::create_dir_all(&bulk_dir).expect("mkdir bulk");
        let mut many_paths = Vec::with_capacity(650);
        for i in 0..650 {
            let rel = format!(
                "very_long_directory_segment_for_windows_cmdline_limit_test/file_entry_{i:04}.txt"
            );
            std::fs::write(repo.join(&rel), format!("content {i}\n")).expect("write bulk file");
            many_paths.push(rel);
        }
        assert!(
            many_paths.iter().map(String::len).sum::<usize>() > 40_000,
            "test pathspecs must exceed 32 KiB"
        );
        stage_paths(&repo, &many_paths).expect("stage 650 files via pathspec-from-file");
        unstage_paths(&repo, &many_paths).expect("unstage 650 files via pathspec-from-file");
        stage_paths(&repo, &many_paths).expect("restage 650 files");
        let bulk_status = read_working_tree_status(&repo).expect("bulk status");
        discard_paths(&repo, &bulk_status.entries, true).expect("discard 650 files");
        assert!(
            read_working_tree_status(&repo)
                .expect("clean after bulk")
                .entries
                .is_empty()
        );

        let _ = std::fs::remove_dir_all(&repo);
    }
}
