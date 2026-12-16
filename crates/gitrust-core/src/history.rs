//! Fast NUL-delimited `git log` history loader (200-commit pagination), structured history
//! search (`author:`, `branch:`, `after:`, `before:`, `path:`, SHA, keyword), commit graph lane
//! & cubic-bezier edge layout algorithm, tiered TR/EN timestamps, and commit detail inspection.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::CoreResult;
use crate::git_cli::{GitCommand, GitOutput};
use crate::i18n::Locale;
use crate::status::FileStatusKind;
use crate::worktree::{ResolvedGitDirs, resolve_git_dirs};

/// Default page size for initial history load and infinite-scroll pagination.
pub const DEFAULT_HISTORY_PAGE_SIZE: usize = 200;

/// Decoration ref classification parsed from `git log --format=%D`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommitRefKind {
    Head,
    LocalBranch,
    RemoteBranch,
    Tag,
}

/// Commit log traversal scope (HEAD only, all branches/refs, or a specific branch/ref).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum HistoryScope {
    #[default]
    Head,
    AllBranches,
    Ref(String),
}

/// Structured query for filtering and paginating commit history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryQuery {
    pub limit: usize,
    pub skip: usize,
    pub scope: HistoryScope,
    pub keyword: Option<String>,
    pub sha_prefix: Option<String>,
    pub author: Option<String>,
    pub branch: Option<String>,
    pub after: Option<String>,
    pub before: Option<String>,
    pub path_filter: Option<String>,
}

impl Default for HistoryQuery {
    fn default() -> Self {
        Self {
            limit: DEFAULT_HISTORY_PAGE_SIZE,
            skip: 0,
            scope: HistoryScope::Head,
            keyword: None,
            sha_prefix: None,
            author: None,
            branch: None,
            after: None,
            before: None,
            path_filter: None,
        }
    }
}

impl HistoryQuery {
    /// Parses a structured search bar query supporting `author:`, `branch:`, `after:`, `before:`,
    /// `path:`, hex commit SHA prefixes, and free-text message keywords.
    pub fn parse_search_bar(raw: &str) -> Self {
        let mut q = Self::default();
        let mut free_tokens = Vec::new();

        for token in raw.split_whitespace() {
            if let Some(val) = token.strip_prefix("author:").filter(|s| !s.is_empty()) {
                q.author = Some(val.to_string());
            } else if let Some(val) = token.strip_prefix("branch:").filter(|s| !s.is_empty()) {
                q.branch = Some(val.to_string());
            } else if let Some(val) = token.strip_prefix("after:").filter(|s| !s.is_empty()) {
                q.after = Some(val.to_string());
            } else if let Some(val) = token.strip_prefix("before:").filter(|s| !s.is_empty()) {
                q.before = Some(val.to_string());
            } else if let Some(val) = token.strip_prefix("path:").filter(|s| !s.is_empty()) {
                q.path_filter = Some(val.to_string());
            } else {
                free_tokens.push(token);
            }
        }

        if free_tokens.len() == 1 && looks_like_sha_prefix(free_tokens[0]) {
            q.sha_prefix = Some(free_tokens[0].to_string());
        } else if !free_tokens.is_empty() {
            q.keyword = Some(free_tokens.join(" "));
        }
        q
    }
}

/// Commit row parsed from NUL-delimited `git log`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitRecord {
    pub sha: String,
    pub short_sha: String,
    pub parents: Vec<String>,
    pub author: String,
    pub author_date_iso: String,
    pub author_timestamp: i64,
    pub refs: Vec<(CommitRefKind, String)>,
    pub summary: String,
    pub is_head: bool,
}

/// Directed edge from a commit row to one of its parent lanes on the next row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphEdge {
    pub from_lane: usize,
    pub to_lane: usize,
    pub color_idx: usize,
    pub is_merge: bool,
}

/// Computed vector commit graph geometry for a single commit row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphRowLayout {
    pub lane: usize,
    pub color_idx: usize,
    pub is_head: bool,
    pub has_incoming: bool,
    pub active_lane_count: usize,
    pub pass_through_lanes: Vec<(usize, usize)>,
    pub outgoing_edges: Vec<GraphEdge>,
}

/// Paginated commit history response including precomputed vector graph layout.
#[derive(Debug, Clone)]
pub struct HistoryPage {
    pub commits: Vec<CommitRecord>,
    pub graph_rows: Vec<GraphRowLayout>,
    pub has_more: bool,
    pub next_skip: usize,
}

/// Changed file entry inside a specific commit (`git diff-tree`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFileChange {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatusKind,
    pub additions: u32,
    pub deletions: u32,
}

/// Detailed metadata for the Commit Inspector panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetail {
    pub sha: String,
    pub body: String,
    pub parents: Vec<String>,
    pub containing_branches: Vec<String>,
    pub containing_tags: Vec<String>,
    pub changed_files: Vec<CommitFileChange>,
    /// For merge commits (`parents.len() > 1`), per-parent changed file lists `(parent_sha, files)`.
    pub parent_diffs: Vec<(String, Vec<CommitFileChange>)>,
}

/// Loads a paginated slice of commits via fast NUL-delimited `git log` and computes lane graph
/// geometry in a single pass.
pub fn load_commit_history(repo_root: &Path, query: &HistoryQuery) -> CoreResult<HistoryPage> {
    let (commits, has_more, next_skip) = load_commit_history_raw(repo_root, query)?;
    let graph_rows = compute_commit_graph(&commits);

    Ok(HistoryPage {
        commits,
        graph_rows,
        has_more,
        next_skip,
    })
}

