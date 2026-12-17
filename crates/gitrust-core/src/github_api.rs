//! GitHub REST API client and local Git bridge:
//! - User, organization, and starred repository discovery ("Clone from GitHub")
//! - 1-click "Publish to GitHub" (Public/Private) for local repositories
//! - Fork parent detection & 1-click "Sync Fork" (`merge-upstream`)
//! - Pull Request listing, filtering, detail view (Markdown blocks, labels, reviews, changed
//!   files), 1-click local PR checkout (including fork PRs via `refs/pull/<id>/head`), and
//!   in-app PR creation with `.github/PULL_REQUEST_TEMPLATE.md` auto-loading
//! - GitHub Actions / Check Runs CI status aggregation & step summaries.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::github_auth::{
    SshHostAliasMap, build_http_agent_for_url, encode_query_component as encode_url_segment,
    github_api_base, github_web_base, normalize_github_host, parse_github_remote_url,
};
use crate::proxy::map_ureq_error;
use crate::repo_mgmt::{RemoteInfo, list_remotes};

/// Category bucket for repositories shown in the "Clone from GitHub" picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitHubRepoCategory {
    Owned,
    Organization,
    Starred,
}

/// Parent upstream repository metadata when a repository is a fork.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubRepoParent {
    pub full_name: String,
    pub owner: String,
    pub name: String,
    pub default_branch: String,
    pub clone_url: String,
    pub ssh_url: String,
    pub html_url: String,
}

/// GitHub repository summary returned by `/user/repos`, `/user/starred`, or `/repos/{o}/{r}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubRepoInfo {
    pub id: u64,
    pub full_name: String,
    pub owner: String,
    pub name: String,
    pub description: Option<String>,
    pub private: bool,
    pub fork: bool,
    pub default_branch: String,
    pub clone_url: String,
    pub ssh_url: String,
    pub html_url: String,
    pub stargazers_count: u64,
    pub updated_at: String,
    pub parent: Option<GitHubRepoParent>,
    pub category: GitHubRepoCategory,
}

/// Parameters for creating a new GitHub repository ("Publish to GitHub").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateGitHubRepoRequest {
    pub name: String,
    pub description: Option<String>,
    pub private: bool,
    /// Optional organization login; `None` creates under the authenticated user.
    pub organization: Option<String>,
}

/// Outcome of 1-click "Publish to GitHub".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedRepoOutcome {
    pub repo: GitHubRepoInfo,
    pub remote_url: String,
    pub pushed_branch: String,
}

/// Outcome of `POST /repos/{owner}/{repo}/merge-upstream` ("Sync Fork").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncForkResult {
    pub message: String,
    pub merge_type: String,
    pub base_branch: String,
}

/// Filter tabs for the repository Pull Request list.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrFilter {
    #[default]
    AllOpen,
    AssignedToMe,
    ReviewRequested,
    CreatedByMe,
    Drafts,
}

/// Aggregated review approval state for a Pull Request.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrReviewState {
    Approved,
    ChangesRequested,
    Commented,
    #[default]
    Pending,
}

/// GitHub PR label metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrLabel {
    pub name: String,
    pub color_hex: String,
}

/// Individual PR review entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrReviewEntry {
    pub author: String,
    pub state: PrReviewState,
    pub body: String,
    pub submitted_at: String,
}

/// Changed file entry inside a Pull Request (`GET /repos/{o}/{r}/pulls/{n}/files`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestFile {
    pub filename: String,
    pub previous_filename: Option<String>,
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    pub changes: u32,
    pub patch: Option<String>,
}

/// Summary of an open/closed Pull Request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestSummary {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub author: String,
    pub head_ref: String,
    pub head_sha: String,
    pub head_repo_full_name: Option<String>,
    pub is_fork_pr: bool,
    pub base_ref: String,
    pub html_url: String,
    pub updated_at: String,
    pub labels: Vec<PrLabel>,
    pub assignees: Vec<String>,
    pub requested_reviewers: Vec<String>,
    pub body: String,
    pub review_state: PrReviewState,
    pub ci_state: Option<CiAggregateState>,
    pub additions: u32,
    pub deletions: u32,
    pub changed_files_count: u32,
}

/// Full detail payload for a selected Pull Request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestDetail {
    pub summary: PullRequestSummary,
    pub files: Vec<PullRequestFile>,
    pub reviews: Vec<PrReviewEntry>,
    pub checks: Option<CiStatusSummary>,
    /// Non-fatal errors from sub-requests (`files`, `reviews`, `checks`) so the UI can warn the
    /// user instead of silently presenting empty sections.
    pub partial_errors: Vec<String>,
}

/// Parameters for creating a Pull Request from inside `GitRust`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatePullRequestRequest {
    pub title: String,
    pub body: String,
    /// Source branch (or `"fork_owner:branch"` for cross-fork PRs).
    pub head: String,
    /// Target base branch (e.g. `"main"`).
    pub base: String,
    pub draft: bool,
}

/// Aggregate CI status badge for commits, branches, and PRs.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CiAggregateState {
    Success,
    Running,
    Failure,
    Neutral,
    #[default]
    None,
}

/// Single GitHub Actions / Check Run item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRunInfo {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub html_url: String,
    pub app_name: Option<String>,
    pub summary_title: Option<String>,
}

impl CheckRunInfo {
    /// Classifies this individual check run into a concise badge state.
    pub fn state(&self) -> CiAggregateState {
        if self.status != "completed" {
            return CiAggregateState::Running;
        }
        match self.conclusion.as_deref() {
            Some("success") => CiAggregateState::Success,
            Some("failure" | "timed_out" | "action_required" | "startup_failure") => {
                CiAggregateState::Failure
            }
            _ => CiAggregateState::Neutral,
        }
    }
}

/// Aggregated CI check runs summary for a commit SHA or branch ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiStatusSummary {
    pub git_ref: String,
    pub state: CiAggregateState,
    pub total_count: usize,
    pub passed_count: usize,
    pub running_count: usize,
    pub failed_count: usize,
    pub runs: Vec<CheckRunInfo>,
    pub actions_url: String,
}

/// Synchronous GitHub REST API v3 client (designed for `CoreRuntime` / GPUI background workers).
#[derive(Clone)]
pub struct GitHubClient {
    host: String,
    api_base: String,
    web_base: String,
    token: Option<String>,
    agent: ureq::Agent,
}

impl std::fmt::Debug for GitHubClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubClient")
            .field("host", &self.host)
            .field("api_base", &self.api_base)
            .field("authenticated", &self.token.is_some())
            .finish_non_exhaustive()
    }
}

impl GitHubClient {
    /// Creates a client for `github.com` or a GitHub Enterprise Server host.
    pub fn new(host: &str, token: Option<String>) -> CoreResult<Self> {
        let norm_host = normalize_github_host(host)?;
        let api_base = github_api_base(&norm_host);
        let web_base = github_web_base(&norm_host);
        let agent = build_http_agent_for_url(&api_base);
        Ok(Self {
            host: norm_host,
            api_base,
            web_base,
            token: token.filter(|t| !t.trim().is_empty()),
            agent,
        })
    }

