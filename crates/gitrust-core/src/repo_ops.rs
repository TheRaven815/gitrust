//! Repository lifecycle management, cloning with live progress, folder drag-and-drop import,
//! nested repository discovery, and missing/moved path health & repair.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::error::{CoreError, CoreResult};
use crate::git_cli::{CancellationToken, GitCommand, GitProgress};
use crate::platform::{is_reparse_or_symlink_dir, normalize_prefix_key, strip_verbatim_prefix};
use crate::registry::{RegistryHandle, RepoGroup, WorktreeRecord};
use crate::remote_sync::{FetchSummary, fetch_remote};
use crate::worktree::{
    ResolvedGitDirs, WorktreeId, resolve_git_dirs_fast, resolve_git_dirs_via_git,
};

/// Directories skipped during nested repository scans to avoid slow or redundant traversals.
const IGNORED_SCAN_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".cargo",
    "vendor",
    "bower_components",
    "out",
    "bin",
    "obj",
    "coverage",
    "Pods",
    "DerivedData",
    "CMakeFiles",
    "site-packages",
    "__pypackages__",
    "dist-newstyle",
    "bazel-out",
    "_build",
];

/// Health status of a registered repository/worktree on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoHealth {
    /// Directory exists and resolves cleanly to a Git repository/worktree.
    Healthy(ResolvedGitDirs),
    /// Directory no longer exists at the recorded path (deleted or moved).
    MissingOnDisk,
    /// Directory exists, but is no longer a valid Git repository.
    NotAGitRepo,
    /// Inactive WSL paths are verified only when explicitly opened.
    DeferredWsl,
}

/// Options for cloning a remote repository via `git clone --progress`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneOptions {
    pub url: String,
    pub destination: PathBuf,
    pub branch: Option<String>,
    pub shallow_depth: Option<u32>,
}

/// A repository discovered while scanning a non-Git parent directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredRepo {
    pub root: PathBuf,
    pub common_dir: PathBuf,
    pub display_name: String,
    pub relative_path: PathBuf,
}

/// Summary of importing one or more OS-dropped folders (single repo, multi-repo, or parent
/// folder containing nested repositories).
#[derive(Debug, Clone, Default)]
pub struct DropImportReport {
    pub registered: Vec<WorktreeRecord>,
    pub created_groups: Vec<RepoGroup>,
    pub skipped_paths: Vec<(PathBuf, String)>,
}

/// Validates that `path` resides inside a valid Git repository using `git rev-parse --show-toplevel`
/// and resolves its root, `git_dir`, and `common_dir`.
pub fn validate_local_repo(path: &Path) -> CoreResult<ResolvedGitDirs> {
    let clean = strip_verbatim_prefix(path);
    if !clean.exists() {
        return Err(CoreError::PathNotFound { path: clean });
    }
    resolve_git_dirs_via_git(&clean)
}

/// Validates and registers an existing local Git repository in SQLite.
pub fn add_local_repo(registry: &RegistryHandle, path: &Path) -> CoreResult<WorktreeRecord> {
    let resolved = validate_local_repo(path)?;
    let display_name = default_repo_display_name(&resolved.worktree_root);
    registry.register_worktree(
        &resolved.worktree_root,
        Some(resolved.common_dir),
        &display_name,
    )
}

/// Initializes a new local Git repository (`git init`) with an optional default branch name
/// (defaults to `"main"`) and optionally creates an empty initial commit.
pub fn init_repository(
    path: &Path,
    default_branch: Option<&str>,
    create_initial_commit: bool,
) -> CoreResult<ResolvedGitDirs> {
    let clean = strip_verbatim_prefix(path);
    std::fs::create_dir_all(&clean)
        .map_err(|e| CoreError::io("creating directory for git init", e))?;

    let branch = default_branch
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("main");

    let init_res = GitCommand::in_repo(&clean)
        .args(["init", "-b", branch])
        .run_checked();
    if init_res.is_err() {
        // Fallback for older git configs where `-b` is rejected
        GitCommand::in_repo(&clean).arg("init").run_checked()?;
        let _ = GitCommand::in_repo(&clean)
            .args(["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")])
            .run_checked();
    }

    if create_initial_commit {
        GitCommand::in_repo(&clean)
            .args(["commit", "--allow-empty", "-m", "chore: initial commit"])
            .run_checked()?;
    }

    resolve_git_dirs_via_git(&clean)
}