/// Loads a paginated slice of commits without computing single-page lane graph geometry.
///
/// Callers that append to an existing history page should use this and compute the continuous
/// graph once over the combined commit sequence off the UI thread.
pub fn load_commit_history_raw(
    repo_root: &Path,
    query: &HistoryQuery,
) -> CoreResult<(Vec<CommitRecord>, bool, usize)> {
    let dirs = resolve_git_dirs(repo_root)?;
    let mut out = run_commit_history_log(&dirs, query)?;
    if !out.success()
        && let Some(sha) = &query.sha_prefix
    {
        // If a hex-looking token (e.g. `deadbeef` or an issue number like `1234`) does not
        // resolve to a commit in this repository, fall back to a message keyword search.
        let mut fallback = query.clone();
        fallback.sha_prefix = None;
        fallback.keyword = Some(match &query.keyword {
            Some(existing) => format!("{existing} {sha}"),
            None => sha.clone(),
        });
        out = run_commit_history_log(&dirs, &fallback)?;
    }
    if !out.success() {
        // Unborn repo or no matching ref/SHA returns empty list gracefully.
        return Ok((Vec::new(), false, query.skip));
    }

    let mut commits = parse_nul_git_log(&out.stdout_lossy());
    let has_more = commits.len() > query.limit;
    if has_more {
        commits.truncate(query.limit);
    }
    hydrate_exact_commit_refs(&dirs.worktree_root, &dirs.git_dir, &mut commits);
    let next_skip = query.skip + commits.len();

    Ok((commits, has_more, next_skip))
}

fn run_commit_history_log(dirs: &ResolvedGitDirs, query: &HistoryQuery) -> CoreResult<GitOutput> {
    let fetch_count = query.limit.max(1) + 1;

    // Omit `%D` from `--format` (keep empty NUL slot for `parse_nul_git_log` compatibility)
    // because `hydrate_exact_commit_refs` replaces ref decorations with exact `for-each-ref`
    // namespaces immediately after.
    let mut cmd = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args([
            "log",
            "--topo-order",
            &format!("--max-count={fetch_count}"),
            &format!("--skip={}", query.skip),
            "--format=%H%x00%P%x00%an%x00%as%x00%at%x00%x00%s%x1e",
        ]);

    if let Some(branch) = &query.branch {
        cmd = cmd.arg(branch);
    } else if query.sha_prefix.is_none() {
        match &query.scope {
            HistoryScope::Head => {
                cmd = cmd.arg("HEAD");
            }
            HistoryScope::AllBranches => {
                cmd = cmd.arg("--all");
            }
            HistoryScope::Ref(ref_name) => {
                cmd = cmd.arg(ref_name);
            }
        }
    }

    if let Some(author) = &query.author {
        cmd = cmd.arg(format!("--author={author}"));
    }
    if let Some(after) = &query.after {
        cmd = cmd.arg(format!("--after={after}"));
    }
    if let Some(before) = &query.before {
        cmd = cmd.arg(format!("--before={before}"));
    }
    if let Some(keyword) = &query.keyword {
        cmd = cmd.arg("--regexp-ignore-case");
        cmd = cmd.arg(format!("--grep={keyword}"));
    }
    if let Some(sha) = &query.sha_prefix
        && !sha.starts_with('-')
    {
        cmd = cmd.arg(sha);
    }
    if let Some(path_filter) = &query.path_filter {
        cmd = cmd.args(["--", path_filter]);
    }

    cmd.output()
}

/// Replaces heuristic `%D` ref classification with exact `git for-each-ref` namespaces
/// (`refs/heads/*` -> `LocalBranch`, `refs/remotes/*` -> `RemoteBranch`, `refs/tags/*` -> `Tag`,
/// peeling annotated tags via `%(*objectname)`), so local branches containing `/` (e.g. `feat/login`)
/// are never misclassified as remote branches.
#[allow(clippy::too_many_lines)]
fn hydrate_exact_commit_refs(worktree_root: &Path, git_dir: &Path, commits: &mut [CommitRecord]) {
    if commits.is_empty() {
        return;
    }

    let (head_oid, head_branch, ref_out) = std::thread::scope(|scope| {
        let head_oid_handle = scope.spawn(|| {
            GitCommand::in_repo(worktree_root)
                .anchored_git_dir(git_dir)
                .read_only()
                .args(["rev-parse", "--verify", "--quiet", "HEAD"])
                .output()
                .ok()
                .filter(crate::git_cli::GitOutput::success)
                .map(|o| o.stdout_lossy().trim().to_string())
                .filter(|s| !s.is_empty())
        });
        let head_branch_handle = scope.spawn(|| {
            GitCommand::in_repo(worktree_root)
                .anchored_git_dir(git_dir)
                .read_only()
                .args(["symbolic-ref", "--short", "--quiet", "HEAD"])
                .output()
                .ok()
                .filter(crate::git_cli::GitOutput::success)
                .map(|o| o.stdout_lossy().trim().to_string())
                .filter(|s| !s.is_empty())
        });
        let ref_out = GitCommand::in_repo(worktree_root)
            .anchored_git_dir(git_dir)
            .read_only()
            .args([
                "for-each-ref",
                "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(symref)",
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ])
            .output()
            .ok();
        (
            head_oid_handle.join().ok().flatten(),
            head_branch_handle.join().ok().flatten(),
            ref_out,
        )
    });

    let Some(ref_out) = ref_out else {
        return;
    };
    if !ref_out.success() {
        return;
    }

    let mut by_oid: HashMap<String, Vec<(CommitRefKind, String)>> = HashMap::new();
    for line in ref_out.stdout_lossy().lines() {
        let mut cols = line.split('\0');
        let full_ref = cols.next().unwrap_or("").trim();
        let obj_oid = cols.next().unwrap_or("").trim();
        let peeled_oid = cols.next().unwrap_or("").trim();
        let symref = cols.next().unwrap_or("").trim();
        if full_ref.is_empty() || !symref.is_empty() || full_ref.ends_with("/HEAD") {
            continue;
        }
        let target_oid = if peeled_oid.is_empty() {
            obj_oid
        } else {
            peeled_oid
        };
        if target_oid.is_empty() {
            continue;
        }

        let mapped = if let Some(local) = full_ref.strip_prefix("refs/heads/") {
            (!local.is_empty()).then(|| (CommitRefKind::LocalBranch, local.to_string()))
        } else if let Some(remote) = full_ref.strip_prefix("refs/remotes/") {
            (!remote.is_empty() && remote.contains('/'))
                .then(|| (CommitRefKind::RemoteBranch, remote.to_string()))
        } else if let Some(tag) = full_ref.strip_prefix("refs/tags/") {
            (!tag.is_empty()).then(|| (CommitRefKind::Tag, tag.to_string()))
        } else {
            None
        };

        if let Some(item) = mapped {
            by_oid.entry(target_oid.to_string()).or_default().push(item);
        }
    }

    for commit in commits {
        let mut exact_refs = Vec::new();
        let is_head_commit = head_oid.as_deref() == Some(commit.sha.as_str());
        commit.is_head = is_head_commit;
        if is_head_commit {
            let label = head_branch.clone().unwrap_or_else(|| "HEAD".to_string());
            exact_refs.push((CommitRefKind::Head, label));
        }
        if let Some(list) = by_oid.get(&commit.sha) {
            for (kind, name) in list {
                if is_head_commit
                    && *kind == CommitRefKind::LocalBranch
                    && head_branch.as_deref() == Some(name.as_str())
                {
                    continue;
                }
                exact_refs.push((*kind, name.clone()));
            }
        }
        commit.refs = exact_refs;
    }
}