    /// Creates a client pointing at an explicit base URL (for deterministic local mock tests).
    pub fn with_api_base(api_base: impl Into<String>, token: Option<String>) -> Self {
        let base = api_base.into().trim_end_matches('/').to_string();
        let agent = build_http_agent_for_url(&base);
        Self {
            host: base.clone(),
            web_base: base.clone(),
            api_base: base,
            token: token.filter(|t| !t.trim().is_empty()),
            agent,
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn is_authenticated(&self) -> bool {
        self.token.is_some()
    }

    fn apply_headers(&self, mut req: ureq::Request) -> ureq::Request {
        req = req
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", "2022-11-28");
        if let Some(ref tok) = self.token {
            req = req.set("Authorization", &format!("Bearer {}", tok.trim()));
        }
        req
    }

    fn get_json_with_next_link(
        &self,
        url: &str,
        context_label: &str,
    ) -> CoreResult<(serde_json::Value, Option<String>)> {
        let resp = self
            .apply_headers(self.agent.get(url))
            .call()
            .map_err(map_ureq_error)?;
        let next_link = resp
            .header("Link")
            .and_then(|hdr| parse_next_link(hdr, &self.api_base));
        let json = resp.into_json().map_err(|e| CoreError::Serialization {
            context: format!("decoding GitHub GET {context_label}"),
            detail: e.to_string(),
        })?;
        Ok((json, next_link))
    }

    fn get_json(&self, path: &str) -> CoreResult<serde_json::Value> {
        let url = format!("{}{}", self.api_base, path);
        let (json, _) = self.get_json_with_next_link(&url, path)?;
        Ok(json)
    }

    fn get_json_paginated_array(
        &self,
        path: &str,
        max_pages: usize,
    ) -> CoreResult<Vec<serde_json::Value>> {
        let mut url = format!("{}{}", self.api_base, path);
        let mut seen = HashSet::new();
        let mut all = Vec::new();
        let limit = max_pages.max(1);

        for _ in 0..limit {
            if !seen.insert(url.clone()) {
                break;
            }
            let (val, next_link) = self.get_json_with_next_link(&url, path)?;
            let arr = val.as_array().ok_or_else(|| CoreError::Serialization {
                context: format!("parsing {path}"),
                detail: "expected JSON array".to_string(),
            })?;
            all.extend(arr.iter().cloned());
            match next_link {
                Some(next) => url = next,
                None => break,
            }
        }
        Ok(all)
    }

    fn post_json(&self, path: &str, payload: &serde_json::Value) -> CoreResult<serde_json::Value> {
        let url = format!("{}{}", self.api_base, path);
        let resp = self
            .apply_headers(self.agent.post(&url))
            .send_json(payload.clone())
            .map_err(map_ureq_error)?;
        resp.into_json().map_err(|e| CoreError::Serialization {
            context: format!("decoding GitHub POST {path}"),
            detail: e.to_string(),
        })
    }

    /// Lists authenticated user's own & organization repositories (`GET /user/repos`), following
    /// `Link: rel="next"` pagination up to 10 pages.
    pub fn list_user_repos(
        &self,
        current_login: &str,
        per_page: u32,
    ) -> CoreResult<Vec<GitHubRepoInfo>> {
        let limit = per_page.clamp(1, 100);
        let arr = self.get_json_paginated_array(
            &format!(
                "/user/repos?affiliation=owner,collaborator,organization_member&sort=updated&per_page={limit}"
            ),
            10,
        )?;
        Ok(arr
            .iter()
            .filter_map(|item| {
                let owner_login = item
                    .get("owner")
                    .and_then(|o| o.get("login"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let owner_type = item
                    .get("owner")
                    .and_then(|o| o.get("type"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("User");
                let cat = if owner_type.eq_ignore_ascii_case("Organization")
                    || (!current_login.is_empty()
                        && !owner_login.eq_ignore_ascii_case(current_login))
                {
                    GitHubRepoCategory::Organization
                } else {
                    GitHubRepoCategory::Owned
                };
                parse_repo_json(item, cat)
            })
            .collect())
    }

    /// Lists authenticated user's starred repositories (`GET /user/starred`), following
    /// `Link: rel="next"` pagination up to 10 pages.
    pub fn list_starred_repos(&self, per_page: u32) -> CoreResult<Vec<GitHubRepoInfo>> {
        let limit = per_page.clamp(1, 100);
        let arr = self.get_json_paginated_array(
            &format!("/user/starred?sort=updated&per_page={limit}"),
            10,
        )?;
        Ok(arr
            .iter()
            .filter_map(|item| parse_repo_json(item, GitHubRepoCategory::Starred))
            .collect())
    }

    /// Fetches combined, deduplicated list of Owned, Organization, and Starred repos for the
    /// "Clone from GitHub" browser in parallel.
    pub fn list_all_cloneable_repos(&self, current_login: &str) -> CoreResult<Vec<GitHubRepoInfo>> {
        let (user_res, starred_res) = std::thread::scope(|s| {
            let user_handle = s.spawn(|| self.list_user_repos(current_login, 100));
            let starred_handle = s.spawn(|| self.list_starred_repos(60));
            let user_res = user_handle.join().unwrap_or_else(|_| {
                Err(CoreError::network(
                    None,
                    "GitHub user repositories worker panicked",
                ))
            });
            let starred_res = starred_handle.join().ok().and_then(Result::ok);
            (user_res, starred_res)
        });
        let mut repos = user_res?;
        let mut seen: HashSet<String> = repos
            .iter()
            .map(|r| r.full_name.to_ascii_lowercase())
            .collect();
        if let Some(starred) = starred_res {
            for r in starred {
                if seen.insert(r.full_name.to_ascii_lowercase()) {
                    repos.push(r);
                }
            }
        }
        Ok(repos)
    }

    /// Fetches repository metadata (including `fork` flag and `parent` upstream repository).
    pub fn get_repository(&self, owner: &str, repo: &str) -> CoreResult<GitHubRepoInfo> {
        let owner_enc = encode_url_segment(owner);
        let repo_enc = encode_url_segment(repo);
        let val = self.get_json(&format!("/repos/{owner_enc}/{repo_enc}"))?;
        parse_repo_json(&val, GitHubRepoCategory::Owned).ok_or_else(|| CoreError::Serialization {
            context: "parsing repository info".to_string(),
            detail: "missing required fields in GitHub repo JSON".to_string(),
        })
    }

    /// Creates a new GitHub repository (`POST /user/repos` or `POST /orgs/{org}/repos`).
    pub fn create_repository(&self, req: &CreateGitHubRepoRequest) -> CoreResult<GitHubRepoInfo> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(CoreError::invalid_input("repository name cannot be empty"));
        }
        let path = req
            .organization
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(
                || "/user/repos".to_string(),
                |org| format!("/orgs/{}/repos", encode_url_segment(org)),
            );
        let payload = json!({
            "name": name,
            "description": req.description.as_deref().unwrap_or(""),
            "private": req.private,
            "auto_init": false,
        });
        let val = self.post_json(&path, &payload)?;
        parse_repo_json(&val, GitHubRepoCategory::Owned).ok_or_else(|| CoreError::Serialization {
            context: "parsing created GitHub repository".to_string(),
            detail: "missing required fields in response".to_string(),
        })
    }

    /// Syncs a fork branch with its upstream parent repository via GitHub's
    /// `POST /repos/{owner}/{repo}/merge-upstream` endpoint.
    pub fn sync_fork(&self, owner: &str, repo: &str, branch: &str) -> CoreResult<SyncForkResult> {
        let owner_enc = encode_url_segment(owner);
        let repo_enc = encode_url_segment(repo);
        let payload = json!({ "branch": branch.trim() });
        let val = self.post_json(
            &format!("/repos/{owner_enc}/{repo_enc}/merge-upstream"),
            &payload,
        )?;
        Ok(SyncForkResult {
            message: val
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Successfully synced fork with upstream.")
                .to_string(),
            merge_type: val
                .get("merge_type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("fast-forward")
                .to_string(),
            base_branch: val
                .get("base_branch")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(branch)
                .to_string(),
        })
    }

    /// Lists Pull Requests for `owner/repo` (`state`: `"open"`, `"closed"`, or `"all"`),
    /// following `Link: rel="next"` pagination up to 10 pages.
    pub fn list_pull_requests(
        &self,
        owner: &str,
        repo: &str,
        state: &str,
    ) -> CoreResult<Vec<PullRequestSummary>> {
        let owner_enc = encode_url_segment(owner);
        let repo_enc = encode_url_segment(repo);
        let state_enc = encode_url_segment(state);
        let arr = self.get_json_paginated_array(
            &format!(
                "/repos/{owner_enc}/{repo_enc}/pulls?state={state_enc}&sort=updated&direction=desc&per_page=100"
            ),
            10,
        )?;
        Ok(arr
            .iter()
            .filter_map(|item| parse_pr_summary(item, owner, repo))
            .collect())
    }

    /// Loads full PR detail: PR metadata, paginated changed files, paginated review states, and
    /// head SHA CI checks. Non-fatal sub-request failures are reported in `partial_errors`.
    pub fn get_pull_request_detail(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> CoreResult<PullRequestDetail> {
        let owner_enc = encode_url_segment(owner);
        let repo_enc = encode_url_segment(repo);
        let pr_val = self.get_json(&format!("/repos/{owner_enc}/{repo_enc}/pulls/{number}"))?;
        let mut summary =
            parse_pr_summary(&pr_val, owner, repo).ok_or_else(|| CoreError::Serialization {
                context: format!("parsing PR #{number}"),
                detail: "missing required PR fields".to_string(),
            })?;

        let head_sha = summary.head_sha.clone();
        let files_path = format!("/repos/{owner_enc}/{repo_enc}/pulls/{number}/files?per_page=100");
        let reviews_path =
            format!("/repos/{owner_enc}/{repo_enc}/pulls/{number}/reviews?per_page=100");

        let (files_res, reviews_res, checks_res) = std::thread::scope(|s| {
            let files_handle = s.spawn(|| {
                self.get_json_paginated_array(&files_path, 10)
                    .map(|arr| arr.iter().filter_map(parse_pr_file).collect::<Vec<_>>())
            });
            let reviews_handle = s.spawn(|| {
                self.get_json_paginated_array(&reviews_path, 10)
                    .map(|arr| arr.iter().filter_map(parse_pr_review).collect::<Vec<_>>())
            });
            let checks_handle = s.spawn(|| {
                if head_sha.is_empty() {
                    None
                } else {
                    Some(self.get_commit_ci_status(owner, repo, &head_sha))
                }
            });

            let files_res = files_handle.join().unwrap_or_else(|_| {
                Err(CoreError::network(None, "PR changed-files worker panicked"))
            });
            let reviews_res = reviews_handle
                .join()
                .unwrap_or_else(|_| Err(CoreError::network(None, "PR reviews worker panicked")));
            let checks_res = checks_handle.join().unwrap_or_else(|_| {
                Some(Err(CoreError::network(
                    None,
                    "PR CI checks worker panicked",
                )))
            });
            (files_res, reviews_res, checks_res)
        });

        let mut partial_errors = Vec::new();
        let files = match files_res {
            Ok(items) => items,
            Err(err) => {
                partial_errors.push(format!(
                    "Changed files unavailable: {}",
                    err.user_message_active()
                ));
                Vec::new()
            }
        };
        let reviews = match reviews_res {
            Ok(items) => items,
            Err(err) => {
                partial_errors.push(format!(
                    "Reviews unavailable: {}",
                    err.user_message_active()
                ));
                Vec::new()
            }
        };
        let checks = match checks_res {
            Some(Ok(summary)) => Some(summary),
            Some(Err(err)) => {
                partial_errors.push(format!(
                    "CI checks unavailable: {}",
                    err.user_message_active()
                ));
                None
            }
            None => None,
        };

        summary.review_state = aggregate_review_state(&reviews);
        if let Some(ref c) = checks {
            summary.ci_state = Some(c.state);
        }

        Ok(PullRequestDetail {
            summary,
            files,
            reviews,
            checks,
            partial_errors,
        })
    }

    /// Creates a Pull Request (`POST /repos/{owner}/{repo}/pulls`).
    pub fn create_pull_request(
        &self,
        owner: &str,
        repo: &str,
        req: &CreatePullRequestRequest,
    ) -> CoreResult<PullRequestSummary> {
        let title = req.title.trim();
        if title.is_empty() {
            return Err(CoreError::invalid_input(
                "Pull Request title cannot be empty",
            ));
        }
        let owner_enc = encode_url_segment(owner);
        let repo_enc = encode_url_segment(repo);
        let payload = json!({
            "title": title,
            "body": req.body,
            "head": req.head.trim(),
            "base": req.base.trim(),
            "draft": req.draft,
        });
        let val = self.post_json(&format!("/repos/{owner_enc}/{repo_enc}/pulls"), &payload)?;
        parse_pr_summary(&val, owner, repo).ok_or_else(|| CoreError::Serialization {
            context: "parsing created Pull Request".to_string(),
            detail: "missing required fields in PR response".to_string(),
        })
    }

    /// Fetches GitHub Check Runs / Actions workflow status for a commit SHA or branch name,
    /// following `Link: rel="next"` pagination up to 5 pages.
    pub fn get_commit_ci_status(
        &self,
        owner: &str,
        repo: &str,
        git_ref: &str,
    ) -> CoreResult<CiStatusSummary> {
        let trimmed = git_ref.trim();
        let owner_enc = encode_url_segment(owner);
        let repo_enc = encode_url_segment(repo);
        let ref_enc = encode_url_segment(trimmed);
        let path =
            format!("/repos/{owner_enc}/{repo_enc}/commits/{ref_enc}/check-runs?per_page=50");
        let mut url = format!("{}{}", self.api_base, path);
        let mut seen = HashSet::new();
        let mut runs = Vec::new();

        for _ in 0..5 {
            if !seen.insert(url.clone()) {
                break;
            }
            let (val, next_link) = self.get_json_with_next_link(&url, &path)?;
            if let Some(arr) = val.get("check_runs").and_then(serde_json::Value::as_array) {
                runs.extend(arr.iter().filter_map(parse_check_run));
            }
            match next_link {
                Some(next) => url = next,
                None => break,
            }
        }

        let actions_url = format!("{}/{owner_enc}/{repo_enc}/actions", self.web_base);
        Ok(aggregate_ci_status(trimmed, runs, actions_url))
    }
}

/// Extracts the `rel="next"` URL from a GitHub HTTP `Link` header if it stays under `api_base`
/// (preventing cross-origin credential leakage).
fn parse_next_link(header: &str, api_base: &str) -> Option<String> {
    let base = api_base.trim_end_matches('/');
    for part in header.split(',') {
        let mut segments = part.split(';');
        let raw_url = segments.next()?.trim();
        let is_next = segments.any(|param| {
            let trimmed = param.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                k.trim().eq_ignore_ascii_case("rel")
                    && v.trim().trim_matches('"').eq_ignore_ascii_case("next")
            } else {
                false
            }
        });
        if !is_next {
            continue;
        }
        let url = raw_url.strip_prefix('<')?.strip_suffix('>')?.trim();
        let same_origin = url
            .strip_prefix(base)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/') || rest.starts_with('?'));
        if same_origin {
            return Some(url.to_string());
        }
    }
    None
}

/// Aggregates raw [`CheckRunInfo`] items into a single [`CiStatusSummary`] with counts and
/// priority order (`Failure > Running > Success > Neutral > None`).
pub fn aggregate_ci_status(
    git_ref: &str,
    runs: Vec<CheckRunInfo>,
    actions_url: String,
) -> CiStatusSummary {
    let mut passed_count = 0usize;
    let mut running_count = 0usize;
    let mut failed_count = 0usize;

    for run in &runs {
        match run.state() {
            CiAggregateState::Success => passed_count += 1,
            CiAggregateState::Running => running_count += 1,
            CiAggregateState::Failure => failed_count += 1,
            CiAggregateState::Neutral | CiAggregateState::None => {}
        }
    }

    let state = if runs.is_empty() {
        CiAggregateState::None
    } else if failed_count > 0 {
        CiAggregateState::Failure
    } else if running_count > 0 {
        CiAggregateState::Running
    } else if passed_count > 0 {
        CiAggregateState::Success
    } else {
        CiAggregateState::Neutral
    };

    CiStatusSummary {
        git_ref: git_ref.to_string(),
        state,
        total_count: runs.len(),
        passed_count,
        running_count,
        failed_count,
        runs,
        actions_url,
    }
}

/// Filters a slice of Pull Requests according to the selected [`PrFilter`] and logged-in username.
pub fn filter_pull_requests<'a>(
    prs: &'a [PullRequestSummary],
    filter: PrFilter,
    current_login: Option<&str>,
) -> Vec<&'a PullRequestSummary> {
    let login = current_login.unwrap_or("").trim();
    prs.iter()
        .filter(|pr| match filter {
            PrFilter::AllOpen => true,
            PrFilter::Drafts => pr.draft,
            PrFilter::CreatedByMe => !login.is_empty() && pr.author.eq_ignore_ascii_case(login),
            PrFilter::AssignedToMe => {
                !login.is_empty() && pr.assignees.iter().any(|a| a.eq_ignore_ascii_case(login))
            }
            PrFilter::ReviewRequested => {
                !login.is_empty()
                    && pr
                        .requested_reviewers
                        .iter()
                        .any(|r| r.eq_ignore_ascii_case(login))
            }
        })
        .collect()
}

/// Loads the repository's Pull Request template if one exists (`.github/PULL_REQUEST_TEMPLATE.md`
/// and standard GitHub fallback locations).
pub fn load_pull_request_template(repo_path: &Path) -> Option<String> {
    let direct_candidates = [
        ".github/PULL_REQUEST_TEMPLATE.md",
        ".github/pull_request_template.md",
        "docs/PULL_REQUEST_TEMPLATE.md",
        "docs/pull_request_template.md",
        "PULL_REQUEST_TEMPLATE.md",
        "pull_request_template.md",
    ];
    for rel in direct_candidates {
        let full = repo_path.join(rel);
        if full.is_file()
            && let Ok(content) = std::fs::read_to_string(&full)
            && !content.trim().is_empty()
        {
            return Some(content);
        }
    }

    // Fallback: first `.md` file inside `.github/PULL_REQUEST_TEMPLATE/`.
    let dir = repo_path.join(".github").join("PULL_REQUEST_TEMPLATE");
    if dir.is_dir()
        && let Ok(entries) = std::fs::read_dir(&dir)
    {
        let mut md_files: Vec<_> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
            })
            .collect();
        md_files.sort();
        for p in md_files {
            if let Ok(content) = std::fs::read_to_string(&p)
                && !content.trim().is_empty()
            {
                return Some(content);
            }
        }
    }

    None
}

/// Publishing needs a free `origin` and no existing GitHub remote, regardless of its name.
/// Resolves SSH aliases locally, without contacting GitHub or requiring an account.
pub fn check_github_publish_remotes(remotes: &[RemoteInfo]) -> CoreResult<()> {
    if remotes.iter().any(|remote| remote.name == "origin") {
        return Err(CoreError::invalid_input("remote `origin` already exists"));
    }
    if !remotes.is_empty() {
        let aliases = SshHostAliasMap::load_default();
        for remote in remotes {
            for url in [&remote.fetch_url, &remote.push_url] {
                if parse_github_remote_url(url, &remote.name, &aliases).is_some() {
                    return Err(CoreError::invalid_input(format!(
                        "GitHub remote `{}` already exists",
                        remote.name
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Publishes a local Git repository to GitHub in 1 click:
/// 1. Checks for an existing `origin` or GitHub remote before creating any remote repo.
/// 2. Creates the remote GitHub repository (Public or Private).
/// 3. Adds the `origin` remote.
/// 4. Pushes the active branch with `-u origin <branch>`.
pub fn publish_local_repo_to_github(
    repo_path: &Path,
    client: &GitHubClient,
    req: &CreateGitHubRepoRequest,
    use_ssh: bool,
) -> CoreResult<PublishedRepoOutcome> {
    check_github_publish_remotes(&list_remotes(repo_path)?)?;

    let created = client.create_repository(req)?;
    let remote_url = if use_ssh && !created.ssh_url.is_empty() {
        created.ssh_url.clone()
    } else {
        created.clone_url.clone()
    };

    // Detect active branch name
    let branch_out = GitCommand::new(Some(repo_path))
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .run_checked()?;
    let active_branch = branch_out.stdout_lossy().trim().to_string();
    let push_branch = if active_branch.is_empty() || active_branch == "HEAD" {
        created.default_branch.clone()
    } else {
        active_branch
    };

    GitCommand::new(Some(repo_path))
        .args(["remote", "add", "origin", &remote_url])
        .run_checked()?;

    // Push if there is at least one commit on HEAD.
    let has_head_commit = GitCommand::new(Some(repo_path))
        .args(["rev-parse", "--verify", "HEAD"])
        .run_checked()
        .is_ok();
    if has_head_commit {
        GitCommand::new(Some(repo_path))
            .args(["push", "-u", "origin", &push_branch])
            .run_checked()?;
    }

    Ok(PublishedRepoOutcome {
        repo: created,
        remote_url,
        pushed_branch: push_branch,
    })
}

/// Ensures the local fork repo has an `upstream` remote pointing at its parent repo.
pub fn ensure_upstream_remote_for_fork(
    repo_path: &Path,
    parent: &GitHubRepoParent,
    use_ssh: bool,
) -> CoreResult<String> {
    let url = if use_ssh && !parent.ssh_url.is_empty() {
        parent.ssh_url.clone()
    } else {
        parent.clone_url.clone()
    };
    let has_upstream = GitCommand::new(Some(repo_path))
        .args(["remote", "get-url", "upstream"])
        .run_checked()
        .is_ok();
    if !has_upstream {
        GitCommand::new(Some(repo_path))
            .args(["remote", "add", "upstream", &url])
            .run_checked()?;
    }
    Ok(url)
}

/// Strictly sanitizes a Pull Request head ref into a valid Git branch name suffix, removing
/// `..` sequences, trailing `.lock`, leading/trailing dots or dashes, and disallowed characters.
fn sanitize_pr_branch_slug(head_ref: &str) -> String {
    let mut slug: String = head_ref
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    while slug.contains("..") {
        slug = slug.replace("..", "-");
    }
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    slug = slug.chars().take(48).collect();
    loop {
        let prev_len = slug.len();
        slug = slug.trim_end_matches(['-', '.', '_']).to_string();
        if slug.len() >= 5 && slug[slug.len() - 5..].eq_ignore_ascii_case(".lock") {
            slug.truncate(slug.len() - 5);
        }
        slug = slug.trim_start_matches(['-', '.', '_']).to_string();
        if slug.len() == prev_len {
            break;
        }
    }
    slug
}

/// Checks out a GitHub Pull Request locally (including fork PRs!) by fetching
/// `refs/pull/<id>/head` into `FETCH_HEAD` and creating or fast-forwarding
/// `refs/heads/pr/<id>-<slug>` without force-overwriting diverged local commits.
pub fn checkout_pull_request_locally(
    repo_path: &Path,
    remote_name: &str,
    pr_number: u64,
    head_ref: &str,
) -> CoreResult<String> {
    let remote = if remote_name.trim().is_empty() {
        "origin"
    } else {
        remote_name.trim()
    };
    let slug = sanitize_pr_branch_slug(head_ref);
    let local_branch = if slug.is_empty() {
        format!("pr/{pr_number}")
    } else {
        format!("pr/{pr_number}-{slug}")
    };
    let fetch_ref = format!("refs/pull/{pr_number}/head");

    GitCommand::new(Some(repo_path))
        .args(["fetch", remote, &fetch_ref])
        .run_checked()?;

    let full_local_ref = format!("refs/heads/{local_branch}");
    let branch_exists = GitCommand::new(Some(repo_path))
        .args(["show-ref", "--verify", "--quiet", &full_local_ref])
        .output()?
        .success();

    if !branch_exists {
        GitCommand::new(Some(repo_path))
            .args(["checkout", "-b", &local_branch, "FETCH_HEAD"])
            .run_checked()?;
        return Ok(local_branch);
    }

    // Only advance an existing local PR branch if it is strictly fast-forwardable to `FETCH_HEAD`
    // so local commits on `pr/<id>-...` are never silently destroyed.
    let can_ff = GitCommand::new(Some(repo_path))
        .args(["merge-base", "--is-ancestor", &full_local_ref, "FETCH_HEAD"])
        .output()?
        .success();
    if !can_ff {
        return Err(CoreError::invalid_input(format!(
            "local branch `{local_branch}` already exists and has local commits that differ from PR #{pr_number}; rename or delete it before checking out again"
        )));
    }

    let current_branch = GitCommand::new(Some(repo_path))
        .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
        .output()
        .ok()
        .filter(crate::git_cli::GitOutput::success)
        .map(|o| o.stdout_lossy().trim().to_string());

    if current_branch.as_deref() == Some(local_branch.as_str()) {
        GitCommand::new(Some(repo_path))
            .args(["merge", "--ff-only", "FETCH_HEAD"])
            .run_checked()?;
    } else {
        GitCommand::new(Some(repo_path))
            .args(["branch", "-f", &local_branch, "FETCH_HEAD"])
            .run_checked()?;
        GitCommand::new(Some(repo_path))
            .args(["checkout", &local_branch])
            .run_checked()?;
    }
    Ok(local_branch)
}

fn parse_repo_json(
    val: &serde_json::Value,
    category: GitHubRepoCategory,
) -> Option<GitHubRepoInfo> {
    let full_name = val.get("full_name")?.as_str()?.to_string();
    let name = val.get("name")?.as_str()?.to_string();
    let owner = val
        .get("owner")
        .and_then(|o| o.get("login"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| full_name.split('/').next().unwrap_or(""))
        .to_string();

    let parent = val.get("parent").and_then(|p| {
        let p_full = p.get("full_name")?.as_str()?.to_string();
        let p_name = p.get("name")?.as_str()?.to_string();
        let p_owner = p
            .get("owner")
            .and_then(|o| o.get("login"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| p_full.split('/').next().unwrap_or(""))
            .to_string();
        Some(GitHubRepoParent {
            full_name: p_full,
            owner: p_owner,
            name: p_name,
            default_branch: p
                .get("default_branch")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("main")
                .to_string(),
            clone_url: p
                .get("clone_url")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string(),
            ssh_url: p
                .get("ssh_url")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string(),
            html_url: p
                .get("html_url")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
    });

    Some(GitHubRepoInfo {
        id: val
            .get("id")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        full_name,
        owner,
        name,
        description: val
            .get("description")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        private: val
            .get("private")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        fork: val
            .get("fork")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        default_branch: val
            .get("default_branch")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("main")
            .to_string(),
        clone_url: val
            .get("clone_url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        ssh_url: val
            .get("ssh_url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        html_url: val
            .get("html_url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        stargazers_count: val
            .get("stargazers_count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        updated_at: val
            .get("updated_at")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        parent,
        category,
    })
}

#[allow(clippy::too_many_lines)]
fn parse_pr_summary(
    val: &serde_json::Value,
    base_owner: &str,
    base_repo: &str,
) -> Option<PullRequestSummary> {
    let number = val.get("number")?.as_u64()?;
    let title = val.get("title")?.as_str()?.to_string();
    let head = val.get("head");
    let base = val.get("base");
    let head_repo_full_name = head
        .and_then(|h| h.get("repo"))
        .and_then(|r| r.get("full_name"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let expected_base = format!("{base_owner}/{base_repo}");
    let is_fork_pr = head_repo_full_name
        .as_deref()
        .is_some_and(|h| !h.eq_ignore_ascii_case(&expected_base));

    let labels = val
        .get("labels")
        .and_then(serde_json::Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(|l| {
                    Some(PrLabel {
                        name: l.get("name")?.as_str()?.to_string(),
                        color_hex: l
                            .get("color")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("6366f1")
                            .to_string(),
                    })
                })
                .collect()
        });

    let assignees = val
        .get("assignees")
        .and_then(serde_json::Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(|u| {
                    u.get("login")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        });

    let requested_reviewers = val
        .get("requested_reviewers")
        .and_then(serde_json::Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(|u| {
                    u.get("login")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        });

    Some(PullRequestSummary {
        number,
        title,
        state: val
            .get("state")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("open")
            .to_string(),
        draft: val
            .get("draft")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        author: val
            .get("user")
            .and_then(|u| u.get("login"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
        head_ref: head
            .and_then(|h| h.get("ref"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        head_sha: head
            .and_then(|h| h.get("sha"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        head_repo_full_name,
        is_fork_pr,
        base_ref: base
            .and_then(|b| b.get("ref"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("main")
            .to_string(),
        html_url: val
            .get("html_url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        updated_at: val
            .get("updated_at")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        labels,
        assignees,
        requested_reviewers,
        body: val
            .get("body")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        review_state: PrReviewState::Pending,
        ci_state: None,
        additions: val
            .get("additions")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        deletions: val
            .get("deletions")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        changed_files_count: val
            .get("changed_files")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
    })
}

fn parse_pr_file(val: &serde_json::Value) -> Option<PullRequestFile> {
    Some(PullRequestFile {
        filename: val.get("filename")?.as_str()?.to_string(),
        previous_filename: val
            .get("previous_filename")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        status: val
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("modified")
            .to_string(),
        additions: val
            .get("additions")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        deletions: val
            .get("deletions")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        changes: val
            .get("changes")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        patch: val
            .get("patch")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
    })
}

fn parse_pr_review(val: &serde_json::Value) -> Option<PrReviewEntry> {
    let raw_state = val.get("state")?.as_str()?;
    let state = match raw_state {
        "APPROVED" => PrReviewState::Approved,
        "CHANGES_REQUESTED" => PrReviewState::ChangesRequested,
        "COMMENTED" => PrReviewState::Commented,
        _ => PrReviewState::Pending,
    };
    Some(PrReviewEntry {
        author: val
            .get("user")
            .and_then(|u| u.get("login"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("reviewer")
            .to_string(),
        state,
        body: val
            .get("body")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        submitted_at: val
            .get("submitted_at")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
    })
}

fn aggregate_review_state(reviews: &[PrReviewEntry]) -> PrReviewState {
    // Track latest decisive state per reviewer.
    let mut latest: std::collections::HashMap<&str, PrReviewState> =
        std::collections::HashMap::new();
    for r in reviews {
        if matches!(
            r.state,
            PrReviewState::Approved | PrReviewState::ChangesRequested
        ) {
            latest.insert(r.author.as_str(), r.state);
        }
    }
    if latest
        .values()
        .any(|s| *s == PrReviewState::ChangesRequested)
    {
        PrReviewState::ChangesRequested
    } else if latest.values().any(|s| *s == PrReviewState::Approved) {
        PrReviewState::Approved
    } else if reviews.iter().any(|r| r.state == PrReviewState::Commented) {
        PrReviewState::Commented
    } else {
        PrReviewState::Pending
    }
}

fn parse_check_run(val: &serde_json::Value) -> Option<CheckRunInfo> {
    Some(CheckRunInfo {
        id: val
            .get("id")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        name: val.get("name")?.as_str()?.to_string(),
        status: val
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("completed")
            .to_string(),
        conclusion: val
            .get("conclusion")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        html_url: val
            .get("html_url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        app_name: val
            .get("app")
            .and_then(|a| a.get("name"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        summary_title: val
            .get("output")
            .and_then(|o| o.get("title"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    use crate::proxy::read_http_request;

    use super::*;

    #[test]
    fn mock_github_api_covers_repos_fork_sync_prs_and_ci() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock api");
        let port = listener.local_addr().expect("addr").port();
        let base = format!("http://127.0.0.1:{port}");

        let server = thread::spawn(move || {
            for _ in 0..9 {
                let (mut stream, _) = listener.accept().expect("accept");
                let req = read_http_request(&mut stream);
                let first_line = req.lines().next().unwrap_or("");

                let body = if first_line.starts_with("GET /user/repos") {
                    r#"[{"id":1,"full_name":"alex/gitrust","name":"gitrust","owner":{"login":"alex","type":"User"},"private":false,"fork":true,"default_branch":"main","clone_url":"https://github.com/alex/gitrust.git","ssh_url":"git@github.com:alex/gitrust.git","html_url":"https://github.com/alex/gitrust","stargazers_count":42,"updated_at":"2026-12-09T10:00:00Z"},{"id":2,"full_name":"acme/core","name":"core","owner":{"login":"acme","type":"Organization"},"private":true,"fork":false,"default_branch":"main","clone_url":"https://github.com/acme/core.git","ssh_url":"git@github.com:acme/core.git","html_url":"https://github.com/acme/core","stargazers_count":5,"updated_at":"2026-12-08T10:00:00Z"}]"#
                } else if first_line.starts_with("GET /user/starred") {
                    r#"[{"id":3,"full_name":"rust-lang/rust","name":"rust","owner":{"login":"rust-lang","type":"Organization"},"private":false,"fork":false,"default_branch":"master","clone_url":"https://github.com/rust-lang/rust.git","ssh_url":"git@github.com:rust-lang/rust.git","html_url":"https://github.com/rust-lang/rust","stargazers_count":100000,"updated_at":"2026-12-09T09:00:00Z"}]"#
                } else if first_line.starts_with("GET /repos/alex/gitrust ") {
                    r#"{"id":1,"full_name":"alex/gitrust","name":"gitrust","owner":{"login":"alex","type":"User"},"private":false,"fork":true,"default_branch":"main","clone_url":"https://github.com/alex/gitrust.git","ssh_url":"git@github.com:alex/gitrust.git","html_url":"https://github.com/alex/gitrust","stargazers_count":42,"updated_at":"2026-12-09T10:00:00Z","parent":{"full_name":"upstream-org/gitrust","name":"gitrust","owner":{"login":"upstream-org"},"default_branch":"main","clone_url":"https://github.com/upstream-org/gitrust.git","ssh_url":"git@github.com:upstream-org/gitrust.git","html_url":"https://github.com/upstream-org/gitrust"}}"#
                } else if first_line.starts_with("POST /repos/alex/gitrust/merge-upstream") {
                    r#"{"message":"Successfully fetched and fast-forwarded from upstream.","merge_type":"fast-forward","base_branch":"upstream-org:main"}"#
                } else if first_line.starts_with("GET /repos/alex/gitrust/pulls?state=open") {
                    r###"[{"number":42,"title":"feat(github): add PR workflow","state":"open","draft":false,"user":{"login":"alex"},"head":{"ref":"feat/pr-workflow","sha":"deadbeef1234","repo":{"full_name":"contrib/gitrust"}},"base":{"ref":"main"},"html_url":"https://github.com/alex/gitrust/pull/42","updated_at":"2026-12-09T11:00:00Z","labels":[{"name":"enhancement","color":"3b82f6"}],"assignees":[{"login":"alex"}],"requested_reviewers":[{"login":"alice"}],"body":"## Summary\n- [x] Done"}]"###
                } else if first_line.starts_with("GET /repos/alex/gitrust/pulls/42 ") {
                    r###"{"number":42,"title":"feat(github): add PR workflow","state":"open","draft":false,"user":{"login":"alex"},"head":{"ref":"feat/pr-workflow","sha":"deadbeef1234","repo":{"full_name":"contrib/gitrust"}},"base":{"ref":"main"},"html_url":"https://github.com/alex/gitrust/pull/42","updated_at":"2026-12-09T11:00:00Z","labels":[{"name":"enhancement","color":"3b82f6"}],"assignees":[{"login":"alex"}],"requested_reviewers":[{"login":"alice"}],"body":"## Summary\n- [x] Done","additions":120,"deletions":15,"changed_files":2}"###
                } else if first_line.starts_with("GET /repos/alex/gitrust/pulls/42/files") {
                    r#"[{"filename":"src/lib.rs","status":"modified","additions":10,"deletions":2,"changes":12,"patch":"@@ -1,2 +1,3 @@\n fn main() {}\n+fn helper() {}"}]"#
                } else if first_line.starts_with("GET /repos/alex/gitrust/pulls/42/reviews") {
                    r#"[{"user":{"login":"alice"},"state":"APPROVED","body":"LGTM","submitted_at":"2026-12-09T12:00:00Z"}]"#
                } else {
                    r#"{"check_runs":[{"id":1,"name":"cargo test (windows)","status":"completed","conclusion":"success","html_url":"https://github.com/alex/gitrust/actions/runs/1","app":{"name":"GitHub Actions"}},{"id":2,"name":"clippy","status":"in_progress","conclusion":null,"html_url":"https://github.com/alex/gitrust/actions/runs/2","app":{"name":"GitHub Actions"}}]}"#
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let client = GitHubClient::with_api_base(base, Some("ghp_test".to_string()));
        let repos = client.list_all_cloneable_repos("alex").expect("list repos");
        assert_eq!(repos.len(), 3);
        assert_eq!(repos[0].category, GitHubRepoCategory::Owned);
        assert_eq!(repos[1].category, GitHubRepoCategory::Organization);
        assert_eq!(repos[2].category, GitHubRepoCategory::Starred);

        let info = client.get_repository("alex", "gitrust").expect("get repo");
        assert!(info.fork);
        assert_eq!(
            info.parent.as_ref().map(|p| p.full_name.as_str()),
            Some("upstream-org/gitrust")
        );

        let sync = client
            .sync_fork("alex", "gitrust", "main")
            .expect("sync fork");
        assert_eq!(sync.merge_type, "fast-forward");

        let prs = client
            .list_pull_requests("alex", "gitrust", "open")
            .expect("list prs");
        assert_eq!(prs.len(), 1);
        assert!(prs[0].is_fork_pr);
        assert_eq!(
            filter_pull_requests(&prs, PrFilter::AssignedToMe, Some("alex")).len(),
            1
        );
        assert_eq!(
            filter_pull_requests(&prs, PrFilter::ReviewRequested, Some("alice")).len(),
            1
        );
        assert_eq!(
            filter_pull_requests(&prs, PrFilter::Drafts, Some("alex")).len(),
            0
        );

        let detail = client
            .get_pull_request_detail("alex", "gitrust", 42)
            .expect("pr detail");
        assert_eq!(detail.summary.review_state, PrReviewState::Approved);
        assert_eq!(detail.files.len(), 1);
        assert_eq!(detail.summary.ci_state, Some(CiAggregateState::Running));

        server.join().expect("join server");
    }

    #[test]
    fn loads_pr_template_and_parses_markdown_and_checks_out_pr_ref() {
        let root = std::env::temp_dir().join(format!("gitrust_pr_api_{}", std::process::id()));
        let bare = root.join("remote.git");
        let work = root.join("work");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&bare).expect("mkdir bare");
        std::fs::create_dir_all(&work).expect("mkdir work");

        GitCommand::new(Some(&bare))
            .args(["init", "--bare"])
            .run_checked()
            .expect("bare init");
        GitCommand::new(Some(&work))
            .args(["init"])
            .run_checked()
            .expect("work init");
        GitCommand::new(Some(&work))
            .args(["config", "user.name", "Tester"])
            .run_checked()
            .expect("name");
        GitCommand::new(Some(&work))
            .args(["config", "user.email", "t@example.com"])
            .run_checked()
            .expect("email");

        let tmpl_dir = work.join(".github");
        std::fs::create_dir_all(&tmpl_dir).expect("mkdir .github");
        std::fs::write(
            tmpl_dir.join("PULL_REQUEST_TEMPLATE.md"),
            "## Summary\n- [ ] Added tests\n> Note\n```rust\nfn ok() {}\n```\n",
        )
        .expect("write template");

        let loaded = load_pull_request_template(&work).expect("load PR template");
        let doc = crate::markdown::parse_document(&loaded, true);
        assert!(matches!(
            doc.blocks[0],
            crate::markdown::Block::Heading { level: 2, .. }
        ));
        assert!(doc.blocks.iter().any(|b| matches!(
            b,
            crate::markdown::Block::Code { language, .. } if language == "rust"
        )));

        // Commit, push `main`, and simulate a GitHub `refs/pull/7/head` ref on bare remote.
        GitCommand::new(Some(&work))
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::new(Some(&work))
            .args(["commit", "-m", "init"])
            .run_checked()
            .expect("commit");
        GitCommand::new(Some(&work))
            .args(["remote", "add", "origin", &bare.to_string_lossy()])
            .run_checked()
            .expect("remote add");
        GitCommand::new(Some(&work))
            .args(["push", "origin", "HEAD:refs/pull/7/head"])
            .run_checked()
            .expect("push pr ref");

        let local_br = checkout_pull_request_locally(&work, "origin", 7, "feat/fork-pr")
            .expect("checkout pr locally");
        assert_eq!(local_br, "pr/7-feat-fork-pr");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn percent_encodes_special_chars_in_github_api_url_segments() {
        assert_eq!(
            encode_url_segment("feat/ci#1?x=1%20a b"),
            "feat%2Fci%231%3Fx%3D1%2520a%20b"
        );
        assert_eq!(encode_url_segment("my-org_1.2~ok"), "my-org_1.2~ok");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        let seen_paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_server = std::sync::Arc::clone(&seen_paths);

        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept");
                let req = read_http_request(&mut stream);
                let first_line = req.lines().next().unwrap_or("").to_string();
                let body = if first_line.contains("/check-runs") {
                    r#"{"total_count":0,"check_runs":[]}"#
                } else {
                    r#"{"id":1,"full_name":"org/repo","name":"repo","owner":{"login":"org"},"private":false,"fork":false,"default_branch":"main","clone_url":"https://github.com/org/repo.git","ssh_url":"git@github.com:org/repo.git","html_url":"https://github.com/org/repo","stargazers_count":0,"updated_at":"2026-01-01T00:00:00Z"}"#
                };
                seen_server.lock().unwrap().push(first_line);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).expect("write resp");
            }
        });

        let client = GitHubClient::with_api_base(format!("http://{addr}"), None);
        let ci = client
            .get_commit_ci_status("my org", "repo#1", "feat/ci#1?q=1%20")
            .expect("ci status");
        assert!(ci.actions_url.ends_with("/my%20org/repo%231/actions"));

        let _ = client
            .create_repository(&CreateGitHubRepoRequest {
                name: "demo".to_string(),
                description: None,
                private: true,
                organization: Some("evil/../../user".to_string()),
            })
            .expect("create repo");

        server.join().expect("server");
        let lines = seen_paths.lock().unwrap();
        assert!(
            lines[0].starts_with(
                "GET /repos/my%20org/repo%231/commits/feat%2Fci%231%3Fq%3D1%2520/check-runs?per_page=50 "
            ),
            "unexpected CI request line: {}",
            lines[0]
        );
        assert!(
            lines[1].starts_with("POST /orgs/evil%2F..%2F..%2Fuser/repos "),
            "unexpected org request line: {}",
            lines[1]
        );
    }

    #[test]
    fn paginates_link_next_headers_and_surfaces_pr_detail_partial_errors() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");
        let base_srv = base.clone();

        // Cross-origin `Link: next` must be ignored so Bearer tokens never leak.
        assert_eq!(
            parse_next_link(
                r#"<https://evil.example/user/repos?page=2>; rel="next""#,
                &base
            ),
            None
        );
        assert_eq!(
            parse_next_link(
                &format!(
                    r#"<{base}/user/repos?page=2>; rel="next", <{base}/user/repos?page=5>; rel="last""#
                ),
                &base
            ),
            Some(format!("{base}/user/repos?page=2"))
        );

        let server = thread::spawn(move || {
            for _ in 0..6 {
                let (mut stream, _) = listener.accept().expect("accept");
                let req = read_http_request(&mut stream);
                let first_line = req.lines().next().unwrap_or("");

                let (status, extra_hdr, body) = if first_line.starts_with("GET /user/repos?")
                    && !first_line.contains("page=2")
                {
                    (
                        "200 OK",
                        format!("Link: <{base_srv}/user/repos?page=2>; rel=\"next\"\r\n"),
                        r#"[{"id":1,"full_name":"alex/r1","name":"r1","owner":{"login":"alex","type":"User"},"private":false,"fork":false,"default_branch":"main","clone_url":"https://github.com/alex/r1.git","ssh_url":"git@github.com:alex/r1.git","html_url":"https://github.com/alex/r1","stargazers_count":1,"updated_at":"2026-12-09T10:00:00Z"}]"#,
                    )
                } else if first_line.starts_with("GET /user/repos?page=2") {
                    (
                        "200 OK",
                        String::new(),
                        r#"[{"id":2,"full_name":"alex/r2","name":"r2","owner":{"login":"alex","type":"User"},"private":false,"fork":false,"default_branch":"main","clone_url":"https://github.com/alex/r2.git","ssh_url":"git@github.com:alex/r2.git","html_url":"https://github.com/alex/r2","stargazers_count":2,"updated_at":"2026-12-09T09:00:00Z"}]"#,
                    )
                } else if first_line.starts_with("GET /repos/alex/r1/pulls/9 ") {
                    (
                        "200 OK",
                        String::new(),
                        r#"{"number":9,"title":"Partial failure PR","state":"open","draft":false,"user":{"login":"alex"},"head":{"ref":"feat/p","sha":"abc1234","repo":{"full_name":"alex/r1"}},"base":{"ref":"main"},"html_url":"https://github.com/alex/r1/pull/9","updated_at":"2026-12-09T11:00:00Z","body":""}"#,
                    )
                } else if first_line.starts_with("GET /repos/alex/r1/pulls/9/files") {
                    (
                        "500 Internal Server Error",
                        String::new(),
                        r#"{"message":"files boom"}"#,
                    )
                } else if first_line.starts_with("GET /repos/alex/r1/pulls/9/reviews") {
                    ("200 OK", String::new(), "[]")
                } else {
                    (
                        "500 Internal Server Error",
                        String::new(),
                        r#"{"message":"checks boom"}"#,
                    )
                };

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let client = GitHubClient::with_api_base(base, Some("ghp_test".to_string()));
        let repos = client.list_user_repos("alex", 1).expect("paginated repos");
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].full_name, "alex/r1");
        assert_eq!(repos[1].full_name, "alex/r2");

        let detail = client
            .get_pull_request_detail("alex", "r1", 9)
            .expect("detail with partial errors");
        assert_eq!(detail.files.len(), 0);
        assert_eq!(detail.checks, None);
        assert_eq!(
            detail.partial_errors.len(),
            2,
            "expected files & checks partial errors, got: {:?}",
            detail.partial_errors
        );

        server.join().expect("server");
    }

    #[test]
    fn sanitizes_pr_slugs_protects_diverged_pr_branch_and_guards_existing_origin() {
        assert_eq!(sanitize_pr_branch_slug("feat..evil.lock"), "feat-evil");
        assert_eq!(sanitize_pr_branch_slug("..foo.LOCK.."), "foo");
        assert_eq!(sanitize_pr_branch_slug(".lock"), "");
        assert_eq!(sanitize_pr_branch_slug("feat/a--b/c."), "feat-a-b-c");

        let root = std::env::temp_dir().join(format!("gitrust_pr_safe_{}", std::process::id()));
        let bare = root.join("remote.git");
        let work = root.join("work");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&bare).expect("mkdir bare");
        std::fs::create_dir_all(&work).expect("mkdir work");

        GitCommand::new(Some(&bare))
            .args(["init", "--bare"])
            .run_checked()
            .expect("bare init");
        GitCommand::new(Some(&work))
            .args(["init", "-b", "main"])
            .run_checked()
            .expect("work init");
        GitCommand::new(Some(&work))
            .args(["config", "user.name", "Tester"])
            .run_checked()
            .expect("name");
        GitCommand::new(Some(&work))
            .args(["config", "user.email", "t@example.com"])
            .run_checked()
            .expect("email");
        std::fs::write(work.join("a.txt"), "v1\n").expect("write v1");
        GitCommand::new(Some(&work))
            .args(["add", "."])
            .run_checked()
            .expect("add");
        GitCommand::new(Some(&work))
            .args(["commit", "-m", "v1"])
            .run_checked()
            .expect("commit v1");
        GitCommand::new(Some(&work))
            .args(["remote", "add", "origin", &bare.to_string_lossy()])
            .run_checked()
            .expect("remote add");
        GitCommand::new(Some(&work))
            .args(["push", "origin", "HEAD:refs/pull/12/head"])
            .run_checked()
            .expect("push pr ref");

        // Publish must refuse before touching HTTP when `origin` already exists.
        let dummy_client = GitHubClient::with_api_base("http://127.0.0.1:1", None);
        let pub_err = publish_local_repo_to_github(
            &work,
            &dummy_client,
            &CreateGitHubRepoRequest {
                name: "demo".to_string(),
                description: None,
                private: true,
                organization: None,
            },
            false,
        )
        .expect_err("existing origin must block publish");
        assert!(
            pub_err.to_string().contains("origin"),
            "unexpected error: {pub_err}"
        );

        // Checkout with tricky `..` and `.lock` head_ref succeeds with sanitized name.
        let local_br = checkout_pull_request_locally(&work, "origin", 12, "feat..bad.lock")
            .expect("initial checkout");
        assert_eq!(local_br, "pr/12-feat-bad");

        // Make a local commit on the PR branch so it diverges from `refs/pull/12/head`.
        std::fs::write(work.join("local.txt"), "keep me\n").expect("write local");
        GitCommand::new(Some(&work))
            .args(["add", "."])
            .run_checked()
            .expect("add local");
        GitCommand::new(Some(&work))
            .args(["commit", "-m", "local work"])
            .run_checked()
            .expect("commit local");
        GitCommand::new(Some(&work))
            .args(["checkout", "main"])
            .run_checked()
            .expect("back to main");

        // Re-checking out PR #12 must refuse instead of force-overwriting local work.
        let err = checkout_pull_request_locally(&work, "origin", 12, "feat..bad.lock")
            .expect_err("must refuse overwriting diverged local PR branch");
        assert!(
            err.to_string().contains(&local_br),
            "unexpected checkout error: {err}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