/// Lists remote branch names available at `url` via `git ls-remote --heads` so the Clone UI
/// can offer target branch selection before cloning.
pub fn list_remote_branches(url: &str) -> CoreResult<Vec<String>> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Err(CoreError::invalid_input(
            "repository URL cannot be empty or start with '-'",
        ));
    }
    let stdout = GitCommand::new(None)
        .network_timeouts()
        .args(["ls-remote", "--heads", "--", trimmed])
        .run_stdout_string()?;

    let mut branches = Vec::new();
    for line in stdout.lines() {
        if let Some((_, ref_name)) = line.split_once('\t')
            && let Some(branch) = ref_name.trim().strip_prefix("refs/heads/")
        {
            branches.push(branch.to_string());
        }
    }
    branches.sort();
    Ok(branches)
}

/// Clones a repository from `opts.url` into `opts.destination` with live `--progress` streaming,
/// optional branch selection, and cooperative cancellation.
pub fn clone_repository<F>(
    opts: &CloneOptions,
    cancel: Option<&CancellationToken>,
    on_progress: F,
) -> CoreResult<ResolvedGitDirs>
where
    F: Fn(GitProgress) + Send + 'static,
{
    let url = opts.url.trim();
    if url.is_empty() || url.starts_with('-') {
        return Err(CoreError::invalid_input(
            "clone URL cannot be empty or start with '-'",
        ));
    }

    let dest = strip_verbatim_prefix(&opts.destination);
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| CoreError::io("creating clone parent directory", e))?;
    }

    let mut cmd = GitCommand::new(None)
        .network_timeouts()
        .args(["clone", "--progress"]);
    if let Some(branch) = opts
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if branch.starts_with('-') {
            return Err(CoreError::invalid_input(
                "clone branch cannot start with '-'",
            ));
        }
        cmd = cmd.args(["--branch", branch]);
    }
    if let Some(depth) = opts.shallow_depth.filter(|&d| d > 0) {
        cmd = cmd.args(["--depth", &depth.to_string()]);
    }
    cmd = cmd.arg("--").arg(url).arg(&dest);

    cmd.run_with_progress(cancel, on_progress)?;
    resolve_git_dirs_via_git(&dest)
}

/// Scans `root_dir` up to `max_depth` levels deep for nested Git repositories while skipping
/// symlinks/NTFS directory junctions and common build/dependency folders.
pub fn discover_nested_repos(root_dir: &Path, max_depth: usize) -> CoreResult<Vec<DiscoveredRepo>> {
    let clean_root = strip_verbatim_prefix(root_dir);
    if !clean_root.is_dir() {
        return Err(CoreError::PathNotFound { path: clean_root });
    }

    let mut found = Vec::new();
    let mut seen_keys = BTreeSet::new();
    scan_dir_recursive(
        &clean_root,
        &clean_root,
        0,
        max_depth.max(1),
        &mut seen_keys,
        &mut found,
    );
    found.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(found)
}