/// Parses `%H%x00%P%x00%an%x00%as%x00%at%x00%D%x00%s%x1e` output into [`CommitRecord`] items.
pub fn parse_nul_git_log(raw: &str) -> Vec<CommitRecord> {
    let mut commits = Vec::new();
    for record in raw.split('\x1e') {
        let trimmed = record.trim_start_matches(['\n', '\r']);
        if trimmed.is_empty() {
            continue;
        }
        let mut fields = trimmed.splitn(7, '\0');
        let sha = fields.next().unwrap_or("").trim().to_string();
        if sha.len() < 7 {
            continue;
        }
        let parents_raw = fields.next().unwrap_or("");
        let author = fields.next().unwrap_or("").trim().to_string();
        let author_date_iso = fields.next().unwrap_or("").trim().to_string();
        let author_timestamp = fields
            .next()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let decor_raw = fields.next().unwrap_or("");
        let summary = fields.next().unwrap_or("").trim().to_string();

        let parents: Vec<String> = parents_raw.split_whitespace().map(str::to_string).collect();
        let (refs, is_head) = parse_ref_decorations(decor_raw);
        let short_sha = sha.chars().take(7).collect();

        commits.push(CommitRecord {
            sha,
            short_sha,
            parents,
            author,
            author_date_iso,
            author_timestamp,
            refs,
            summary,
            is_head,
        });
    }
    commits
}

fn parse_ref_decorations(raw: &str) -> (Vec<(CommitRefKind, String)>, bool) {
    let mut refs = Vec::new();
    let mut is_head = false;
    for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(branch) = part.strip_prefix("HEAD -> ") {
            is_head = true;
            refs.push((CommitRefKind::Head, branch.trim().to_string()));
        } else if part == "HEAD" {
            is_head = true;
            refs.push((CommitRefKind::Head, "HEAD".to_string()));
        } else if part.ends_with("/HEAD") || part.contains(" -> ") {
            // Skip symbolic remote HEAD pointers such as `origin/HEAD` or `origin/HEAD -> origin/main`.
        } else if let Some(tag) = part.strip_prefix("tag: ") {
            refs.push((CommitRefKind::Tag, tag.trim().to_string()));
        } else if part.contains('/') && !part.starts_with("refs/") {
            refs.push((CommitRefKind::RemoteBranch, part.to_string()));
        } else {
            refs.push((CommitRefKind::LocalBranch, part.to_string()));
        }
    }
    (refs, is_head)
}

/// Computes deterministic lane indices, pass-through rails, and cubic-bezier branch/merge edges
/// for rendering a smooth vector commit graph.
pub fn compute_commit_graph(commits: &[CommitRecord]) -> Vec<GraphRowLayout> {
    compute_commit_graph_iter(commits)
}

