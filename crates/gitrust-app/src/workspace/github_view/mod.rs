//! GitHub Ecosystem, Pull Requests, CI Actions & Account UI for `CockpitWorkspace`.
//!
//! Organized into focused submodules:
//! - [`auth`]: OAuth Device Flow, PAT/quick login, clone/publish/fork/PR submissions
//! - [`panels`]: CI badge pill, Pull Requests sidebar panel, and PR detail workspace
//! - [`modals`]: GitHub Auth, Clone, Publish, Create PR, CI Checks, and Fork Sync modals

mod auth;
mod modals;
mod panels;
#[cfg(any(feature = "gui", test))]
use std::collections::HashMap;
#[cfg(any(feature = "gui", test))]
use std::time::{Duration, Instant};

#[cfg(feature = "gui")]
use gpui::{Context, Window, px};

#[cfg(feature = "gui")]
use gitrust_core::{
    CiAggregateState, CoreError, DEFAULT_GITHUB_HOST, GitHubAccount, GitHubClient, Locale,
    OsKeyringVault, TokenVault, active_locale, github_branch_url, github_commit_url,
    github_file_line_url, github_repo_url, load_pull_request_template, open_url_in_browser,
    resolve_primary_github_remote, select_account_for_host,
};
#[cfg(any(feature = "gui", test))]
use gitrust_core::{CiStatusSummary, DevicePollOutcome};

#[cfg(feature = "gui")]
use crate::components::overlays::{ActiveOverlay, CommandId, GitHubAuthTab};
#[cfg(feature = "gui")]
use crate::components::status_bar::NoticeLevel;
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::CenterTab;
#[cfg(feature = "gui")]
use crate::workspace::state::AsyncRequestSeqs;

/// Returns `true` when `value` starts with a known GitHub personal/OAuth access token prefix.
/// Used to prevent accidentally saving a secret token into `preferences.toml` as a Device Flow
/// OAuth App Client ID.
#[cfg(any(feature = "gui", test))]
pub(crate) fn looks_like_github_token(value: &str) -> bool {
    const TOKEN_PREFIXES: &[&str] = &["ghp_", "github_pat_", "gho_", "ghu_", "ghs_", "ghr_"];
    let trimmed = value.trim();
    TOKEN_PREFIXES.iter().any(|prefix| {
        trimmed
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    })
}

/// Returns `true` when `overlay` is the GitHub Auth modal on the Device Flow tab with an active
/// flow whose `device_code` matches `expected_device_code`.
#[cfg(any(feature = "gui", test))]
pub(crate) fn is_matching_device_flow_open(
    overlay: Option<&crate::components::overlays::ActiveOverlay>,
    expected_device_code: &str,
) -> bool {
    matches!(
        overlay,
        Some(crate::components::overlays::ActiveOverlay::GitHubAuthDialog {
            tab: crate::components::overlays::GitHubAuthTab::DeviceFlow,
            device_flow: Some(active),
            ..
        }) if active.device_code == expected_device_code
    )
}

/// Pure state machine for OAuth Device Flow polling intervals and transient error retries.
#[cfg(any(feature = "gui", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DevicePollState {
    pub(crate) interval_secs: u64,
    pub(crate) consecutive_errors: u8,
}

#[cfg(any(feature = "gui", test))]
impl DevicePollState {
    pub(crate) fn new(interval_secs: u64) -> Self {
        Self {
            interval_secs: interval_secs.max(5),
            consecutive_errors: 0,
        }
    }
}

#[cfg(any(feature = "gui", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DevicePollTransition {
    Continue,
    Authorize { access_token: String },
    ExpiredOrDenied,
}

/// Computes the next bounded sleep interval before polling GitHub's device token endpoint,
/// returning `None` once the verification deadline has elapsed.
#[cfg(any(feature = "gui", test))]
pub(crate) fn device_flow_sleep_duration(
    interval_secs: u64,
    remaining: Duration,
) -> Option<Duration> {
    let sleep_dur = Duration::from_secs(interval_secs.max(5)).min(remaining);
    (!sleep_dur.is_zero()).then_some(sleep_dur)
}