fn scan_dir_recursive(
    base_root: &Path,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    seen_keys: &mut BTreeSet<String>,
    out: &mut Vec<DiscoveredRepo>,
) {
    if depth > max_depth || is_reparse_or_symlink_dir(dir) {
        return;
    }

    // Check if `dir` itself is a Git repo root (has `.git` dir or `.git` worktree pointer file).
    let dot_git = dir.join(".git");
    if depth > 0 && dot_git.exists() {
        if let Ok(resolved) = resolve_git_dirs_fast(dir) {
            let key = normalize_prefix_key(&resolved.worktree_root);
            if seen_keys.insert(key) {
                let rel = resolved
                    .worktree_root
                    .strip_prefix(base_root)
                    .unwrap_or(&resolved.worktree_root)
                    .to_path_buf();
                let display_name = default_repo_display_name(&resolved.worktree_root);
                out.push(DiscoveredRepo {
                    root: resolved.worktree_root,
                    common_dir: resolved.common_dir,
                    display_name,
                    relative_path: rel,
                });
            }
        }
        // Do not descend into sub-repos inside an already detected repo root unless desired later.
        return;
    }

    if depth == max_depth {
        return;
    }

    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || is_reparse_or_symlink_dir(&path) {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if IGNORED_SCAN_DIRS
            .iter()
            .any(|ignored| name_str.eq_ignore_ascii_case(ignored))
        {
            continue;
        }
        scan_dir_recursive(base_root, &path, depth + 1, max_depth, seen_keys, out);
    }
}

/// Imports one or more folders dropped from Explorer/Finder into the registry.
///
/// - If a dropped folder is itself a valid Git repository, it is registered directly.
/// - If a dropped folder is NOT a Git repository, nested repositories inside it are discovered
///   and imported together into a new [`RepoGroup`] named after the parent folder.
pub fn import_dropped_paths(
    registry: &RegistryHandle,
    paths: &[PathBuf],
) -> CoreResult<DropImportReport> {
    let mut report = DropImportReport::default();

    for raw in paths {
        let clean = strip_verbatim_prefix(raw);
        let dir = if clean.is_file() {
            clean.parent().map_or(clean.clone(), Path::to_path_buf)
        } else {
            clean
        };

        if !dir.is_dir() {
            report
                .skipped_paths
                .push((dir, "folder does not exist".to_string()));
            continue;
        }

        // First check if the dropped folder itself is a Git repo.
        if let Ok(resolved) = validate_local_repo(&dir) {
            let name = default_repo_display_name(&resolved.worktree_root);
            match registry.register_worktree(
                &resolved.worktree_root,
                Some(resolved.common_dir),
                &name,
            ) {
                Ok(rec) => report.registered.push(rec),
                Err(err) => report.skipped_paths.push((dir, err.to_string())),
            }
            continue;
        }

        // Non-Git parent folder: discover nested repos and create a group for 1-click import.
        let discovered = discover_nested_repos(&dir, 4)?;
        if discovered.is_empty() {
            report
                .skipped_paths
                .push((dir, "no Git repositories found inside folder".to_string()));
            continue;
        }

        let group_name = default_repo_display_name(&dir);
        let group = registry.create_group(&group_name)?;
        for repo in discovered {
            let rec = registry.register_worktree(
                &repo.root,
                Some(repo.common_dir),
                &repo.display_name,
            )?;
            registry.add_worktree_to_group(group.id, rec.id)?;
            report.registered.push(rec);
        }
        report.created_groups.push(group);
    }

    Ok(report)
}

/// Checks whether a registered worktree path still exists and points to a valid Git repository.
pub fn check_repo_health(record: &WorktreeRecord) -> RepoHealth {
    if !record.path.exists() {
        return RepoHealth::MissingOnDisk;
    }
    match resolve_git_dirs_fast(&record.path).or_else(|_| resolve_git_dirs_via_git(&record.path)) {
        Ok(dirs) => RepoHealth::Healthy(dirs),
        Err(CoreError::PathNotFound { .. }) => RepoHealth::MissingOnDisk,
        Err(_) => RepoHealth::NotAGitRepo,
    }
}

/// Audits all registered worktrees, updating `is_missing` flags in SQLite and returning a health
/// report for each record.
pub fn audit_registered_repos(
    registry: &RegistryHandle,
) -> CoreResult<Vec<(WorktreeRecord, RepoHealth)>> {
    let records = registry.list_worktrees()?;
    let mut results = Vec::with_capacity(records.len());
    for mut rec in records {
        if crate::wsl::is_wsl_repository_path(&rec.path) {
            // Leave an inactive distribution asleep. The explicit repository open does the check.
            results.push((rec, RepoHealth::DeferredWsl));
            continue;
        }
        let health = check_repo_health(&rec);
        let is_missing = !matches!(health, RepoHealth::Healthy(_));
        if rec.is_missing != is_missing {
            registry.mark_worktree_missing(rec.id, is_missing)?;
            rec.is_missing = is_missing;
        }
        results.push((rec, health));
    }
    Ok(results)
}