/// Computes deterministic lane indices over any commit iterator, borrowing `&'a str` SHAs
/// without per-row heap allocations.
#[allow(clippy::too_many_lines)]
pub fn compute_commit_graph_iter<'a, I>(commits: I) -> Vec<GraphRowLayout>
where
    I: IntoIterator<Item = &'a CommitRecord>,
{
    let iter = commits.into_iter();
    let (lower, _) = iter.size_hint();
    // Each active lane holds `(expected_commit_sha, color_idx)` borrowed from the input records.
    let mut active_lanes: Vec<Option<(&'a str, usize)>> = Vec::new();
    let mut next_color: usize = 0;
    let mut rows = Vec::with_capacity(lower);

    for commit in iter {
        let commit_sha = commit.sha.as_str();
        // Find existing lane expecting this commit SHA, or allocate first free slot.
        let incoming_lane = active_lanes
            .iter()
            .position(|slot| slot.is_some_and(|(sha, _)| sha == commit_sha));
        let lane = if let Some(pos) = incoming_lane {
            pos
        } else if let Some(free) = active_lanes.iter().position(Option::is_none) {
            let color = next_color;
            next_color = next_color.wrapping_add(1);
            active_lanes[free] = Some((commit_sha, color));
            free
        } else {
            let color = next_color;
            next_color = next_color.wrapping_add(1);
            active_lanes.push(Some((commit_sha, color)));
            active_lanes.len() - 1
        };

        let color_idx = active_lanes[lane].map_or(0, |(_, c)| c);

        // Collapse any secondary lanes also converging onto this same commit SHA.
        let mut outgoing_edges = Vec::new();
        for (other_lane, slot) in active_lanes.iter_mut().enumerate() {
            if other_lane != lane && slot.is_some_and(|(sha, _)| sha == commit_sha) {
                let other_color = slot.map_or(0, |(_, c)| c);
                outgoing_edges.push(GraphEdge {
                    from_lane: other_lane,
                    to_lane: lane,
                    color_idx: other_color,
                    is_merge: true,
                });
                *slot = None;
            }
        }

        // Capture pass-through rails before advancing parents.
        let pass_through_lanes: Vec<(usize, usize)> = active_lanes
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                if idx == lane {
                    None
                } else {
                    slot.map(|(_, c)| (idx, c))
                }
            })
            .collect();

        // Advance lane(s) to parent commit(s).
        if commit.parents.is_empty() {
            active_lanes[lane] = None;
        } else {
            // First parent continues down the same lane unless another lane already tracks it.
            let first_parent = commit.parents[0].as_str();
            if let Some(existing) = active_lanes
                .iter()
                .enumerate()
                .find(|(idx, slot)| {
                    *idx != lane && slot.is_some_and(|(s, _)| s == first_parent)
                })
                .map(|(idx, _)| idx)
            {
                active_lanes[lane] = None;
                outgoing_edges.push(GraphEdge {
                    from_lane: lane,
                    to_lane: existing,
                    color_idx,
                    is_merge: false,
                });
            } else {
                active_lanes[lane] = Some((first_parent, color_idx));
                outgoing_edges.push(GraphEdge {
                    from_lane: lane,
                    to_lane: lane,
                    color_idx,
                    is_merge: false,
                });
            }

            // Additional merge parents branch out to existing or newly allocated lanes.
            for parent_sha in commit.parents.iter().skip(1).map(String::as_str) {
                let target_lane = if let Some(pos) = active_lanes
                    .iter()
                    .position(|slot| slot.is_some_and(|(s, _)| s == parent_sha))
                {
                    pos
                } else if let Some(free) = active_lanes.iter().position(Option::is_none) {
                    let c = next_color;
                    next_color = next_color.wrapping_add(1);
                    active_lanes[free] = Some((parent_sha, c));
                    free
                } else {
                    let c = next_color;
                    next_color = next_color.wrapping_add(1);
                    active_lanes.push(Some((parent_sha, c)));
                    active_lanes.len() - 1
                };
                let edge_color = active_lanes[target_lane].map_or(color_idx, |(_, c)| c);
                outgoing_edges.push(GraphEdge {
                    from_lane: lane,
                    to_lane: target_lane,
                    color_idx: edge_color,
                    is_merge: true,
                });
            }
        }

        // Trim trailing empty slots so active_lane_count stays compact.
        while active_lanes.last().is_some_and(Option::is_none) {
            active_lanes.pop();
        }

        rows.push(GraphRowLayout {
            has_incoming: incoming_lane.is_some(),
            lane,
            color_idx,
            is_head: commit.is_head,
            active_lane_count: active_lanes.len().max(lane + 1),
            pass_through_lanes,
            outgoing_edges,
        });
    }

    rows
}

/// Splits a Conventional Commit prefix (e.g., `"feat(ui): "` -> `(Some("feat(ui):"), " build ...")`)
/// so the UI can visually dim the structural prefix while highlighting the human message.
pub fn split_conventional_prefix(summary: &str) -> (Option<&str>, &str) {
    if let Some(colon_idx) = summary.find(':') {
        let head = &summary[..colon_idx];
        let is_valid = !head.is_empty()
            && head.len() <= 32
            && !head.contains(' ')
            && head.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '(' | ')' | '-' | '_' | '/' | '!')
            });
        if is_valid {
            return (
                Some(&summary[..=colon_idx]),
                summary[colon_idx + 1..].trim_start(),
            );
        }
    }
    (None, summary)
}

/// Returns the system's local UTC offset in seconds for the given Unix timestamp using the OS
/// timezone database (`jiff`), reflecting DST transitions dynamically without caching stale offsets.
fn local_utc_offset_secs_at(unix_secs: i64) -> i64 {
    let tz = jiff::tz::TimeZone::system();
    let ts = jiff::Timestamp::from_second(unix_secs).unwrap_or_else(|_| jiff::Timestamp::now());
    i64::from(tz.to_offset(ts).seconds())
}

/// Formats a commit Unix timestamp into a localized tiered relative label (`Az önce`, `5 dk önce`,
/// `Bugün 14:20`, `Dün`, or `YYYY-MM-DD`) in the user's local timezone.
pub fn format_relative_timestamp(
    unix_secs: i64,
    now_secs: i64,
    iso_date: &str,
    locale: Locale,
) -> String {
    format_relative_timestamp_with_offset(
        unix_secs,
        now_secs,
        local_utc_offset_secs_at(now_secs),
        iso_date,
        locale,
    )
}

/// Deterministic helper for [`format_relative_timestamp`] accepting an explicit UTC offset in seconds.
pub fn format_relative_timestamp_with_offset(
    unix_secs: i64,
    now_secs: i64,
    tz_offset_secs: i64,
    iso_date: &str,
    locale: Locale,
) -> String {
    let diff = now_secs.saturating_sub(unix_secs);
    if diff < 60 {
        return match locale {
            Locale::Tr => "Az önce".to_string(),
            Locale::En => "Just now".to_string(),
        };
    }
    if diff < 3600 {
        let mins = diff / 60;
        return match locale {
            Locale::Tr => format!("{mins} dk önce"),
            Locale::En => format!("{mins}m ago"),
        };
    }
    if diff < 86_400 {
        let local_secs = unix_secs.saturating_add(tz_offset_secs);
        let now_local_secs = now_secs.saturating_add(tz_offset_secs);
        if local_secs.div_euclid(86_400) == now_local_secs.div_euclid(86_400) {
            let hours = local_secs.rem_euclid(86_400) / 3600;
            let mins = local_secs.rem_euclid(3600) / 60;
            return match locale {
                Locale::Tr => format!("Bugün {hours:02}:{mins:02}"),
                Locale::En => format!("Today {hours:02}:{mins:02}"),
            };
        }
        return match locale {
            Locale::Tr => "Dün".to_string(),
            Locale::En => "Yesterday".to_string(),
        };
    }
    if diff < 2 * 86_400 {
        return match locale {
            Locale::Tr => "Dün".to_string(),
            Locale::En => "Yesterday".to_string(),
        };
    }
    if diff < 7 * 86_400 {
        let days = diff / 86_400;
        return match locale {
            Locale::Tr => format!("{days} gün önce"),
            Locale::En => format!("{days}d ago"),
        };
    }
    iso_date.to_string()
}