/// Advances the OAuth Device Flow polling state machine for a single poll response.
#[cfg(any(feature = "gui", test))]
pub(crate) fn step_device_poll<E>(
    state: &mut DevicePollState,
    res: Result<DevicePollOutcome, E>,
) -> Result<DevicePollTransition, E> {
    match res {
        Ok(
            DevicePollOutcome::Pending { interval_secs }
            | DevicePollOutcome::SlowDown { interval_secs },
        ) => {
            state.consecutive_errors = 0;
            state.interval_secs = interval_secs.max(5);
            Ok(DevicePollTransition::Continue)
        }
        Ok(DevicePollOutcome::Authorized { access_token, .. }) => {
            state.consecutive_errors = 0;
            Ok(DevicePollTransition::Authorize { access_token })
        }
        Ok(DevicePollOutcome::Expired | DevicePollOutcome::AccessDenied) => {
            Ok(DevicePollTransition::ExpiredOrDenied)
        }
        Err(e) => {
            state.consecutive_errors = state.consecutive_errors.saturating_add(1);
            if state.consecutive_errors < 3 {
                Ok(DevicePollTransition::Continue)
            } else {
                Err(e)
            }
        }
    }
}

/// Cache TTL for GitHub Actions / Check Runs lookups to stay comfortably within API budgets.
#[cfg(any(feature = "gui", test))]
pub(crate) const CI_STATUS_CACHE_TTL: Duration = Duration::from_secs(60);

#[cfg(any(feature = "gui", test))]
const CI_STATUS_CACHE_MAX_ENTRIES: usize = 256;

#[cfg(any(feature = "gui", test))]
pub(crate) type CiCacheKey = (String, String, String, String);

/// In-memory TTL cache for `(host, owner, repo, git_ref)` CI status summaries.
#[cfg(any(feature = "gui", test))]
#[derive(Debug, Default, Clone)]
pub(crate) struct CiStatusCache {
    entries: HashMap<CiCacheKey, (CiStatusSummary, Instant)>,
}

#[cfg(any(feature = "gui", test))]
impl CiStatusCache {
    pub(crate) fn fresh_snapshot(&self, now: Instant) -> HashMap<CiCacheKey, CiStatusSummary> {
        self.entries
            .iter()
            .filter(|(_, (_, fetched_at))| {
                now.saturating_duration_since(*fetched_at) < CI_STATUS_CACHE_TTL
            })
            .map(|(k, (summary, _))| (k.clone(), summary.clone()))
            .collect()
    }