/// Repairs/re-links a missing or moved repository to a new validated on-disk path while keeping
/// its stable [`WorktreeId`] and incrementing `PathRevision`.
pub fn repair_missing_repo(
    registry: &RegistryHandle,
    id: WorktreeId,
    new_path: &Path,
) -> CoreResult<WorktreeRecord> {
    let resolved = validate_local_repo(new_path)?;
    registry.repair_worktree_path(id, &resolved.worktree_root, Some(resolved.common_dir))
}

/// Pruned scan budget for asynchronous nested repository discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NestedScanLimits {
    pub max_depth: usize,
    pub max_dirs_visited: usize,
}

impl Default for NestedScanLimits {
    fn default() -> Self {
        Self {
            max_depth: 4,
            max_dirs_visited: 4_000,
        }
    }
}

/// Result of a pruned nested repository scan inside an existing repository or folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NestedScanReport {
    pub discovered: Vec<DiscoveredRepo>,
    pub dirs_visited: usize,
    pub truncated: bool,
}

/// Target descriptor for error-isolated batch fetch across a group or parent+nested tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchFetchTarget {
    pub worktree_id: Option<WorktreeId>,
    pub display_name: String,
    pub path: PathBuf,
}

/// Per-repository outcome produced by [`batch_fetch_repos`].
#[derive(Debug, Clone)]
pub struct BatchFetchItemResult {
    pub worktree_id: Option<WorktreeId>,
    pub display_name: String,
    pub path: PathBuf,
    pub outcome: Result<FetchSummary, String>,
}

/// Scans `root_dir` for nested Git repositories with explicit depth and visited-directory budgets,
/// skipping symlinks/NTFS directory junctions and common build/dependency directories.
pub fn discover_nested_repos_pruned(
    root_dir: &Path,
    limits: NestedScanLimits,
) -> CoreResult<NestedScanReport> {
    let clean_root = strip_verbatim_prefix(root_dir);
    if !clean_root.is_dir() {
        return Err(CoreError::PathNotFound { path: clean_root });
    }

    let mut report = NestedScanReport::default();
    let mut seen_keys = BTreeSet::new();
    if is_reparse_or_symlink_dir(&clean_root) {
        return Ok(report);
    }
    let max_dirs = limits.max_dirs_visited.max(1);
    let max_depth = limits.max_depth.max(1);
    let mut pending = VecDeque::from([(clean_root.clone(), 0)]);
    while let Some((dir, depth)) = pending.pop_front() {
        report.dirs_visited += 1;

        if depth > 0 && dir.join(".git").exists() {
            if let Ok(resolved) = resolve_git_dirs_fast(&dir)
                && seen_keys.insert(normalize_prefix_key(&resolved.worktree_root))
            {
                let display_name = default_repo_display_name(&resolved.worktree_root);
                let relative_path = dir.strip_prefix(&clean_root).unwrap_or(&dir).to_path_buf();
                report.discovered.push(DiscoveredRepo {
                    root: resolved.worktree_root,
                    common_dir: resolved.common_dir,
                    display_name,
                    relative_path,
                });
            }
            continue;
        }
        if depth == max_depth || report.truncated {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.')
                || IGNORED_SCAN_DIRS
                    .iter()
                    .any(|skip| name.eq_ignore_ascii_case(skip))
                || !entry.file_type().is_ok_and(|kind| kind.is_dir())
            {
                continue;
            }
            let path = entry.path();
            #[cfg(windows)]
            if is_reparse_or_symlink_dir(&path) {
                continue;
            }
            if report.dirs_visited + pending.len() >= max_dirs {
                report.truncated = true;
                break;
            }
            pending.push_back((path, depth + 1));
        }
    }
    report
        .discovered
        .sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(report)
}