/// Returns current Unix timestamp in seconds.
pub fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Loads full commit detail (message body, changed files with line stats, and containing branches
/// and tags) for the Commit Inspector panel.
#[allow(clippy::too_many_lines)]
pub fn load_commit_detail(repo_root: &Path, commit_sha: &str) -> CoreResult<CommitDetail> {
    let dirs = resolve_git_dirs(repo_root)?;

    let meta = GitCommand::in_repo(&dirs.worktree_root)
        .args(["show", "-s", "--format=%P%x00%b", commit_sha])
        .run_stdout_string()?;
    let mut parts = meta.splitn(2, '\0');
    let parents: Vec<String> = parts
        .next()
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let body = parts.next().unwrap_or("").trim().to_string();

    // Changed file statuses & line counts in a single NUL-delimited `--raw --numstat` process
    // (`--root` ensures initial commit shows all added files, `-z -M` preserves renames & non-ASCII paths).
    let diff_out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args([
            "diff-tree",
            "--no-commit-id",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--raw",
            "--numstat",
            "--root",
            "-r",
            "-M",
            "-z",
            commit_sha,
        ])
        .run_checked()?;

    let changed_files = parse_raw_numstat_z(&diff_out.stdout);

    // Single `for-each-ref --contains` call retrieves both containing branches and tags.
    let mut containing_branches = Vec::new();
    let mut containing_tags = Vec::new();
    let contains_out = GitCommand::in_repo(&dirs.worktree_root)
        .anchored_git_dir(&dirs.git_dir)
        .read_only()
        .args([
            "for-each-ref",
            &format!("--contains={commit_sha}"),
            "--format=%(refname)%00%(symref)",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ])
        .run_stdout_string()
        .unwrap_or_default();
    for line in contains_out.lines() {
        let mut cols = line.split('\0');
        let full_ref = cols.next().unwrap_or("").trim();
        let symref = cols.next().unwrap_or("").trim();
        if full_ref.is_empty() || !symref.is_empty() || full_ref.ends_with("/HEAD") {
            continue;
        }
        if let Some(local) = full_ref.strip_prefix("refs/heads/") {
            if !local.is_empty() {
                containing_branches.push(local.to_string());
            }
        } else if let Some(remote) = full_ref.strip_prefix("refs/remotes/") {
            if !remote.is_empty() {
                containing_branches.push(remote.to_string());
            }
        } else if let Some(tag) = full_ref.strip_prefix("refs/tags/")
            && !tag.is_empty()
        {
            containing_tags.push(tag.to_string());
        }
    }

    // For merge commits, compute per-parent changed files so the inspector can show changes vs each parent.
    let mut parent_diffs = Vec::new();
    if parents.len() > 1 {
        for parent_sha in &parents {
            if let Ok(files) = load_commit_files_against_parent(
                &dirs.worktree_root,
                &dirs.git_dir,
                parent_sha,
                commit_sha,
            ) {
                parent_diffs.push((parent_sha.clone(), files));
            }
        }
    }

    Ok(CommitDetail {
        sha: commit_sha.to_string(),
        body,
        parents,
        containing_branches,
        containing_tags,
        changed_files,
        parent_diffs,
    })
}

/// Lists changed files between `parent_sha` and `commit_sha` (used for merge-commit per-parent inspection).
pub fn load_commit_files_against_parent(
    worktree_root: &Path,
    git_dir: &Path,
    parent_sha: &str,
    commit_sha: &str,
) -> CoreResult<Vec<CommitFileChange>> {
    let diff_out = GitCommand::in_repo(worktree_root)
        .anchored_git_dir(git_dir)
        .read_only()
        .args([
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--raw",
            "--numstat",
            "-M",
            "-z",
            parent_sha,
            commit_sha,
            "--",
        ])
        .run_checked()?;

    Ok(parse_raw_numstat_z(&diff_out.stdout))
}

enum RawNumstatRecord {
    Raw {
        status: FileStatusKind,
        path: String,
        old_path: Option<String>,
    },
    Numstat {
        path: String,
        additions: u32,
        deletions: u32,
    },
}

const fn parse_diff_status_char(ch: char) -> FileStatusKind {
    match ch {
        'A' => FileStatusKind::Added,
        'D' => FileStatusKind::Deleted,
        'R' => FileStatusKind::Renamed,
        'C' => FileStatusKind::Copied,
        'T' => FileStatusKind::TypeChanged,
        'U' => FileStatusKind::Conflicted,
        _ => FileStatusKind::Modified,
    }
}

fn strip_leading_newlines(mut bytes: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = bytes.split_first() {
        if b == b'\n' || b == b'\r' {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn is_numstat_count(token: &str) -> bool {
    token == "-" || (!token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()))
}

fn parse_raw_numstat_records_z(raw: &[u8]) -> Vec<RawNumstatRecord> {
    let mut records = raw.split(|&b| b == 0);
    let mut parsed = Vec::new();
    while let Some(rec) = records.next() {
        let trimmed = strip_leading_newlines(rec);
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with(b":") {
            let header = String::from_utf8_lossy(trimmed);
            let status = parse_diff_status_char(
                header
                    .split_whitespace()
                    .last()
                    .and_then(|code| code.chars().next())
                    .unwrap_or('M'),
            );
            let Some(first_path) = records.next() else {
                break;
            };
            let first_path = String::from_utf8_lossy(first_path).into_owned();
            let (old_path, path) =
                if matches!(status, FileStatusKind::Renamed | FileStatusKind::Copied) {
                    let Some(dest_path) = records.next() else {
                        break;
                    };
                    (
                        Some(first_path),
                        String::from_utf8_lossy(dest_path).into_owned(),
                    )
                } else {
                    (None, first_path)
                };
            if !path.is_empty() {
                parsed.push(RawNumstatRecord::Raw {
                    status,
                    path,
                    old_path,
                });
            }
            continue;
        }

        let line = String::from_utf8_lossy(trimmed);
        let mut fields = line.splitn(3, '\t');
        let (Some(add_s), Some(del_s), Some(path_s)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if !is_numstat_count(add_s) || !is_numstat_count(del_s) {
            continue;
        }
        let additions = add_s.parse::<u32>().unwrap_or(0);
        let deletions = del_s.parse::<u32>().unwrap_or(0);
        let path = if path_s.is_empty() {
            // `-z --numstat` represents renames/copies as `<add>\t<del>\t\0<old>\0<new>\0`.
            let _src = records.next();
            let Some(dest) = records.next() else {
                break;
            };
            String::from_utf8_lossy(dest).into_owned()
        } else {
            path_s.to_owned()
        };
        if !path.is_empty() {
            parsed.push(RawNumstatRecord::Numstat {
                path,
                additions,
                deletions,
            });
        }
    }
    parsed
}

/// Parses NUL-delimited Git `--raw --numstat -z -M` output for a single diff/commit, preserving
/// file order, rename `old_path`, non-ASCII paths, and exact line addition/deletion counts.
pub(crate) fn parse_raw_numstat_z(raw: &[u8]) -> Vec<CommitFileChange> {
    let mut files = Vec::new();
    let mut stats_by_path: HashMap<String, (u32, u32)> = HashMap::new();
    for rec in parse_raw_numstat_records_z(raw) {
        match rec {
            RawNumstatRecord::Raw {
                status,
                path,
                old_path,
            } => {
                files.push(CommitFileChange {
                    path,
                    old_path,
                    status,
                    additions: 0,
                    deletions: 0,
                });
            }
            RawNumstatRecord::Numstat {
                path,
                additions,
                deletions,
            } => {
                stats_by_path
                    .entry(path)
                    .and_modify(|(a, d)| {
                        *a = a.saturating_add(additions);
                        *d = d.saturating_add(deletions);
                    })
                    .or_insert((additions, deletions));
            }
        }
    }
    for file in &mut files {
        if let Some(&(adds, dels)) = stats_by_path.get(&file.path) {
            file.additions = adds;
            file.deletions = dels;
        }
    }
    files
}

/// Parses NUL-delimited `git log --raw --numstat -z -M --format=` output across multiple disjoint
/// commits, aggregating additions/deletions per destination path without duplicate entries.
pub(crate) fn parse_multi_commit_raw_numstat_z(raw: &[u8]) -> Vec<CommitFileChange> {
    let mut file_map: BTreeMap<String, CommitFileChange> = BTreeMap::new();
    for rec in parse_raw_numstat_records_z(raw) {
        match rec {
            RawNumstatRecord::Raw {
                status,
                path,
                old_path,
            } => {
                file_map
                    .entry(path.clone())
                    .and_modify(|e| {
                        e.status = status;
                        if old_path.is_some() {
                            e.old_path.clone_from(&old_path);
                        }
                    })
                    .or_insert_with(|| CommitFileChange {
                        path,
                        old_path,
                        status,
                        additions: 0,
                        deletions: 0,
                    });
            }
            RawNumstatRecord::Numstat {
                path,
                additions,
                deletions,
            } => {
                let entry = file_map
                    .entry(path.clone())
                    .or_insert_with(|| CommitFileChange {
                        path,
                        old_path: None,
                        status: FileStatusKind::Modified,
                        additions: 0,
                        deletions: 0,
                    });
                entry.additions = entry.additions.saturating_add(additions);
                entry.deletions = entry.deletions.saturating_add(deletions);
            }
        }
    }
    file_map.into_values().collect()
}

fn looks_like_sha_prefix(s: &str) -> bool {
    let len = s.len();
    if !(4..=64).contains(&len) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    len >= 7 || s.bytes().any(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_search_bar_and_conventional_prefixes() {
        let q = HistoryQuery::parse_search_bar(
            "author:Alex branch:main after:2026-01-01 path:src/main.rs diff engine",
        );
        assert_eq!(q.author.as_deref(), Some("Alex"));
        assert_eq!(q.branch.as_deref(), Some("main"));
        assert_eq!(q.after.as_deref(), Some("2026-01-01"));
        assert_eq!(q.path_filter.as_deref(), Some("src/main.rs"));
        assert_eq!(q.keyword.as_deref(), Some("diff engine"));

        let q_sha = HistoryQuery::parse_search_bar("8f4c9a1");
        assert_eq!(q_sha.sha_prefix.as_deref(), Some("8f4c9a1"));

        let (prefix, rest) = split_conventional_prefix("feat(ui): build cockpit");
        assert_eq!(prefix, Some("feat(ui):"));
        assert_eq!(rest, "build cockpit");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn loads_paginated_history_computes_merge_graph_and_inspects_commit() {
        let dir = std::env::temp_dir().join(format!("gitrust_hist_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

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

        std::fs::write(dir.join("a.txt"), "1\n").expect("a");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "chore: initial"])
            .run_checked()
            .expect("c1");

        // Create branch + commit + merge back for a real merge graph!
        GitCommand::in_repo(&dir)
            .args(["checkout", "-b", "feat/x"])
            .run_checked()
            .expect("co feat");
        std::fs::write(dir.join("feat.txt"), "f\n").expect("feat");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add f");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "feat: add x"])
            .run_checked()
            .expect("c2");

        GitCommand::in_repo(&dir)
            .args(["checkout", "main"])
            .run_checked()
            .expect("co main");
        std::fs::write(dir.join("main.txt"), "m\n").expect("main");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add m");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "fix: main change"])
            .run_checked()
            .expect("c3");

        GitCommand::in_repo(&dir)
            .args(["merge", "--no-ff", "feat/x", "-m", "merge: bring feat/x"])
            .run_checked()
            .expect("merge");

        let page1 = load_commit_history(
            &dir,
            &HistoryQuery {
                limit: 2,
                skip: 0,
                ..HistoryQuery::default()
            },
        )
        .expect("page 1");
        assert_eq!(page1.commits.len(), 2);
        assert!(page1.has_more);
        assert!(page1.commits[0].is_head);
        assert_eq!(page1.commits[0].parents.len(), 2);
        assert!(
            page1.graph_rows[0]
                .outgoing_edges
                .iter()
                .any(|e| e.is_merge)
        );

        let detail = load_commit_detail(&dir, &page1.commits[1].sha).expect("commit detail");
        assert!(!detail.changed_files.is_empty());
        assert!(detail.containing_branches.contains(&"main".to_string()));

        let ts_tr = format_relative_timestamp(1000, 1020, "2026-01-01", Locale::Tr);
        assert_eq!(ts_tr, "Az önce");
        let ts_en = format_relative_timestamp(1000, 1300, "2026-01-01", Locale::En);
        assert_eq!(ts_en, "5m ago");

        // Verify slashed local branch `feat/x` is classified as LocalBranch, NOT RemoteBranch!
        let all_commits = load_commit_history(
            &dir,
            &HistoryQuery {
                limit: 10,
                skip: 0,
                ..HistoryQuery::default()
            },
        )
        .expect("all commits");
        let feat_commit = all_commits
            .commits
            .iter()
            .find(|c| c.summary == "feat: add x")
            .expect("feat/x commit");
        assert!(
            feat_commit
                .refs
                .contains(&(CommitRefKind::LocalBranch, "feat/x".to_string())),
            "slashed local branch must be LocalBranch, got {:?}",
            feat_commit.refs
        );

        // Verify timezone offset applies to Today HH:MM formatting (UTC 10:15 + UTC+3 => 13:15).
        let base_day = 1_700_000_000_i64 - (1_700_000_000_i64 % 86_400);
        let utc_10_15 = base_day + 10 * 3600 + 15 * 60;
        let now_14_00 = base_day + 14 * 3600;
        assert_eq!(
            format_relative_timestamp_with_offset(
                utc_10_15,
                now_14_00,
                3 * 3600,
                "2026-01-01",
                Locale::En
            ),
            "Today 13:15"
        );
        assert_eq!(
            format_relative_timestamp_with_offset(
                utc_10_15,
                now_14_00,
                -5 * 3600,
                "2026-01-01",
                Locale::Tr
            ),
            "Bugün 05:15"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn commit_detail_and_multi_summary_preserve_renames_and_non_ascii_stats() {
        let dir = std::env::temp_dir().join(format!(
            "gitrust_history_rename_stats_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("dir")).expect("mkdir dir");
        std::fs::create_dir_all(dir.join("türkçe")).expect("mkdir non-ascii");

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
        GitCommand::in_repo(&dir)
            .args(["config", "core.quotepath", "true"])
            .run_checked()
            .expect("quotepath");

        let original_lines = (1..=12).fold(String::new(), |mut acc, i| {
            use std::fmt::Write as _;
            let _ = writeln!(acc, "line-{i}");
            acc
        });
        std::fs::write(dir.join("dir/eski_dosya.txt"), &original_lines).expect("write old");
        std::fs::write(dir.join("türkçe/çalışma.txt"), "bir\niki\nüç\n").expect("write tr");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add c1");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "c1: initial"])
            .run_checked()
            .expect("commit c1");
        let c1 = GitCommand::in_repo(&dir)
            .args(["rev-parse", "HEAD"])
            .run_stdout_string()
            .expect("sha c1")
            .trim()
            .to_string();

        // Commit 2: rename `dir/eski_dosya.txt` -> `dir/yeni_dosya.txt` with +2/-1,
        // plus edit non-ASCII file (+2/-0).
        std::fs::remove_file(dir.join("dir/eski_dosya.txt")).expect("rm old");
        let mut renamed_lines: Vec<String> = (1..=12).map(|i| format!("line-{i}")).collect();
        renamed_lines.remove(2); // -1
        renamed_lines.push("added-1".to_string()); // +1
        renamed_lines.push("added-2".to_string()); // +1
        std::fs::write(
            dir.join("dir/yeni_dosya.txt"),
            format!("{}\n", renamed_lines.join("\n")),
        )
        .expect("write renamed");
        std::fs::write(dir.join("türkçe/çalışma.txt"), "bir\niki\nüç\ndört\nbeş\n")
            .expect("update tr");
        GitCommand::in_repo(&dir)
            .args(["add", "-A"])
            .run_checked()
            .expect("add c2");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "c2: rename and unicode edit"])
            .run_checked()
            .expect("commit c2");
        let c2 = GitCommand::in_repo(&dir)
            .args(["rev-parse", "HEAD"])
            .run_stdout_string()
            .expect("sha c2")
            .trim()
            .to_string();

        // Commit 3 (gap commit so c2 + c4 is disjoint in load_multi_commit_summary).
        std::fs::write(dir.join("gap.txt"), "gap\n").expect("write gap");
        GitCommand::in_repo(&dir)
            .args(["add", "gap.txt"])
            .run_checked()
            .expect("add c3");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "c3: gap"])
            .run_checked()
            .expect("commit c3");

        // Commit 4: another edit to the non-ASCII file (+1/-0).
        std::fs::write(
            dir.join("türkçe/çalışma.txt"),
            "bir\niki\nüç\ndört\nbeş\naltı\n",
        )
        .expect("update tr 2");
        GitCommand::in_repo(&dir)
            .args(["add", "-A"])
            .run_checked()
            .expect("add c4");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "c4: second unicode edit"])
            .run_checked()
            .expect("commit c4");
        let c4 = GitCommand::in_repo(&dir)
            .args(["rev-parse", "HEAD"])
            .run_stdout_string()
            .expect("sha c4")
            .trim()
            .to_string();

        // 1. Single commit detail (`git diff-tree -z -M --raw --numstat`).
        let detail = load_commit_detail(&dir, &c2).expect("detail c2");
        assert_eq!(detail.changed_files.len(), 2);
        let renamed = detail
            .changed_files
            .iter()
            .find(|f| f.path == "dir/yeni_dosya.txt")
            .expect("renamed entry");
        assert_eq!(renamed.status, FileStatusKind::Renamed);
        assert_eq!(renamed.old_path.as_deref(), Some("dir/eski_dosya.txt"));
        assert_eq!((renamed.additions, renamed.deletions), (2, 1));

        let unicode = detail
            .changed_files
            .iter()
            .find(|f| f.path == "türkçe/çalışma.txt")
            .expect("unicode entry");
        assert_eq!(unicode.status, FileStatusKind::Modified);
        assert_eq!((unicode.additions, unicode.deletions), (2, 0));

        // 2. Per-parent diff (`git diff -z -M --raw --numstat`).
        let dirs = resolve_git_dirs(&dir).expect("dirs");
        let parent_files =
            load_commit_files_against_parent(&dirs.worktree_root, &dirs.git_dir, &c1, &c2)
                .expect("parent diff");
        assert_eq!(parent_files.len(), 2);
        let p_renamed = parent_files
            .iter()
            .find(|f| f.path == "dir/yeni_dosya.txt")
            .expect("parent renamed");
        assert_eq!(p_renamed.old_path.as_deref(), Some("dir/eski_dosya.txt"));
        assert_eq!((p_renamed.additions, p_renamed.deletions), (2, 1));

        // 3. Disjoint multi-commit summary (`git log -z -M --raw --numstat`).
        let summary =
            crate::analysis::load_multi_commit_summary(&dir, &[c2, c4]).expect("multi summary");
        assert_eq!(
            summary.files.len(),
            2,
            "expected no duplicate C-quoted or brace-rename entries, got {:?}",
            summary.files
        );
        let m_renamed = summary
            .files
            .iter()
            .find(|f| f.path == "dir/yeni_dosya.txt")
            .expect("multi renamed");
        assert_eq!(m_renamed.old_path.as_deref(), Some("dir/eski_dosya.txt"));
        assert_eq!((m_renamed.additions, m_renamed.deletions), (2, 1));

        let m_unicode = summary
            .files
            .iter()
            .find(|f| f.path == "türkçe/çalışma.txt")
            .expect("multi unicode");
        assert_eq!((m_unicode.additions, m_unicode.deletions), (3, 0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha_prefix_heuristic_avoids_english_hex_words_and_falls_back_to_keyword_search() {
        for word in ["added", "dead", "face", "feed", "cafe", "beef", "facade"] {
            let q = HistoryQuery::parse_search_bar(word);
            assert_eq!(q.sha_prefix, None, "{word} must not be treated as SHA");
            assert_eq!(q.keyword.as_deref(), Some(word));
        }
        for sha_like in ["1234", "a1b2", "8f4c9a1", "deadbeef"] {
            let q = HistoryQuery::parse_search_bar(sha_like);
            assert_eq!(q.sha_prefix.as_deref(), Some(sha_like));
            assert_eq!(q.keyword, None);
        }

        let dir = std::env::temp_dir().join(format!(
            "gitrust_hist_sha_fallback_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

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

        std::fs::write(dir.join("a.txt"), "1\n").expect("write a");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add a");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "feat: added cafe feed"])
            .run_checked()
            .expect("commit a");

        std::fs::write(dir.join("b.txt"), "2\n").expect("write b");
        GitCommand::in_repo(&dir)
            .args(["add", "."])
            .run_checked()
            .expect("add b");
        GitCommand::in_repo(&dir)
            .args(["commit", "-m", "fix: handle deadbeef sentinel"])
            .run_checked()
            .expect("commit b");

        let head_sha = GitCommand::in_repo(&dir)
            .args(["rev-parse", "HEAD"])
            .run_stdout_string()
            .expect("rev-parse")
            .trim()
            .to_string();

        // Short English hex word searches commit messages directly.
        let added_page =
            load_commit_history(&dir, &HistoryQuery::parse_search_bar("added")).expect("added");
        assert_eq!(added_page.commits.len(), 1);
        assert_eq!(added_page.commits[0].summary, "feat: added cafe feed");

        // 8-char hex word that isn't a real commit SHA falls back to keyword grep.
        let deadbeef_page = load_commit_history(&dir, &HistoryQuery::parse_search_bar("deadbeef"))
            .expect("deadbeef fallback");
        assert_eq!(deadbeef_page.commits.len(), 1);
        assert_eq!(
            deadbeef_page.commits[0].summary,
            "fix: handle deadbeef sentinel"
        );

        // Real 7-char commit SHA prefix resolves directly.
        let sha_page =
            load_commit_history(&dir, &HistoryQuery::parse_search_bar(&head_sha[..7]))
                .expect("real sha");
        assert!(!sha_page.commits.is_empty());
        assert_eq!(sha_page.commits[0].sha, head_sha);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