    pub(crate) fn insert(
        &mut self,
        host: &str,
        owner: &str,
        repo: &str,
        git_ref: &str,
        summary: CiStatusSummary,
        now: Instant,
    ) {
        if self.entries.len() >= CI_STATUS_CACHE_MAX_ENTRIES {
            self.entries
                .retain(|_, (_, ts)| now.saturating_duration_since(*ts) < CI_STATUS_CACHE_TTL);
            if self.entries.len() >= CI_STATUS_CACHE_MAX_ENTRIES
                && let Some(oldest_key) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, (_, ts))| *ts)
                    .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest_key);
            }
        }
        self.entries.insert(
            (
                host.to_string(),
                owner.to_string(),
                repo.to_string(),
                git_ref.to_string(),
            ),
            (summary, now),
        );
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Plans which refs need live CI API calls:
/// - Unauthenticated sessions skip per-commit `top_shas` queries (preserving the 60 req/hr quota).
/// - Authenticated sessions include `active_branch` plus up to `top_shas`, deduplicated.
/// - Any ref with a fresh cached entry (`is_cached(ref) == true`) is skipped.
#[cfg(any(feature = "gui", test))]
pub(crate) fn plan_ci_refs_to_fetch(
    is_authenticated: bool,
    active_branch: &str,
    top_shas: &[String],
    mut is_cached: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let mut planned = Vec::new();
    let trimmed_branch = active_branch.trim();
    if is_authenticated && !trimmed_branch.is_empty() && !is_cached(trimmed_branch) {
        planned.push(trimmed_branch.to_string());
    }
    if is_authenticated {
        for sha in top_shas {
            let trimmed = sha.trim();
            if trimmed.is_empty()
                || planned.iter().any(|existing| existing == trimmed)
                || is_cached(trimmed)
            {
                continue;
            }
            planned.push(trimmed.to_string());
        }
    }
    planned
}

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    pub(crate) fn can_publish_to_github(&self) -> bool {
        self.can_publish_to_github && self.active_github_remote.is_none()
    }

    /// Selects the configured [`GitHubAccount`] metadata for `host` purely from in-memory
    /// preferences (zero OS Keyring I/O on the UI thread).
    pub(crate) fn select_github_account_for_host(&self, host: &str) -> Option<GitHubAccount> {
        let prefs = self.prefs_store.snapshot();
        select_account_for_host(&prefs.github_accounts, host).cloned()
    }

    /// Builds a [`GitHubClient`] by reading the OS credential vault on a background thread.
    /// Must NEVER be called on the GPUI UI thread.
    pub(crate) fn build_github_client_blocking(
        host: &str,
        account: Option<&GitHubAccount>,
    ) -> (Option<GitHubClient>, Option<String>) {
        let token = account.and_then(|acc| OsKeyringVault.get_token(&acc.id).ok().flatten());
        let login = account.map(|a| a.login.clone());
        let client = GitHubClient::new(host, token).ok();
        (client, login)
    }

    /// Resolves the active repository's GitHub remote and asynchronously refreshes repository
    /// fork metadata, open Pull Requests, and CI / GitHub Actions check runs.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn refresh_github_context(&mut self, cx: &mut Context<Self>) {
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.github_context);
        AsyncRequestSeqs::bump(&mut self.async_seqs.github_pr_detail);
        let Some(repo_path) = self.active_real_repo_path() else {
            self.active_github_remote = None;
            self.active_github_repo_info = None;
            self.pull_requests.clear();
            self.selected_pr_number = None;
            self.active_pr_detail = None;
            self.ci_by_ref.clear();
            self.ci_cache.clear();
            self.github_error = None;
            cx.notify();
            return;
        };

        let github_accounts = self.prefs_store.snapshot().github_accounts;
        let active_branch = self
            .active_repo()
            .map_or_else(|| "main".to_string(), |r| r.active_branch.clone());
        let top_shas: Vec<String> = self
            .history
            .commits
            .iter()
            .take(5)
            .map(|c| c.sha.clone())
            .collect();
        let fresh_ci_cache = self.ci_cache.fresh_snapshot(Instant::now());
        let repo_for_check = repo_path.clone();
        self.github_loading_count += 1;
        self.github_error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let remote = resolve_primary_github_remote(&repo_path).ok().flatten()?;
                    let account = select_account_for_host(&github_accounts, &remote.host);
                    let (Some(client), _login) =
                        Self::build_github_client_blocking(&remote.host, account)
                    else {
                        return Some((
                            remote,
                            None,
                            Ok(Vec::new()),
                            std::collections::HashMap::new(),
                            Vec::new(),
                        ));
                    };
                    let host = remote.host.clone();
                    let owner = remote.owner.clone();
                    let repo_name = remote.repo.clone();
                    let is_authenticated = client.is_authenticated();

                    let mut ci_map = std::collections::HashMap::new();
                    if is_authenticated {
                        let branch_key = (
                            host.clone(),
                            owner.clone(),
                            repo_name.clone(),
                            active_branch.clone(),
                        );
                        if let Some(cached) = fresh_ci_cache.get(&branch_key) {
                            ci_map.insert(active_branch.clone(), cached.clone());
                        }
                        for sha in &top_shas {
                            let sha_key =
                                (host.clone(), owner.clone(), repo_name.clone(), sha.clone());
                            if let Some(cached) = fresh_ci_cache.get(&sha_key)
                                && cached.state != CiAggregateState::None
                            {
                                ci_map.insert(sha.clone(), cached.clone());
                            }
                        }
                    }

                    let refs_to_fetch =
                        plan_ci_refs_to_fetch(is_authenticated, &active_branch, &top_shas, |r| {
                            fresh_ci_cache.contains_key(&(
                                host.clone(),
                                owner.clone(),
                                repo_name.clone(),
                                r.to_string(),
                            ))
                        });

                    let (repo_info, prs_res, fetched_ci) = std::thread::scope(|s| {
                        let repo_handle =
                            s.spawn(|| client.get_repository(&owner, &repo_name).ok());
                        let prs_handle =
                            s.spawn(|| client.list_pull_requests(&owner, &repo_name, "open"));
                        let ci_handles: Vec<_> = refs_to_fetch
                            .iter()
                            .map(|git_ref| {
                                let client_ref = &client;
                                let owner_ref = owner.as_str();
                                let repo_ref = repo_name.as_str();
                                let ref_str = git_ref.as_str();
                                s.spawn(move || {
                                    client_ref
                                        .get_commit_ci_status(owner_ref, repo_ref, ref_str)
                                        .ok()
                                        .map(|ci| (ref_str.to_string(), ci))
                                })
                            })
                            .collect();

                        let repo_info = repo_handle.join().unwrap_or(None);
                        let prs_res = prs_handle.join().unwrap_or_else(|_| {
                            Err(CoreError::network(
                                None,
                                "GitHub pull requests worker panicked",
                            ))
                        });
                        let mut fetched = Vec::with_capacity(ci_handles.len());
                        for handle in ci_handles {
                            if let Ok(Some(entry)) = handle.join() {
                                fetched.push(entry);
                            }
                        }
                        (repo_info, prs_res, fetched)
                    });

                    for (git_ref, ci) in &fetched_ci {
                        if git_ref == &active_branch || ci.state != CiAggregateState::None {
                            ci_map.insert(git_ref.clone(), ci.clone());
                        }
                    }
                    Some((remote, repo_info, prs_res, ci_map, fetched_ci))
                })
                .await;

            let _ = this.update(cx, |ws, cx| {
                ws.github_loading_count = ws.github_loading_count.saturating_sub(1);
                if ws.async_seqs.github_context != seq
                    || ws.active_real_repo_path().as_deref() != Some(repo_for_check.as_path())
                {
                    cx.notify();
                    return;
                }
                let Some((remote, repo_info, prs_res, ci_map, fetched_ci)) = outcome else {
                    ws.active_github_remote = None;
                    ws.active_github_repo_info = None;
                    ws.pull_requests.clear();
                    ws.selected_pr_number = None;
                    ws.active_pr_detail = None;
                    ws.ci_by_ref.clear();
                    ws.github_error = None;
                    cx.notify();
                    return;
                };
                let now = Instant::now();
                for (git_ref, summary) in fetched_ci {
                    ws.ci_cache.insert(
                        &remote.host,
                        &remote.owner,
                        &remote.repo,
                        &git_ref,
                        summary,
                        now,
                    );
                }
                let remote_changed = ws.active_github_remote.as_ref() != Some(&remote);
                ws.active_github_remote = Some(remote);
                ws.active_github_repo_info = repo_info;
                if remote_changed {
                    ws.selected_pr_number = None;
                    ws.active_pr_detail = None;
                }
                match prs_res {
                    Ok(prs) => {
                        ws.pull_requests = prs;
                        ws.github_error = None;
                    }
                    Err(e) => {
                        ws.github_error = Some(e.user_message_active());
                    }
                }
                ws.ci_by_ref = ci_map;
                cx.notify();
            });
        })
        .detach();
    }

    /// Loads full detail (Markdown description, labels, reviews, changed files, and CI runs) for
    /// a Pull Request asynchronously and focuses the `PR Diff` center tab.
    pub(crate) fn select_pull_request(&mut self, pr_number: u64, cx: &mut Context<Self>) {
        self.selected_pr_number = Some(pr_number);
        self.selected_pr_file_idx = 0;
        self.center_tab = CenterTab::PrDiff;

        let Some(remote) = self.active_github_remote.clone() else {
            cx.notify();
            return;
        };
        let account = self.select_github_account_for_host(&remote.host);
        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.github_pr_detail);
        let repo_for_check = self.active_real_repo_path();
        let remote_for_check = remote.clone();
        let dark = active_palette().resolved.is_dark();

        self.github_loading_count += 1;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let (Some(client), _) =
                        Self::build_github_client_blocking(&remote.host, account.as_ref())
                    else {
                        return Err(CoreError::InvalidInput {
                            detail: format!("Invalid GitHub host '{}'", remote.host),
                        });
                    };
                    let detail =
                        client.get_pull_request_detail(&remote.owner, &remote.repo, pr_number)?;
                    let md_doc = (!detail.summary.body.trim().is_empty()).then(|| {
                        (
                            dark,
                            gitrust_core::markdown::parse_document(&detail.summary.body, dark),
                        )
                    });
                    Ok((detail, md_doc))
                })
                .await;

            let _ = this.update(cx, |ws, cx| {
                ws.github_loading_count = ws.github_loading_count.saturating_sub(1);
                if ws.async_seqs.github_pr_detail != seq
                    || ws.active_real_repo_path() != repo_for_check
                    || ws.active_github_remote.as_ref() != Some(&remote_for_check)
                {
                    cx.notify();
                    return;
                }
                match res {
                    Ok((detail, md_blocks)) => {
                        if let Some(ref ci) = detail.checks {
                            ws.ci_by_ref
                                .insert(detail.summary.head_sha.clone(), ci.clone());
                        }
                        if let Some(item) =
                            ws.pull_requests.iter_mut().find(|p| p.number == pr_number)
                        {
                            item.review_state = detail.summary.review_state;
                            item.ci_state = detail.summary.ci_state;
                        }
                        if !detail.partial_errors.is_empty() {
                            let msg = detail.partial_errors.join(" · ");
                            ws.status_bar.update(cx, |bar, cx| {
                                bar.push_notice(NoticeLevel::Warning, msg, cx);
                            });
                        }
                        ws.active_pr_markdown = md_blocks;
                        ws.active_pr_detail = Some(detail);
                    }
                    Err(e) => {
                        ws.report_core_error(&e, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Handles all GitHub, PR, CI, and View-on-GitHub commands.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn handle_github_command(
        &mut self,
        cmd: CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let locale = active_locale();
        match cmd {
            CommandId::OpenGitHubAuthDialog => {
                let default_host = self
                    .active_github_remote
                    .as_ref()
                    .map_or_else(|| DEFAULT_GITHUB_HOST.to_string(), |r| r.host.clone());
                let host_input = Self::new_modal_input(
                    "github.com (veya GHES: git.corp.internal)",
                    default_host,
                    false,
                    cx,
                );
                host_input.update(cx, |f, cx| f.set_height(Some(px(30.0)), cx));
                let label_input = Self::new_modal_input(
                    if locale == Locale::Tr {
                        "Hesap etiketi (örn. Kişisel / İş)"
                    } else {
                        "Account label (e.g. Personal / Work)"
                    },
                    if locale == Locale::Tr {
                        "Kişisel"
                    } else {
                        "Personal"
                    },
                    false,
                    cx,
                );
                label_input.update(cx, |f, cx| f.set_height(Some(px(30.0)), cx));
                let token_input = Self::new_modal_input("ghp_... / github_pat_...", "", false, cx);
                token_input.update(cx, |f, cx| {
                    f.set_height(Some(px(30.0)), cx);
                    f.set_masked(true, cx);
                });
                self.github_device_flow_gen = self.github_device_flow_gen.wrapping_add(1);
                self.modal_subscriptions.clear();
                self.modal_subscriptions
                    .push(cx.subscribe(&token_input, |this, _, event, cx| {
                        if matches!(event, crate::text_field::TextFieldEvent::Submitted(_))
                            && matches!(this.overlay, Some(ActiveOverlay::GitHubAuthDialog { .. }))
                        {
                            this.submit_active_github_auth_dialog(cx);
                        }
                    }));
                self.overlay = Some(ActiveOverlay::GitHubAuthDialog {
                    tab: GitHubAuthTab::QuickSignIn,
                    device_flow: None,
                    busy: false,
                    error: None,
                    host_input,
                    label_input,
                    token_input,
                });
            }
            CommandId::OpenCloneFromGitHubDialog => {
                self.github_repo_search_input.update(cx, |f, cx| {
                    f.set_placeholder(
                        if locale == Locale::Tr {
                            "GitHub repolarında ara (kendi, org, yıldızlı)..."
                        } else {
                            "Search GitHub repositories (owned, org, starred)..."
                        },
                        cx,
                    );
                    f.clear(cx);
                    f.focus(window, cx);
                });
                let default_dir = std::env::current_dir()
                    .ok()
                    .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
                    .unwrap_or_else(std::env::temp_dir);
                let destination_input = Self::new_modal_input(
                    if locale == Locale::Tr {
                        "Hedef üst klasör (örn. C:\\Projects)"
                    } else {
                        "Destination parent folder (e.g. C:\\Projects)"
                    },
                    default_dir.to_string_lossy().into_owned(),
                    false,
                    cx,
                );
                self.overlay = Some(ActiveOverlay::CloneFromGitHubDialog {
                    category: None,
                    use_ssh: false,
                    destination_input,
                });
                self.load_cloneable_github_repos(cx);
            }
            CommandId::OpenPublishGitHubDialog => {
                if !self.can_publish_to_github() {
                    return true;
                }
                let default_name = self
                    .active_repo()
                    .map_or_else(|| "my-repo".to_string(), |r| r.name.clone());
                let name_input = Self::new_modal_input(
                    if locale == Locale::Tr {
                        "GitHub depo adı"
                    } else {
                        "GitHub repository name"
                    },
                    default_name,
                    false,
                    cx,
                );
                name_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                let description_input = Self::new_modal_input(
                    if locale == Locale::Tr {
                        "Açıklama (isteğe bağlı)"
                    } else {
                        "Description (optional)"
                    },
                    "",
                    false,
                    cx,
                );
                let remote_input = Self::new_modal_input(
                    if locale == Locale::Tr {
                        "Organizasyon (boş bırakılırsa kişisel hesap)"
                    } else {
                        "Organization (leave blank for personal account)"
                    },
                    "",
                    false,
                    cx,
                );
                self.overlay = Some(ActiveOverlay::PublishGitHubDialog {
                    private: true,
                    use_ssh: false,
                    busy: false,
                    name_input,
                    description_input,
                    remote_input,
                });
            }
            CommandId::OpenCreatePrDialog => {
                let head_branch = self
                    .active_repo()
                    .map_or_else(|| "feature".to_string(), |r| r.active_branch.clone());
                let base_branch = self
                    .active_github_repo_info
                    .as_ref()
                    .map_or_else(|| "main".to_string(), |r| r.default_branch.clone());
                let default_title = self
                    .history
                    .commits
                    .first()
                    .map_or_else(|| head_branch.clone(), |c| c.summary.clone());

                let title_input = Self::new_modal_input(
                    if locale == Locale::Tr {
                        "Pull Request başlığı"
                    } else {
                        "Pull Request title"
                    },
                    default_title,
                    false,
                    cx,
                );
                title_input.update(cx, |f, cx| {
                    f.focus(window, cx);
                    cx.notify();
                });
                let head_input = Self::new_modal_input("head branch", head_branch, false, cx);
                let base_input = Self::new_modal_input("base branch", base_branch, false, cx);
                let body_input = Self::new_modal_input(
                    if locale == Locale::Tr {
                        "PR açıklaması (Markdown — .github/PULL_REQUEST_TEMPLATE.md otomatik yüklenir)"
                    } else {
                        "PR description (Markdown — auto-loads .github/PULL_REQUEST_TEMPLATE.md)"
                    },
                    "",
                    true,
                    cx,
                );
                self.overlay = Some(ActiveOverlay::CreatePrDialog {
                    draft: false,
                    busy: false,
                    title_input,
                    base_input,
                    head_input,
                    body_input,
                });
                if let Some(repo_path) = self.active_real_repo_path() {
                    let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.pr_template);
                    let repo_for_check = repo_path.clone();
                    cx.spawn(async move |this, cx| {
                        let template = cx
                            .background_executor()
                            .spawn(async move { load_pull_request_template(&repo_path) })
                            .await;
                        let Some(template) = template else {
                            return;
                        };
                        let _ = this.update(cx, |ws, cx| {
                            if ws.async_seqs.pr_template != seq
                                || ws.active_real_repo_path().as_deref()
                                    != Some(repo_for_check.as_path())
                            {
                                return;
                            }
                            if let Some(ActiveOverlay::CreatePrDialog { body_input, .. }) =
                                &ws.overlay
                                && body_input.read(cx).text().is_empty()
                            {
                                body_input.update(cx, |f, cx| f.set_text(template, cx));
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
            }
            CommandId::RefreshGitHubData => {
                self.refresh_github_context(cx);
            }
            CommandId::SyncActiveFork => {
                self.trigger_sync_active_fork(cx);
            }
            CommandId::ViewRepoOnGitHub => {
                if let Some(remote) = &self.active_github_remote {
                    let url = github_repo_url(remote);
                    let res = open_url_in_browser(&url);
                    self.report_core_result(res, Some(url), cx);
                } else {
                    self.push_no_github_remote_notice(cx);
                }
            }
            CommandId::ViewBranchOnGitHub => {
                if let Some(remote) = &self.active_github_remote {
                    let branch = self
                        .active_repo()
                        .map_or_else(|| "main".to_string(), |r| r.active_branch.clone());
                    let url = github_branch_url(remote, &branch);
                    let res = open_url_in_browser(&url);
                    self.report_core_result(res, Some(url), cx);
                } else {
                    self.push_no_github_remote_notice(cx);
                }
            }
            CommandId::ViewCommitOnGitHub => {
                if let (Some(remote), Some(commit)) =
                    (&self.active_github_remote, self.selected_commit())
                {
                    let url = github_commit_url(remote, &commit.sha);
                    let res = open_url_in_browser(&url);
                    self.report_core_result(res, Some(url), cx);
                } else {
                    self.push_no_github_remote_notice(cx);
                }
            }
            CommandId::ViewFileOnGitHub { path, line } => {
                if let Some(remote) = &self.active_github_remote {
                    let git_ref = self
                        .active_repo()
                        .map_or_else(|| "main".to_string(), |r| r.active_branch.clone());
                    let url = github_file_line_url(remote, &git_ref, &path, line);
                    let res = open_url_in_browser(&url);
                    self.report_core_result(res, Some(url), cx);
                } else {
                    self.push_no_github_remote_notice(cx);
                }
            }
            CommandId::CheckoutPrLocally { number, head_ref } => {
                self.trigger_checkout_pr_locally(number, head_ref, cx);
            }
            CommandId::OpenCiChecksForRef(git_ref) => {
                if let Some(summary) = self.ci_by_ref.get(&git_ref).cloned() {
                    self.overlay = Some(ActiveOverlay::CiChecksDialog { summary });
                }
            }
            CommandId::OpenUrlExternal(url) => {
                let res = open_url_in_browser(&url);
                self.report_core_result(res, None, cx);
            }
            CommandId::SetDefaultGitHubAccount(account_id) => {
                let _ = self.prefs_store.update(|p| {
                    if let Some(target_host) = p
                        .github_accounts
                        .iter()
                        .find(|a| a.id == account_id)
                        .map(|a| a.host.clone())
                    {
                        for acc in &mut p.github_accounts {
                            if acc.host.eq_ignore_ascii_case(&target_host) {
                                acc.is_default = acc.id == account_id;
                            }
                        }
                    }
                });
                self.refresh_github_context(cx);
            }
            CommandId::SignOutGitHubAccount(account_id) => {
                self.sign_out_github_account(&account_id, cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{looks_like_github_token, modals::format_ci_modal_git_ref};

    #[test]
    fn format_ci_modal_git_ref_handles_shas_and_non_ascii_branches_without_panicking() {
        assert_eq!(
            format_ci_modal_git_ref("0123456789abcdef0123456789abcdef01234567"),
            "0123456"
        );
        assert_eq!(
            format_ci_modal_git_ref(
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            ),
            "0123456"
        );
        // Byte index 7 falls inside multi-byte UTF-8 characters in these branch names.
        assert_eq!(format_ci_modal_git_ref("feature/ödeme"), "feature/ödeme");
        assert_eq!(format_ci_modal_git_ref("düzeltme"), "düzeltme");
        assert_eq!(format_ci_modal_git_ref("çğıöşü/dal"), "çğıöşü/dal");
        assert_eq!(
            format_ci_modal_git_ref("🚀/türkçe-özellik"),
            "🚀/türkçe-özellik"
        );
        assert_eq!(format_ci_modal_git_ref("  main  "), "main");
        assert_eq!(format_ci_modal_git_ref(""), "");
    }

    #[test]
    fn detects_github_token_prefixes_and_allows_oauth_client_ids() {
        for token in [
            "ghp_1234567890abcdef",
            "github_pat_11ABCDEF_secret",
            "GHP_UPPERCASE",
            "  gho_oauth_token  ",
            "ghu_user_token",
            "ghs_server_token",
            "ghr_refresh_token",
        ] {
            assert!(
                looks_like_github_token(token),
                "expected `{token}` to be flagged as a GitHub token"
            );
        }

        for client_id in ["Ov23liAbCdEf123456", "Iv1.1234567890abcdef", "", "   "] {
            assert!(
                !looks_like_github_token(client_id),
                "expected `{client_id}` not to be flagged as a GitHub token"
            );
        }
    }

    #[test]
    fn device_flow_state_machine_handles_pending_slowdown_retries_and_authorization() {
        use super::{
            DevicePollState, DevicePollTransition, device_flow_sleep_duration, step_device_poll,
        };
        use gitrust_core::DevicePollOutcome;
        use std::time::Duration;

        let mut fsm = DevicePollState::new(2);
        assert_eq!(fsm.interval_secs, 5); // enforced minimum 5s

        // Two transient errors stay in Continue; a subsequent SlowDown resets consecutive_errors.
        assert_eq!(
            step_device_poll(&mut fsm, Err("timeout 1")),
            Ok(DevicePollTransition::Continue)
        );
        assert_eq!(fsm.consecutive_errors, 1);
        assert_eq!(
            step_device_poll(&mut fsm, Err("timeout 2")),
            Ok(DevicePollTransition::Continue)
        );
        assert_eq!(fsm.consecutive_errors, 2);

        assert_eq!(
            step_device_poll::<&str>(
                &mut fsm,
                Ok(DevicePollOutcome::SlowDown { interval_secs: 10 })
            ),
            Ok(DevicePollTransition::Continue)
        );
        assert_eq!(fsm.consecutive_errors, 0);
        assert_eq!(fsm.interval_secs, 10);

        assert_eq!(
            step_device_poll::<&str>(
                &mut fsm,
                Ok(DevicePollOutcome::Authorized {
                    access_token: "gho_live_token".to_string(),
                    token_type: "bearer".to_string(),
                    scope: "repo".to_string(),
                })
            ),
            Ok(DevicePollTransition::Authorize {
                access_token: "gho_live_token".to_string(),
            })
        );

        assert_eq!(
            device_flow_sleep_duration(3, Duration::from_secs(60)),
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            device_flow_sleep_duration(10, Duration::from_secs(4)),
            Some(Duration::from_secs(4))
        );
        assert_eq!(device_flow_sleep_duration(5, Duration::ZERO), None);
    }

    #[test]
    fn device_flow_state_machine_terminates_on_expired_denied_and_third_error() {
        use super::{DevicePollState, DevicePollTransition, step_device_poll};
        use gitrust_core::DevicePollOutcome;

        let mut fsm = DevicePollState::new(5);
        assert_eq!(
            step_device_poll::<&str>(&mut fsm, Ok(DevicePollOutcome::Expired)),
            Ok(DevicePollTransition::ExpiredOrDenied)
        );
        assert_eq!(
            step_device_poll::<&str>(&mut fsm, Ok(DevicePollOutcome::AccessDenied)),
            Ok(DevicePollTransition::ExpiredOrDenied)
        );

        assert_eq!(
            step_device_poll(&mut fsm, Err("err1")),
            Ok(DevicePollTransition::Continue)
        );
        assert_eq!(
            step_device_poll(&mut fsm, Err("err2")),
            Ok(DevicePollTransition::Continue)
        );
        assert_eq!(step_device_poll(&mut fsm, Err("err3")), Err("err3"));
    }

    #[cfg(not(feature = "gui"))]
    #[test]
    fn is_matching_device_flow_open_rejects_mismatched_code_and_wrong_tab() {
        use super::is_matching_device_flow_open;
        use crate::components::overlays::{ActiveDeviceFlow, ActiveOverlay, GitHubAuthTab};

        let flow = ActiveDeviceFlow {
            host: "github.com".to_string(),
            client_id: "Ov23liTest".to_string(),
            label: "personal".to_string(),
            device_code: "dc-123".to_string(),
            user_code: "ABCD-1234".to_string(),
            verification_uri: "https://github.com/login/device".to_string(),
            interval_secs: 5,
            expires_in: 900,
            status_message: String::new(),
        };
        let matching = ActiveOverlay::GitHubAuthDialog {
            tab: GitHubAuthTab::DeviceFlow,
            host_input: String::new(),
            label_input: String::new(),
            token_input: String::new(),
            device_flow: Some(flow.clone()),
            busy: true,
            error: None,
        };
        assert!(is_matching_device_flow_open(Some(&matching), "dc-123"));
        assert!(!is_matching_device_flow_open(Some(&matching), "dc-999"));
        assert!(!is_matching_device_flow_open(None, "dc-123"));

        let wrong_tab = ActiveOverlay::GitHubAuthDialog {
            tab: GitHubAuthTab::PersonalAccessToken,
            host_input: String::new(),
            label_input: String::new(),
            token_input: String::new(),
            device_flow: Some(flow),
            busy: false,
            error: None,
        };
        assert!(!is_matching_device_flow_open(Some(&wrong_tab), "dc-123"));
    }

    #[test]
    fn ci_status_cache_and_auth_gating_respect_ttl_and_unauthenticated_budget() {
        use super::{CI_STATUS_CACHE_TTL, CiStatusCache, plan_ci_refs_to_fetch};
        use gitrust_core::{CiAggregateState, CiStatusSummary};
        use std::time::{Duration, Instant};

        let shas = vec![
            "aaa1111".to_string(),
            "bbb2222".to_string(),
            "main".to_string(),
        ];

        // Unauthenticated: skip CI queries to preserve the 60 req/hr anonymous quota.
        let unauth = plan_ci_refs_to_fetch(false, "main", &shas, |_| false);
        assert!(unauth.is_empty());

        // Authenticated with empty cache: deduplicates `main` and includes all unique refs.
        let auth_cold = plan_ci_refs_to_fetch(true, "main", &shas, |_| false);
        assert_eq!(auth_cold, vec!["main", "aaa1111", "bbb2222"]);

        // TTL cache hit skips cached refs; expires cleanly after CI_STATUS_CACHE_TTL.
        let mut cache = CiStatusCache::default();
        let t0 = Instant::now();
        let summary = CiStatusSummary {
            git_ref: "aaa1111".to_string(),
            state: CiAggregateState::Success,
            total_count: 1,
            passed_count: 1,
            running_count: 0,
            failed_count: 0,
            runs: Vec::new(),
            actions_url: "https://github.com/o/r/actions".to_string(),
        };
        cache.insert("github.com", "o", "r", "aaa1111", summary, t0);

        let snap_fresh = cache.fresh_snapshot(t0 + Duration::from_secs(10));
        let auth_warm = plan_ci_refs_to_fetch(true, "main", &shas, |r| {
            snap_fresh.contains_key(&(
                "github.com".to_string(),
                "o".to_string(),
                "r".to_string(),
                r.to_string(),
            ))
        });
        assert_eq!(auth_warm, vec!["main", "bbb2222"]);

        let snap_expired = cache.fresh_snapshot(t0 + CI_STATUS_CACHE_TTL + Duration::from_secs(1));
        assert!(snap_expired.is_empty());

        cache.clear();
        assert!(cache.fresh_snapshot(t0).is_empty());
    }
}