#[derive(Debug, Default)]
pub struct DropPreview {
    pub direct: Vec<DiscoveredRepo>,
    pub containers: Vec<(String, NestedScanReport)>,
}

pub fn preview_dropped_paths(paths: &[PathBuf]) -> CoreResult<DropPreview> {
    let mut preview = DropPreview::default();
    let mut seen = BTreeSet::new();
    for path in paths {
        let clean = strip_verbatim_prefix(path);
        let dir = if clean.is_file() {
            clean.parent().unwrap_or(&clean)
        } else {
            &clean
        };
        if !dir.is_dir() || !seen.insert(normalize_prefix_key(dir)) {
            continue;
        }
        if let Ok(resolved) = validate_local_repo(dir) {
            let canonical = std::fs::canonicalize(dir)
                .map_or_else(|_| dir.to_path_buf(), |path| strip_verbatim_prefix(&path));
            if normalize_prefix_key(&resolved.worktree_root) == normalize_prefix_key(&canonical) {
                preview.direct.push(DiscoveredRepo {
                    root: resolved.worktree_root,
                    common_dir: resolved.common_dir,
                    display_name: default_repo_display_name(dir),
                    relative_path: PathBuf::new(),
                });
                continue;
            }
        }
        let report = discover_nested_repos_pruned(dir, NestedScanLimits::default())?;
        if !report.discovered.is_empty() {
            preview
                .containers
                .push((default_repo_display_name(dir), report));
        }
    }
    Ok(preview)
}

/// Runs error-isolated `git fetch --prune --porcelain` across `targets` with bounded concurrency.
///
/// A failing repository (offline, HTTP 401, missing folder) is captured in its own
/// [`BatchFetchItemResult`] without cancelling or blocking healthy sibling repositories.
pub fn batch_fetch_repos(
    targets: &[BatchFetchTarget],
    max_concurrency: usize,
    cancel: Option<&CancellationToken>,
) -> Vec<BatchFetchItemResult> {
    batch_fetch_repos_with_progress(targets, max_concurrency, cancel, |_, _| {})
}

pub fn batch_fetch_repos_with_progress(
    targets: &[BatchFetchTarget],
    max_concurrency: usize,
    cancel: Option<&CancellationToken>,
    on_item: impl Fn(usize, &BatchFetchItemResult) + Sync,
) -> Vec<BatchFetchItemResult> {
    if targets.is_empty() {
        return Vec::new();
    }

    let worker_count = max_concurrency.clamp(1, 6).min(targets.len());
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<(usize, BatchFetchItemResult)>> =
        std::sync::Mutex::new(Vec::with_capacity(targets.len()));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let next_ref = &next_idx;
            let results_ref = &results;
            let on_item = &on_item;
            scope.spawn(move || {
                loop {
                    let idx = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(target) = targets.get(idx) else {
                        break;
                    };
                    let outcome = if cancel.is_some_and(CancellationToken::is_cancelled) {
                        Err("Cancelled".to_string())
                    } else if !target.path.exists() {
                        Err(format!("Path missing: {}", target.path.display()))
                    } else {
                        fetch_remote(&target.path, None, cancel, |_| {})
                            .map_err(|err| err.to_string())
                    };
                    let item = BatchFetchItemResult {
                        worktree_id: target.worktree_id,
                        display_name: target.display_name.clone(),
                        path: target.path.clone(),
                        outcome,
                    };
                    on_item(idx, &item);
                    results_ref
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push((idx, item));
                }
            });
        }
    });

    let mut pairs = results.into_inner().unwrap_or_default();
    pairs.sort_by_key(|(idx, _)| *idx);
    pairs.into_iter().map(|(_, item)| item).collect()
}

/// Removes a missing or unwanted repository from the registry.
pub fn remove_registered_repo(registry: &RegistryHandle, id: WorktreeId) -> CoreResult<()> {
    registry.remove_worktree(id)
}

pub(crate) fn default_repo_display_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::Mutex;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gitrust_repoops_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn init_with_commit(dir: &Path, branch: &str) {
        init_repository(dir, Some(branch), false).expect("init repo");
        GitCommand::in_repo(dir)
            .args(["config", "user.email", "test@gitrust.dev"])
            .run_checked()
            .expect("email");
        GitCommand::in_repo(dir)
            .args(["config", "user.name", "GitRust Test"])
            .run_checked()
            .expect("name");
        std::fs::write(dir.join("README.md"), "# hello\n").expect("write readme");
        GitCommand::in_repo(dir)
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(dir)
            .args(["commit", "-m", "initial commit"])
            .run_checked()
            .expect("commit");
    }

    #[test]
    fn validates_adds_clones_and_repairs_repos() {
        let root = temp_dir("lifecycle");
        let src_repo = root.join("source-app");
        let clone_dest = root.join("cloned-app");
        let moved_dest = root.join("moved-app");

        init_with_commit(&src_repo, "main");
        GitCommand::in_repo(&src_repo)
            .args(["checkout", "-b", "develop"])
            .run_checked()
            .expect("develop branch");
        GitCommand::in_repo(&src_repo)
            .args(["checkout", "main"])
            .run_checked()
            .expect("back to main");

        let remote_url = src_repo.to_string_lossy().into_owned();
        let branches = list_remote_branches(&remote_url).expect("list remote branches");
        assert!(branches.contains(&"main".to_string()));
        assert!(branches.contains(&"develop".to_string()));

        let progress_events: Arc<Mutex<Vec<GitProgress>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&progress_events);
        let cloned = clone_repository(
            &CloneOptions {
                url: remote_url,
                destination: clone_dest.clone(),
                branch: Some("develop".to_string()),
                shallow_depth: None,
            },
            None,
            move |p| {
                events_clone.lock().expect("lock").push(p);
            },
        )
        .expect("clone repository");
        assert_eq!(cloned.worktree_root, clone_dest);

        let registry = RegistryHandle::open_in_memory().expect("registry");
        let rec = add_local_repo(&registry, &clone_dest).expect("add local repo");
        assert!(matches!(check_repo_health(&rec), RepoHealth::Healthy(_)));

        // Move folder on disk -> detected as MissingOnDisk -> repaired cleanly
        std::fs::rename(&clone_dest, &moved_dest).expect("move repo");
        let audited = audit_registered_repos(&registry).expect("audit");
        assert_eq!(audited.len(), 1);
        assert_eq!(audited[0].1, RepoHealth::MissingOnDisk);
        assert!(audited[0].0.is_missing);

        let repaired = repair_missing_repo(&registry, rec.id, &moved_dest).expect("repair repo");
        assert_eq!(repaired.id, rec.id);
        assert!(!repaired.is_missing);
        assert!(repaired.path_revision.0 > rec.path_revision.0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn imports_non_git_parent_folder_as_grouped_nested_repos() {
        let root = temp_dir("nested_drop");
        let workspace = root.join("my-projects");
        let repo_a = workspace.join("alpha");
        let repo_b = workspace.join("services").join("beta");
        std::fs::create_dir_all(workspace.join("node_modules").join("fake-pkg")).expect("nm");

        init_with_commit(&repo_a, "main");
        init_with_commit(&repo_b, "main");

        let registry = RegistryHandle::open_in_memory().expect("registry");
        let report =
            import_dropped_paths(&registry, std::slice::from_ref(&workspace)).expect("drop import");

        assert_eq!(report.registered.len(), 2);
        assert_eq!(report.created_groups.len(), 1);
        assert_eq!(report.created_groups[0].name, "my-projects");

        let members = registry
            .list_group_worktrees(report.created_groups[0].id)
            .expect("group members");
        assert_eq!(members.len(), 2);

        let _ = std::fs::remove_dir_all(&root);
    }
}
