//! GitHub Ecosystem, Pull Requests, CI Actions & Account UI for `CockpitWorkspace`:
//! - OAuth Device Flow + Personal Access Token (PAT) sign-in modal with OS Keyring Vault
//! - Multi-account (personal + work) & GitHub Enterprise Server (GHES) account bar
//! - "Clone from GitHub" (Owned / Organization / Starred) searchable modal
//! - 1-click "Publish to GitHub" (Public / Private) modal
//! - Fork detection banner, 1-click "Sync Fork", and "View on GitHub" (repo/branch/commit/file:line)
//! - Pull Request sidebar list (filters: All, Assigned, Review Requested, Mine, Drafts)
//! - Pull Request detail center view (Markdown renderer, labels, reviews, changed files + patch
//!   viewer, 1-click local PR checkout including fork PRs via `refs/pull/<id>/head`)
//! - In-app "Create Pull Request" modal with `.github/PULL_REQUEST_TEMPLATE.md` auto-loading
//! - Asynchronous CI / GitHub Actions status badges and expandable workflow step inspector.

#[cfg(feature = "gui")]
use std::path::PathBuf;
#[cfg(feature = "gui")]
use std::time::{Duration, Instant};

#[cfg(feature = "gui")]
use gpui::{
    ClipboardItem, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    AdvancedOpOutcome, CiAggregateState, CoreError, CreateGitHubRepoRequest,
    CreatePullRequestRequest, DEFAULT_GITHUB_HOST, DevicePollOutcome, GitHubAccount, GitHubClient,
    GitHubRepoCategory, GitHubRepoInfo, Locale, MarkdownBlock, MergeMode, OsKeyringVault, PrFilter,
    PrReviewState, TokenVault, active_locale, checkout_pull_request_locally,
    complete_device_sign_in, ensure_upstream_remote_for_fork, execute_merge, execute_rebase,
    fetch_remote, filter_pull_requests, github_branch_url, github_commit_url,
    github_compare_pr_url, github_file_line_url, github_oauth_apps_url, github_pat_creation_url,
    github_repo_url, is_placeholder_oauth_client_id, load_pull_request_template,
    open_url_in_browser, parse_simple_markdown, poll_device_access_token,
    publish_local_repo_to_github, remove_github_account, request_device_code,
    resolve_oauth_client_id, resolve_primary_github_remote, select_account_for_host,
    sign_in_with_pat, sign_in_with_system_credentials, upsert_github_account,
};

#[cfg(feature = "gui")]
use crate::components::overlays::{ActiveDeviceFlow, ActiveOverlay, CommandId, GitHubAuthTab};
#[cfg(feature = "gui")]
use crate::components::status_bar::NoticeLevel;
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::fuzzy::fuzzy_match;
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::{ActivityRailTab, CenterTab};
#[cfg(feature = "gui")]
use crate::workspace::state::AsyncRequestSeqs;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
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
                        ));
                    };
                    let owner = remote.owner.clone();
                    let repo_name = remote.repo.clone();
                    let repo_info = client.get_repository(&owner, &repo_name).ok();
                    let prs_res = client.list_pull_requests(&owner, &repo_name, "open");
                    let mut ci_map = std::collections::HashMap::new();
                    if let Ok(ci) = client.get_commit_ci_status(&owner, &repo_name, &active_branch)
                    {
                        ci_map.insert(active_branch.clone(), ci);
                    }
                    for sha in top_shas {
                        if let Ok(ci) = client.get_commit_ci_status(&owner, &repo_name, &sha)
                            && ci.state != CiAggregateState::None
                        {
                            ci_map.insert(sha, ci);
                        }
                    }
                    Some((remote, repo_info, prs_res, ci_map))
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
                let Some((remote, repo_info, prs_res, ci_map)) = outcome else {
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
                    client.get_pull_request_detail(&remote.owner, &remote.repo, pr_number)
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
                    Ok(detail) => {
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
                token_input.update(cx, |f, cx| f.set_height(Some(px(30.0)), cx));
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
                let mut accounts = self.prefs_store.snapshot().github_accounts;
                let res = remove_github_account(&mut accounts, &account_id, &OsKeyringVault);
                if res.is_ok() {
                    let _ = self.prefs_store.update(|p| p.github_accounts = accounts);
                    self.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(
                            NoticeLevel::Info,
                            if locale == Locale::Tr {
                                "GitHub hesabı ve OS kasa belirteci kaldırıldı."
                            } else {
                                "GitHub account and OS vault token removed."
                            },
                            cx,
                        );
                    });
                } else {
                    self.report_core_result(res, None, cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn push_no_github_remote_notice(&self, cx: &mut Context<Self>) {
        let msg = if active_locale() == Locale::Tr {
            "Aktif depoda çözümlenebilir bir GitHub remote URL'si bulunamadı."
        } else {
            "No resolvable GitHub remote URL found in the active repository."
        };
        self.status_bar.update(cx, |bar, cx| {
            bar.push_notice(NoticeLevel::Warning, msg, cx);
        });
    }

    pub(crate) fn submit_active_github_auth_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(ActiveOverlay::GitHubAuthDialog { tab, busy, .. }) = self.overlay else {
            return;
        };
        if busy {
            return;
        }
        match tab {
            GitHubAuthTab::QuickSignIn => self.start_quick_github_login(true, cx),
            GitHubAuthTab::PersonalAccessToken => self.submit_pat_login(cx),
            GitHubAuthTab::DeviceFlow => self.start_device_flow_login(cx),
        }
    }

    fn update_github_auth_dialog(
        &mut self,
        next_tab: GitHubAuthTab,
        next_flow: Option<ActiveDeviceFlow>,
        next_busy: bool,
        next_error: Option<String>,
    ) {
        if let Some(ActiveOverlay::GitHubAuthDialog {
            tab,
            device_flow,
            busy,
            error,
            ..
        }) = &mut self.overlay
        {
            *tab = next_tab;
            *device_flow = next_flow;
            *busy = next_busy;
            *error = next_error;
        }
    }

    fn start_quick_github_login(&mut self, allow_interactive: bool, cx: &mut Context<Self>) {
        let (host, label) = match self.overlay.as_ref() {
            Some(ActiveOverlay::GitHubAuthDialog {
                host_input,
                label_input,
                ..
            }) => (
                host_input.read(cx).text().trim().to_string(),
                label_input.read(cx).text().trim().to_string(),
            ),
            _ => return,
        };
        let host_eff = if host.is_empty() {
            DEFAULT_GITHUB_HOST.to_string()
        } else {
            host
        };

        self.update_github_auth_dialog(GitHubAuthTab::QuickSignIn, None, true, None);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    sign_in_with_system_credentials(
                        &host_eff,
                        Some(&label),
                        allow_interactive,
                        &OsKeyringVault,
                    )
                })
                .await;

            let _ = this.update(cx, |ws, cx| match res {
                Ok((account, source)) => {
                    let login = account.login.clone();
                    let _ = ws.prefs_store.update(|p| {
                        upsert_github_account(&mut p.github_accounts, account);
                    });
                    ws.github_error = None;
                    ws.overlay = None;
                    let msg = if active_locale() == Locale::Tr {
                        format!("{source} üzerinden @{login} olarak giriş yapıldı ve OS kasaya kaydedildi.")
                    } else {
                        format!("Signed in as @{login} via {source} & stored in OS Vault.")
                    };
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(NoticeLevel::Success, msg, cx);
                    });
                    ws.refresh_github_context(cx);
                    cx.notify();
                }
                Err(e) => {
                    ws.update_github_auth_dialog(
                        GitHubAuthTab::QuickSignIn,
                        None,
                        false,
                        Some(e.user_message_active()),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_lines)]
    fn start_device_flow_login(&mut self, cx: &mut Context<Self>) {
        let (host, label, client_id) = match self.overlay.as_ref() {
            Some(ActiveOverlay::GitHubAuthDialog {
                host_input,
                label_input,
                token_input,
                ..
            }) => (
                host_input.read(cx).text().trim().to_string(),
                label_input.read(cx).text().trim().to_string(),
                token_input.read(cx).text().trim().to_string(),
            ),
            _ => return,
        };
        let host_eff = if host.is_empty() {
            DEFAULT_GITHUB_HOST.to_string()
        } else {
            host
        };
        let cid_eff = resolve_oauth_client_id(Some(&client_id));
        if is_placeholder_oauth_client_id(&cid_eff) {
            self.update_github_auth_dialog(
                GitHubAuthTab::DeviceFlow,
                None,
                false,
                Some(if active_locale() == Locale::Tr {
                    "OAuth Device Flow için geçerli bir GitHub OAuth App Client ID girin (Device Flow etkin olmalı) ya da 'Hızlı Giriş (Git / gh)' / 'Personal Access Token (PAT)' sekmesini kullanın.".to_string()
                } else {
                    "Enter a valid GitHub OAuth App Client ID (with Device Flow enabled), or use the 'Quick Sign-In (Git / gh)' or 'Personal Access Token (PAT)' tab.".to_string()
                }),
            );
            cx.notify();
            return;
        }
        let _ = self.prefs_store.update(|p| {
            if !is_placeholder_oauth_client_id(&client_id) {
                p.github_oauth_client_id = Some(client_id.clone());
            }
        });

        self.update_github_auth_dialog(GitHubAuthTab::DeviceFlow, None, true, None);
        cx.notify();

        let host_bg = host_eff.clone();
        let cid_bg = cid_eff.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { request_device_code(&host_bg, &cid_bg, None) })
                .await;

            let mut poll_state: Option<ActiveDeviceFlow> = None;
            let _ = this.update(cx, |ws, cx| match res {
                Ok(dc) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(dc.user_code.clone()));
                    let _ = open_url_in_browser(&dc.verification_uri);
                    let flow = ActiveDeviceFlow {
                        host: host_eff.clone(),
                        client_id: cid_eff.clone(),
                        label: label.clone(),
                        device_code: dc.device_code,
                        user_code: dc.user_code,
                        verification_uri: dc.verification_uri,
                        interval_secs: dc.interval.max(5),
                        expires_in: dc.expires_in.clamp(60, 1800),
                        status_message: if active_locale() == Locale::Tr {
                            "Kod panoya kopyalandı — tarayıcıda onay bekleniyor...".to_string()
                        } else {
                            "Code copied to clipboard — waiting for browser authorization..."
                                .to_string()
                        },
                    };
                    poll_state = Some(flow.clone());
                    ws.update_github_auth_dialog(
                        GitHubAuthTab::DeviceFlow,
                        Some(flow),
                        false,
                        None,
                    );
                    cx.notify();
                }
                Err(e) => {
                    ws.update_github_auth_dialog(
                        GitHubAuthTab::DeviceFlow,
                        None,
                        false,
                        Some(e.user_message_active()),
                    );
                    cx.notify();
                }
            });

            // Background OAuth Device Flow polling loop (automatically stops if modal closes or code expires).
            let Some(mut flow) = poll_state else {
                return;
            };
            let deadline = Instant::now() + Duration::from_secs(flow.expires_in);
            let mut consecutive_errors: u8 = 0;

            while Instant::now() < deadline {
                cx.background_executor()
                    .timer(Duration::from_secs(flow.interval_secs.max(5)))
                    .await;

                // Stop polling if user dismissed the dialog or switched tabs.
                let still_open = this
                    .read_with(cx, |ws, _| {
                        matches!(
                            ws.overlay,
                            Some(ActiveOverlay::GitHubAuthDialog {
                                tab: GitHubAuthTab::DeviceFlow,
                                device_flow: Some(_),
                                ..
                            })
                        )
                    })
                    .unwrap_or(false);
                if !still_open {
                    break;
                }

                let h = flow.host.clone();
                let cid = flow.client_id.clone();
                let dc = flow.device_code.clone();
                let interval = flow.interval_secs;
                let poll_res = cx
                    .background_executor()
                    .spawn(async move { poll_device_access_token(&h, &cid, &dc, interval) })
                    .await;

                match poll_res {
                    Ok(
                        DevicePollOutcome::Pending { interval_secs }
                        | DevicePollOutcome::SlowDown { interval_secs },
                    ) => {
                        consecutive_errors = 0;
                        flow.interval_secs = interval_secs;
                    }
                    Ok(DevicePollOutcome::Authorized { access_token, .. }) => {
                        let h2 = flow.host.clone();
                        let lbl = flow.label.clone();
                        let finish = cx
                            .background_executor()
                            .spawn(async move {
                                complete_device_sign_in(
                                    &h2,
                                    &access_token,
                                    Some(&lbl),
                                    &OsKeyringVault,
                                )
                            })
                            .await;
                        let _ = this.update(cx, |ws, cx| match finish {
                            Ok(account) => {
                                let login = account.login.clone();
                                let _ = ws.prefs_store.update(|p| {
                                    upsert_github_account(&mut p.github_accounts, account);
                                });
                                ws.github_error = None;
                                ws.overlay = None;
                                ws.status_bar.update(cx, |bar, cx| {
                                    bar.push_notice(
                                        NoticeLevel::Success,
                                        format!("Signed in to GitHub as @{login}"),
                                        cx,
                                    );
                                });
                                ws.refresh_github_context(cx);
                                cx.notify();
                            }
                            Err(e) => {
                                ws.update_github_auth_dialog(
                                    GitHubAuthTab::DeviceFlow,
                                    Some(flow.clone()),
                                    false,
                                    Some(e.user_message_active()),
                                );
                                cx.notify();
                            }
                        });
                        break;
                    }
                    Ok(DevicePollOutcome::Expired | DevicePollOutcome::AccessDenied) => {
                        let _ = this.update(cx, |ws, cx| {
                            ws.update_github_auth_dialog(
                                GitHubAuthTab::DeviceFlow,
                                None,
                                false,
                                Some(if active_locale() == Locale::Tr {
                                    "OAuth yetkilendirmesi iptal edildi veya süresi doldu."
                                        .to_string()
                                } else {
                                    "OAuth authorization expired or was denied.".to_string()
                                }),
                            );
                            cx.notify();
                        });
                        break;
                    }
                    Err(e) => {
                        consecutive_errors = consecutive_errors.saturating_add(1);
                        if consecutive_errors < 3 {
                            continue;
                        }
                        let _ = this.update(cx, |ws, cx| {
                            ws.update_github_auth_dialog(
                                GitHubAuthTab::DeviceFlow,
                                Some(flow.clone()),
                                false,
                                Some(e.user_message_active()),
                            );
                            cx.notify();
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    fn submit_pat_login(&mut self, cx: &mut Context<Self>) {
        let (host, label, token) = match self.overlay.as_ref() {
            Some(ActiveOverlay::GitHubAuthDialog {
                host_input,
                label_input,
                token_input,
                ..
            }) => (
                host_input.read(cx).text().trim().to_string(),
                label_input.read(cx).text().trim().to_string(),
                token_input.read(cx).text().trim().to_string(),
            ),
            _ => return,
        };
        if token.is_empty() {
            self.update_github_auth_dialog(
                GitHubAuthTab::PersonalAccessToken,
                None,
                false,
                Some(if active_locale() == Locale::Tr {
                    "Lütfen GitHub Personal Access Token (ghp_... veya github_pat_...) girin."
                        .to_string()
                } else {
                    "Please enter a GitHub Personal Access Token (ghp_... or github_pat_...)."
                        .to_string()
                }),
            );
            cx.notify();
            return;
        }
        let host_eff = if host.is_empty() {
            DEFAULT_GITHUB_HOST.to_string()
        } else {
            host
        };

        self.update_github_auth_dialog(GitHubAuthTab::PersonalAccessToken, None, true, None);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res =
                cx.background_executor()
                    .spawn(async move {
                        sign_in_with_pat(&host_eff, &token, Some(&label), &OsKeyringVault)
                    })
                    .await;

            let _ = this.update(cx, |ws, cx| match res {
                Ok(account) => {
                    let login = account.login.clone();
                    let _ = ws.prefs_store.update(|p| {
                        upsert_github_account(&mut p.github_accounts, account);
                    });
                    ws.github_error = None;
                    ws.overlay = None;
                    ws.modal_subscriptions.clear();
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(
                            NoticeLevel::Success,
                            format!("GitHub PAT verified & stored in OS Vault (@{login})"),
                            cx,
                        );
                    });
                    ws.refresh_github_context(cx);
                    cx.notify();
                }
                Err(e) => {
                    ws.update_github_auth_dialog(
                        GitHubAuthTab::PersonalAccessToken,
                        None,
                        false,
                        Some(e.user_message_active()),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn load_cloneable_github_repos(&mut self, cx: &mut Context<Self>) {
        let prefs = self.prefs_store.snapshot();
        let host = self
            .active_github_remote
            .as_ref()
            .map(|r| r.host.clone())
            .or_else(|| {
                prefs
                    .github_accounts
                    .iter()
                    .find(|a| a.is_default)
                    .or_else(|| prefs.github_accounts.first())
                    .map(|a| a.host.clone())
            })
            .unwrap_or_else(|| DEFAULT_GITHUB_HOST.to_string());
        let Some(account) = self.select_github_account_for_host(&host) else {
            self.github_error = Some(if active_locale() == Locale::Tr {
                "Repolarınızı listelemek için önce GitHub hesabınızla giriş yapın.".to_string()
            } else {
                "Sign in with a GitHub account first to browse your repositories.".to_string()
            });
            return;
        };

        let seq = AsyncRequestSeqs::bump(&mut self.async_seqs.github_cloneable);
        self.github_loading_count += 1;
        self.github_error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let (Some(client), Some(login)) =
                        Self::build_github_client_blocking(&host, Some(&account))
                    else {
                        return Err(CoreError::InvalidInput {
                            detail: format!("Invalid GitHub host '{host}'"),
                        });
                    };
                    client.list_all_cloneable_repos(&login)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.github_loading_count = ws.github_loading_count.saturating_sub(1);
                if ws.async_seqs.github_cloneable != seq {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(repos) => {
                        ws.cloneable_github_repos = repos;
                        ws.github_error = None;
                    }
                    Err(e) => {
                        ws.github_error = Some(e.user_message_active());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clone_selected_github_repo(
        &mut self,
        repo: &GitHubRepoInfo,
        use_ssh: bool,
        cx: &mut Context<Self>,
    ) {
        let parent_dir = match self.overlay.as_ref() {
            Some(ActiveOverlay::CloneFromGitHubDialog {
                destination_input, ..
            }) => destination_input.read(cx).text().trim().to_string(),
            _ => String::new(),
        };
        let base = if parent_dir.is_empty() {
            std::env::temp_dir()
        } else {
            PathBuf::from(parent_dir)
        };
        let dest = base.join(&repo.name);
        let url = if use_ssh && !repo.ssh_url.is_empty() {
            repo.ssh_url.clone()
        } else {
            repo.clone_url.clone()
        };
        self.overlay = None;
        self.start_async_clone(url, dest, None, cx);
    }

    #[allow(clippy::too_many_lines)]
    fn submit_publish_to_github(&mut self, private: bool, use_ssh: bool, cx: &mut Context<Self>) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let (name, desc, org) = match self.overlay.as_ref() {
            Some(ActiveOverlay::PublishGitHubDialog {
                name_input,
                description_input,
                remote_input,
                ..
            }) => (
                name_input.read(cx).text().trim().to_string(),
                description_input.read(cx).text().trim().to_string(),
                remote_input.read(cx).text().trim().to_string(),
            ),
            _ => return,
        };
        let prefs = self.prefs_store.snapshot();
        let host = self
            .active_github_remote
            .as_ref()
            .map(|r| r.host.clone())
            .or_else(|| {
                prefs
                    .github_accounts
                    .iter()
                    .find(|a| a.is_default)
                    .or_else(|| prefs.github_accounts.first())
                    .map(|a| a.host.clone())
            })
            .unwrap_or_else(|| DEFAULT_GITHUB_HOST.to_string());
        if self.is_repo_write_busy() {
            self.warn_repo_write_busy(cx);
            return;
        }
        let Some(account) = self.select_github_account_for_host(&host) else {
            self.status_bar.update(cx, |bar, cx| {
                bar.push_notice(
                    NoticeLevel::Warning,
                    if active_locale() == Locale::Tr {
                        "Yayınlamak için önce GitHub hesabı bağlayın."
                    } else {
                        "Sign in to GitHub before publishing a repository."
                    },
                    cx,
                );
            });
            return;
        };

        if let Some(ActiveOverlay::PublishGitHubDialog {
            private: ref mut p,
            use_ssh: ref mut s,
            busy: ref mut b,
            ..
        }) = self.overlay
        {
            *p = private;
            *s = use_ssh;
            *b = true;
        }
        cx.notify();

        let req = CreateGitHubRepoRequest {
            name,
            description: (!desc.is_empty()).then_some(desc),
            private,
            organization: (!org.is_empty()).then_some(org),
        };
        let repo_for_check = repo_path.clone();
        self.spawn_repo_write(
            "Publishing repository to GitHub...",
            move || {
                let (Some(client), _) = Self::build_github_client_blocking(&host, Some(&account))
                else {
                    return Err(CoreError::InvalidInput {
                        detail: format!("Invalid GitHub host '{host}'"),
                    });
                };
                publish_local_repo_to_github(&repo_path, &client, &req, use_ssh)
            },
            move |ws, res, cx| {
                if matches!(ws.overlay, Some(ActiveOverlay::PublishGitHubDialog { .. })) {
                    ws.overlay = None;
                }
                match res {
                    Ok(published) => {
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Success,
                                format!(
                                    "Published {} ({})",
                                    published.repo.full_name, published.pushed_branch
                                ),
                                cx,
                            );
                        });
                        if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                            ws.refresh_active_repo(cx);
                            ws.refresh_github_context(cx);
                        }
                    }
                    Err(e) => ws.report_core_error(&e, cx),
                }
            },
            cx,
        );
    }

    #[allow(clippy::too_many_lines)]
    fn trigger_sync_active_fork(&mut self, cx: &mut Context<Self>) {
        let Some(remote) = self.active_github_remote.clone() else {
            self.push_no_github_remote_notice(cx);
            return;
        };
        let account = self.select_github_account_for_host(&remote.host);
        let parent = self
            .active_github_repo_info
            .as_ref()
            .and_then(|r| r.parent.clone());
        let active_branch = self
            .active_repo()
            .map(|r| r.active_branch.trim().to_string())
            .filter(|b| !b.is_empty() && b != "HEAD");
        let fork_default_branch = self
            .active_github_repo_info
            .as_ref()
            .map(|r| r.default_branch.trim().to_string())
            .filter(|b| !b.is_empty());
        let branch = active_branch
            .or_else(|| fork_default_branch.clone())
            .or_else(|| parent.as_ref().map(|p| p.default_branch.clone()))
            .unwrap_or_else(|| "main".to_string());
        let upstream_branch = parent
            .as_ref()
            .map(|p| p.default_branch.trim().to_string())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| branch.clone());
        let repo_path = self.active_real_repo_path();
        let repo_for_check = repo_path.clone();
        let fork_full_name = remote.full_name();
        let parent_full_name = parent
            .as_ref()
            .map_or_else(|| "upstream".to_string(), |p| p.full_name.clone());
        let fork_url = github_repo_url(&remote);
        let locale = active_locale();

        let status_label = if locale == Locale::Tr {
            format!("'{branch}' dalı {parent_full_name} ile eşitleniyor...")
        } else {
            format!("Syncing '{branch}' with {parent_full_name}...")
        };

        let branch_bg = branch.clone();
        let parent_bg = parent.clone();
        self.spawn_repo_write(
            status_label,
            move || {
                let (Some(client), _) =
                    Self::build_github_client_blocking(&remote.host, account.as_ref())
                else {
                    return Err(CoreError::InvalidInput {
                        detail: format!("Invalid GitHub host '{}'", remote.host),
                    });
                };
                if let (Some(path), Some(p)) = (repo_path.as_deref(), parent_bg.as_ref()) {
                    let _ = ensure_upstream_remote_for_fork(path, p, false);
                }
                client.sync_fork(&remote.owner, &remote.repo, &branch_bg)
            },
            move |ws, res, cx| {
                let locale = active_locale();
                let same_repo = ws.active_real_repo_path() == repo_for_check;
                match res {
                    Ok(sync) => {
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Success,
                                if locale == Locale::Tr {
                                    format!("Fork eşitlendi ({}): {}", sync.merge_type, sync.message)
                                } else {
                                    format!("Fork synced ({}): {}", sync.merge_type, sync.message)
                                },
                                cx,
                            );
                        });
                        if same_repo {
                            ws.start_async_fetch(cx);
                        }
                    }
                    Err(CoreError::Network {
                        status: Some(409),
                        detail,
                    }) => {
                        if same_repo {
                            ws.overlay = Some(ActiveOverlay::ForkSyncConflictDialog {
                                fork_full_name,
                                parent_full_name,
                                branch,
                                upstream_branch,
                                detail,
                                fork_url,
                                busy: false,
                            });
                        }
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Warning,
                                if locale == Locale::Tr {
                                    "GitHub otomatik eşitlemede çakışma oluştu — yerelde birleştirme seçenekleri açıldı."
                                } else {
                                    "GitHub could not auto-sync due to merge conflicts — choose a local sync option."
                                },
                                cx,
                            );
                        });
                    }
                    Err(CoreError::Network {
                        status: Some(422),
                        detail,
                    }) => {
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Warning,
                                if locale == Locale::Tr {
                                    format!(
                                        "'{branch}' dalı upstream ile eşitlenemedi ({detail}). Upstream'de bulunan bir dala geçip tekrar deneyin."
                                    )
                                } else {
                                    format!(
                                        "Could not sync '{branch}' with upstream ({detail}). Switch to a branch that exists on upstream and try again."
                                    )
                                },
                                cx,
                            );
                        });
                    }
                    Err(e) => ws.report_core_error(&e, cx),
                }
            },
            cx,
        );
    }

    #[allow(clippy::too_many_lines)]
    fn trigger_local_fork_sync(
        &mut self,
        branch: String,
        upstream_branch: String,
        use_rebase: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            self.overlay = None;
            cx.notify();
            return;
        };
        if self.is_repo_write_busy() {
            self.warn_repo_write_busy(cx);
            return;
        }
        if let Some(ActiveOverlay::ForkSyncConflictDialog { busy, .. }) = self.overlay.as_mut() {
            if *busy {
                return;
            }
            *busy = true;
        }
        let parent = self
            .active_github_repo_info
            .as_ref()
            .and_then(|r| r.parent.clone());
        let autostash = !self.changes.working_files.is_empty();
        let locale = active_locale();
        let status_label = if locale == Locale::Tr {
            if use_rebase {
                "Upstream çekiliyor ve rebase uygulanıyor..."
            } else {
                "Upstream çekiliyor ve yerelde birleştiriliyor..."
            }
        } else if use_rebase {
            "Fetching upstream and rebasing locally..."
        } else {
            "Fetching upstream and merging locally..."
        };
        let repo_for_check = repo_path.clone();

        self.spawn_repo_write(
            status_label,
            move || {
                if let Some(ref p) = parent {
                    ensure_upstream_remote_for_fork(&repo_path, p, false)?;
                }
                fetch_remote(&repo_path, Some("upstream"), None, |_| {})?;

                // Prefer `upstream/<active_branch>` if fetched, otherwise fall back to
                // `upstream/<parent_default_branch>`.
                let candidate = format!("upstream/{branch}");
                let fallback = format!("upstream/{upstream_branch}");
                let has_candidate = gitrust_core::GitCommand::in_repo(&repo_path)
                    .args([
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        &format!("refs/remotes/{candidate}"),
                    ])
                    .output()
                    .is_ok_and(|o| o.success());
                let target_ref = if has_candidate { candidate } else { fallback };

                let outcome = if use_rebase {
                    execute_rebase(&repo_path, &target_ref, autostash)?
                } else {
                    execute_merge(&repo_path, &target_ref, MergeMode::Default, None)?
                };
                Ok::<_, CoreError>((target_ref, outcome))
            },
            move |ws, res, cx| {
                let locale = active_locale();
                let same_repo =
                    ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path());
                match res {
                    Ok((target_ref, AdvancedOpOutcome::Completed { .. })) => {
                        if matches!(ws.overlay, Some(ActiveOverlay::ForkSyncConflictDialog { .. })) {
                            ws.overlay = None;
                        }
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Success,
                                if locale == Locale::Tr {
                                    format!(
                                        "{target_ref} yerelde eşitlendi. Fork'u güncellemek için Push yapabilirsiniz."
                                    )
                                } else {
                                    format!(
                                        "Synced {target_ref} locally. Push to update your fork on GitHub."
                                    )
                                },
                                cx,
                            );
                        });
                        if same_repo {
                            ws.refresh_active_repo(cx);
                        }
                    }
                    Ok((target_ref, AdvancedOpOutcome::UpToDate)) => {
                        if matches!(ws.overlay, Some(ActiveOverlay::ForkSyncConflictDialog { .. })) {
                            ws.overlay = None;
                        }
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Info,
                                if locale == Locale::Tr {
                                    format!("Yerel dal zaten {target_ref} ile güncel.")
                                } else {
                                    format!("Local branch is already up to date with {target_ref}.")
                                },
                                cx,
                            );
                        });
                        if same_repo {
                            ws.refresh_active_repo(cx);
                        }
                    }
                    Ok((target_ref, AdvancedOpOutcome::Conflicts { conflicted_files })) => {
                        if matches!(ws.overlay, Some(ActiveOverlay::ForkSyncConflictDialog { .. })) {
                            ws.overlay = None;
                        }
                        let count = conflicted_files.len();
                        let first_file = conflicted_files.first().cloned();
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Warning,
                                if locale == Locale::Tr {
                                    format!(
                                        "{target_ref} birleştirilirken {count} dosyada çakışma bulundu — Çakışma Çözücü açıldı."
                                    )
                                } else {
                                    format!(
                                        "{count} conflicted file(s) while syncing {target_ref} — opened Conflict Resolver."
                                    )
                                },
                                cx,
                            );
                        });
                        if same_repo {
                            ws.rail_tab = ActivityRailTab::Git;
                            ws.center_tab = CenterTab::Conflicts;
                            ws.refresh_active_repo(cx);
                            if let Some(first) = first_file {
                                ws.load_conflict_file(&first, cx);
                            }
                        }
                    }
                    Err(e) => {
                        if let Some(ActiveOverlay::ForkSyncConflictDialog { busy, .. }) =
                            ws.overlay.as_mut()
                        {
                            *busy = false;
                        }
                        ws.report_core_error(&e, cx);
                    }
                }
            },
            cx,
        );
    }

    fn trigger_checkout_pr_locally(
        &mut self,
        pr_number: u64,
        head_ref: String,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            return;
        };
        let remote_name = self
            .active_github_remote
            .as_ref()
            .map_or_else(|| "origin".to_string(), |r| r.remote_name.clone());
        let repo_for_check = repo_path.clone();

        self.spawn_repo_write(
            format!("Checking out PR #{pr_number}..."),
            move || checkout_pull_request_locally(&repo_path, &remote_name, pr_number, &head_ref),
            move |ws, res, cx| match res {
                Ok(local_branch) => {
                    ws.status_bar.update(cx, |bar, cx| {
                        bar.push_notice(
                            NoticeLevel::Success,
                            format!("Checked out PR #{pr_number} → {local_branch}"),
                            cx,
                        );
                    });
                    if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                        ws.refresh_active_repo(cx);
                    }
                }
                Err(e) => ws.report_core_error(&e, cx),
            },
            cx,
        );
    }

    fn submit_create_pr(
        &mut self,
        draft: bool,
        open_in_browser_only: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(remote) = self.active_github_remote.clone() else {
            self.push_no_github_remote_notice(cx);
            return;
        };
        let (title, head, base, body) = match self.overlay.as_ref() {
            Some(ActiveOverlay::CreatePrDialog {
                title_input,
                head_input,
                base_input,
                body_input,
                ..
            }) => (
                title_input.read(cx).text().trim().to_string(),
                head_input.read(cx).text().trim().to_string(),
                base_input.read(cx).text().trim().to_string(),
                body_input.read(cx).text().to_string(),
            ),
            _ => return,
        };

        if open_in_browser_only {
            let url = github_compare_pr_url(&remote, &base, &head, Some(&title), Some(&body));
            self.overlay = None;
            let res = open_url_in_browser(&url);
            self.report_core_result(res, Some(url), cx);
            cx.notify();
            return;
        }

        let Some(account) = self.select_github_account_for_host(&remote.host) else {
            self.status_bar.update(cx, |bar, cx| {
                bar.push_notice(
                    NoticeLevel::Warning,
                    if active_locale() == Locale::Tr {
                        "PR oluşturmak için GitHub hesabınızla giriş yapın veya 'Tarayıcıda Aç'ı seçin."
                    } else {
                        "Sign in to GitHub to create a PR via API, or use 'Open in Browser'."
                    },
                    cx,
                );
            });
            return;
        };

        if let Some(ActiveOverlay::CreatePrDialog {
            draft: ref mut d,
            busy: ref mut b,
            ..
        }) = self.overlay
        {
            *d = draft;
            *b = true;
        }
        cx.notify();

        let req = CreatePullRequestRequest {
            title,
            body,
            head,
            base,
            draft,
        };
        let remote_for_check = remote.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let (Some(client), _) =
                        Self::build_github_client_blocking(&remote.host, Some(&account))
                    else {
                        return Err(CoreError::InvalidInput {
                            detail: format!("Invalid GitHub host '{}'", remote.host),
                        });
                    };
                    client.create_pull_request(&remote.owner, &remote.repo, &req)
                })
                .await;

            let _ = this.update(cx, |ws, cx| {
                if matches!(ws.overlay, Some(ActiveOverlay::CreatePrDialog { .. })) {
                    ws.overlay = None;
                }
                match res {
                    Ok(pr) => {
                        let num = pr.number;
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(
                                NoticeLevel::Success,
                                format!("Created PR #{num}: {}", pr.title),
                                cx,
                            );
                        });
                        if ws.active_github_remote.as_ref() == Some(&remote_for_check) {
                            ws.refresh_github_context(cx);
                            ws.select_pull_request(num, cx);
                        }
                    }
                    Err(e) => ws.report_core_error(&e, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reusable clickable CI / GitHub Actions status pill for Top Bar, Commit Log, and PR views.
    pub(crate) fn render_ci_badge_pill(
        &self,
        id: (&'static str, usize),
        git_ref: &str,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let summary = self.ci_by_ref.get(git_ref)?;
        if summary.state == CiAggregateState::None {
            return None;
        }
        let palette = active_palette();
        let (glyph, color) = match summary.state {
            CiAggregateState::Success => ("✓", palette.success.gpui()),
            CiAggregateState::Running => ("◌", palette.warning.gpui()),
            CiAggregateState::Failure => ("✕", palette.danger.gpui()),
            CiAggregateState::Neutral | CiAggregateState::None => ("•", palette.muted.gpui()),
        };
        let ref_key = git_ref.to_string();
        Some(
            div()
                .id(id)
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(palette.card.gpui())
                .border_1()
                .border_color(color)
                .hover(|s| s.bg(palette.hover.gpui()))
                .text_xs()
                .font_family(crate::theme::active_code_font())
                .text_color(color)
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.execute_command(
                            CommandId::OpenCiChecksForRef(ref_key.clone()),
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    }),
                )
                .child(format!(
                    "{glyph} {}/{}",
                    summary.passed_count, summary.total_count
                ))
                .into_any_element(),
        )
    }

    /// Renders the Left Sidebar `PRs` tab with filter chips (All, Assigned, Review, Mine, Drafts)
    /// and clickable PR entries.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_prs_sidebar_panel(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let locale = active_locale();
        let prefs = self.prefs_store.snapshot();
        let current_login = self
            .active_github_remote
            .as_ref()
            .and_then(|r| select_account_for_host(&prefs.github_accounts, &r.host))
            .map(|a| a.login.as_str());

        let filtered = filter_pull_requests(&self.pull_requests, self.pr_filter, current_login);

        let filters = [
            (
                PrFilter::AllOpen,
                if locale == Locale::Tr {
                    "Tümü"
                } else {
                    "All"
                },
            ),
            (
                PrFilter::AssignedToMe,
                if locale == Locale::Tr {
                    "Atanan"
                } else {
                    "Assigned"
                },
            ),
            (
                PrFilter::ReviewRequested,
                if locale == Locale::Tr {
                    "İnceleme"
                } else {
                    "Review"
                },
            ),
            (
                PrFilter::CreatedByMe,
                if locale == Locale::Tr {
                    "Benim"
                } else {
                    "Mine"
                },
            ),
            (
                PrFilter::Drafts,
                if locale == Locale::Tr {
                    "Taslak"
                } else {
                    "Draft"
                },
            ),
        ];

        let mut root = div()
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .overflow_hidden()
            // Top action row (+ New PR, Refresh, Sign In)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .pb(px(3.0))
                    .border_b_1()
                    .border_color(palette.border.gpui())
                    .child(
                        div()
                            .id("pr-sidebar-new")
                            .flex_1()
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(palette.select_soft.gpui())
                            .border_1()
                            .border_color(palette.active_border.gpui())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .text_color(palette.primary.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::OpenCreatePrDialog,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child(if locale == Locale::Tr {
                                "+ PR Oluştur"
                            } else {
                                "+ New PR"
                            }),
                    )
                    .child(
                        div()
                            .id("pr-sidebar-refresh")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_size(px(11.0))
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::RefreshGitHubData, window, cx);
                                }),
                            )
                            .child("↻"),
                    ),
            )
            // Filter pills
            .child(div().flex().flex_wrap().gap(px(2.5)).children(
                filters.into_iter().enumerate().map(|(idx, (f, label))| {
                    let active = self.pr_filter == f;
                    div()
                        .id(("pr-filter-chip", idx))
                        .px(px(5.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(if active {
                            palette.active.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if active {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_size(px(10.5))
                        .text_color(if active {
                            palette.text.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.pr_filter = f;
                                cx.notify();
                            }),
                        )
                        .child(label)
                }),
            ));

        if self.active_github_remote.is_none() {
            root = root.child(
                div()
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(palette.card.gpui())
                    .text_xs()
                    .text_color(palette.subtle.gpui())
                    .child(if locale == Locale::Tr {
                        "Bu depoda GitHub remote algılanmadı. 'GitHub'a Yayınla' veya GitHub hesabı ekleyebilirsiniz."
                    } else {
                        "No GitHub remote detected for this repo. Use 'Publish to GitHub' or sign in."
                    }),
            );
            return root;
        }

        if filtered.is_empty() {
            let msg = if self.is_github_loading() {
                if locale == Locale::Tr {
                    "Pull Request'ler yükleniyor..."
                } else {
                    "Loading Pull Requests..."
                }
            } else if let Some(ref err) = self.github_error {
                err.as_str()
            } else if locale == Locale::Tr {
                "Bu filtrede açık Pull Request yok."
            } else {
                "No open Pull Requests match this filter."
            };
            root = root.child(
                div()
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(palette.card.gpui())
                    .text_xs()
                    .text_color(palette.subtle.gpui())
                    .child(msg.to_string()),
            );
            return root;
        }

        let mut list = div()
            .id("pr-sidebar-list-scroll")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .overflow_y_scroll();

        for (idx, pr) in filtered.into_iter().take(20).enumerate() {
            let selected = self.selected_pr_number == Some(pr.number);
            let pr_num = pr.number;
            let ci_glyph = match pr.ci_state {
                Some(CiAggregateState::Success) => Some(("✓", palette.success.gpui())),
                Some(CiAggregateState::Running) => Some(("◌", palette.warning.gpui())),
                Some(CiAggregateState::Failure) => Some(("✕", palette.danger.gpui())),
                _ => None,
            };
            list = list.child(
                div()
                    .id(("sidebar-pr-row", idx))
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .bg(if selected {
                        palette.select_soft.gpui()
                    } else {
                        palette.card.gpui()
                    })
                    .border_1()
                    .border_color(if selected {
                        palette.active_border.gpui()
                    } else {
                        palette.border.gpui()
                    })
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.select_pull_request(pr_num, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.text.gpui())
                                    .truncate()
                                    .child(format!("#{} {}", pr.number, pr.title)),
                            )
                            .when_some(ci_glyph, |el, (g, col)| {
                                el.child(div().text_xs().text_color(col).child(g))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(format!("@{}", pr.author))
                            .when(pr.draft, |el| {
                                el.child(
                                    div()
                                        .px(px(4.0))
                                        .rounded(px(3.0))
                                        .bg(palette.chrome.gpui())
                                        .text_color(palette.muted.gpui())
                                        .child("Draft"),
                                )
                            })
                            .when(pr.is_fork_pr, |el| {
                                el.child(
                                    div()
                                        .px(px(4.0))
                                        .rounded(px(3.0))
                                        .bg(palette.chrome.gpui())
                                        .text_color(palette.remote.gpui())
                                        .child("Fork"),
                                )
                            }),
                    ),
            );
        }

        root.child(list)
    }

    /// Renders the Center **GitHub Hub & PR Detail / Diff** workspace (`CenterTab::PrDiff`).
    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_pr_center_workspace(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let locale = active_locale();
        let prefs = self.prefs_store.snapshot();

        // 1. GitHub Hub Action Header (Accounts, Clone from GitHub, Publish, Fork Sync, View on GitHub)
        let remote_badge = self.active_github_remote.as_ref().map_or_else(
            || {
                if locale == Locale::Tr {
                    "GitHub remote bağlı değil".to_string()
                } else {
                    "No GitHub remote linked".to_string()
                }
            },
            |r| format!("{} · {}", r.host, r.full_name()),
        );
        let fork_parent = self
            .active_github_repo_info
            .as_ref()
            .filter(|r| r.fork)
            .and_then(|r| r.parent.as_ref())
            .map(|p| p.full_name.clone());

        let header = div()
            .flex_shrink_0()
            .w_full()
            .min_h(px(34.0))
            .px(px(10.0))
            .py(px(5.0))
            .bg(palette.sidebar_bg.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .font_family(crate::theme::active_code_font())
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.text.gpui())
                            .child(remote_badge),
                    )
                    .when_some(fork_parent, |el, parent| {
                        el.child(
                            div()
                                .id("github-sync-fork-btn")
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(palette.select_soft.gpui())
                                .border_1()
                                .border_color(palette.active_border.gpui())
                                .text_xs()
                                .text_color(palette.primary.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        this.execute_command(CommandId::SyncActiveFork, window, cx);
                                    }),
                                )
                                .child(format!(
                                    "⇄ {} ({parent})",
                                    if locale == Locale::Tr {
                                        "Fork Eşitle"
                                    } else {
                                        "Sync Fork"
                                    }
                                )),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(Self::gh_action_chip(
                        "gh-btn-accounts",
                        if prefs.github_accounts.is_empty() {
                            if locale == Locale::Tr {
                                "GitHub Giriş"
                            } else {
                                "Sign In"
                            }
                        } else if locale == Locale::Tr {
                            "+ Hesap"
                        } else {
                            "+ Account"
                        },
                        CommandId::OpenGitHubAuthDialog,
                        cx,
                    ))
                    .child(Self::gh_action_chip(
                        "gh-btn-clone",
                        if locale == Locale::Tr {
                            "GitHub'dan Klonla"
                        } else {
                            "Clone from GitHub"
                        },
                        CommandId::OpenCloneFromGitHubDialog,
                        cx,
                    ))
                    .child(Self::gh_action_chip(
                        "gh-btn-publish",
                        if locale == Locale::Tr {
                            "GitHub'a Yayınla"
                        } else {
                            "Publish to GitHub"
                        },
                        CommandId::OpenPublishGitHubDialog,
                        cx,
                    ))
                    .child(Self::gh_action_chip(
                        "gh-btn-create-pr",
                        if locale == Locale::Tr {
                            "PR Oluştur"
                        } else {
                            "Create PR"
                        },
                        CommandId::OpenCreatePrDialog,
                        cx,
                    ))
                    .when(self.active_github_remote.is_some(), |el| {
                        el.child(
                            div()
                                .id("gh-btn-view")
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(5.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| {
                                    s.bg(palette.hover.gpui())
                                        .border_color(palette.border_strong.gpui())
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(5.0))
                                .text_xs()
                                .text_color(palette.text.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::ViewRepoOnGitHub,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(if locale == Locale::Tr {
                                    "GitHub'da Aç"
                                } else {
                                    "View on GitHub"
                                })
                                .child(render_ui_icon(
                                    UiIcon::ExternalLink,
                                    11.0,
                                    palette.muted.gpui(),
                                )),
                        )
                    }),
            );

        // Connected accounts bar (multi-account + GHES switching)
        let accounts_strip = if prefs.github_accounts.is_empty() {
            None
        } else {
            let mut row = div()
                .flex_shrink_0()
                .w_full()
                .px(px(10.0))
                .py(px(5.0))
                .bg(palette.panel.gpui())
                .border_b_1()
                .border_color(palette.border.gpui())
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0));
            for (idx, acc) in prefs.github_accounts.iter().enumerate() {
                let default_account_id = acc.id.clone();
                let remove_account_id = acc.id.clone();
                row = row.child(
                    div()
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(5.0))
                        .bg(if acc.is_default {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if acc.is_default {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_xs()
                        .child(
                            div()
                                .id(("gh-acc-def", idx))
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .text_color(palette.text.gpui())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::SetDefaultGitHubAccount(
                                                default_account_id.clone(),
                                            ),
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(render_ui_icon(
                                    if acc.is_default {
                                        UiIcon::StarFilled
                                    } else {
                                        UiIcon::Star
                                    },
                                    11.0,
                                    if acc.is_default {
                                        palette.primary.gpui()
                                    } else {
                                        palette.subtle.gpui()
                                    },
                                ))
                                .child(format!("@{} ({} · {})", acc.login, acc.label, acc.host)),
                        )
                        .child(
                            div()
                                .id(("gh-acc-signout", idx))
                                .w(px(16.0))
                                .h(px(16.0))
                                .rounded(px(3.0))
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::SignOutGitHubAccount(
                                                remove_account_id.clone(),
                                            ),
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(render_ui_icon(UiIcon::Close, 9.5, palette.danger.gpui())),
                        ),
                );
            }
            Some(row)
        };

        // 2. Selected Pull Request Detail View
        let body = if let Some(detail) = self.active_pr_detail.clone() {
            let sum = &detail.summary;
            let review_badge = match sum.review_state {
                PrReviewState::Approved => (
                    if locale == Locale::Tr {
                        "Onaylandı"
                    } else {
                        "Approved"
                    },
                    palette.success.gpui(),
                ),
                PrReviewState::ChangesRequested => (
                    if locale == Locale::Tr {
                        "Değişiklik İstendi"
                    } else {
                        "Changes Requested"
                    },
                    palette.danger.gpui(),
                ),
                PrReviewState::Commented => (
                    if locale == Locale::Tr {
                        "Yorumlandı"
                    } else {
                        "Commented"
                    },
                    palette.remote.gpui(),
                ),
                PrReviewState::Pending => (
                    if locale == Locale::Tr {
                        "İnceleme Bekliyor"
                    } else {
                        "Review Pending"
                    },
                    palette.muted.gpui(),
                ),
            };
            let ci_pill = self.render_ci_badge_pill(("pr-detail-ci", 0), &sum.head_sha, cx);
            let pr_num = sum.number;
            let head_ref_co = sum.head_ref.clone();
            let pr_url = sum.html_url.clone();

            // Render Markdown description blocks
            let md_blocks = parse_simple_markdown(&sum.body);
            let mut md_col = div().flex().flex_col().gap(px(5.0)).w_full();
            if md_blocks.is_empty() {
                md_col = md_col.child(div().text_xs().text_color(palette.subtle.gpui()).child(
                    if locale == Locale::Tr {
                        "PR açıklaması girilmemiş."
                    } else {
                        "No description provided."
                    },
                ));
            } else {
                for block in md_blocks.into_iter().take(40) {
                    match block {
                        MarkdownBlock::Heading { level, text } => {
                            let el = div()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(palette.text.gpui())
                                .pt(px(4.0))
                                .child(text);
                            md_col = md_col.child(if level <= 1 {
                                el.text_sm()
                            } else {
                                el.text_xs()
                            });
                        }
                        MarkdownBlock::Paragraph(text) => {
                            md_col = md_col
                                .child(div().text_xs().text_color(palette.text.gpui()).child(text));
                        }
                        MarkdownBlock::BulletItem(text) => {
                            md_col = md_col.child(
                                div()
                                    .pl(px(8.0))
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .child(format!("• {text}")),
                            );
                        }
                        MarkdownBlock::TaskItem { checked, text } => {
                            md_col = md_col.child(
                                div()
                                    .pl(px(8.0))
                                    .text_xs()
                                    .text_color(if checked {
                                        palette.success.gpui()
                                    } else {
                                        palette.text.gpui()
                                    })
                                    .child(format!("{} {text}", if checked { "☑" } else { "☐" })),
                            );
                        }
                        MarkdownBlock::Quote(text) => {
                            md_col = md_col.child(
                                div()
                                    .pl(px(8.0))
                                    .border_l_2()
                                    .border_color(palette.active_border.gpui())
                                    .text_xs()
                                    .text_color(palette.muted.gpui())
                                    .child(text),
                            );
                        }
                        MarkdownBlock::CodeBlock { code, .. } => {
                            md_col = md_col.child(
                                div()
                                    .p(px(8.0))
                                    .rounded(px(6.0))
                                    .bg(palette.chrome.gpui())
                                    .border_1()
                                    .border_color(palette.border.gpui())
                                    .font_family(crate::theme::active_code_font())
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .child(code),
                            );
                        }
                        MarkdownBlock::Divider => {
                            md_col =
                                md_col.child(div().w_full().h(px(1.0)).bg(palette.border.gpui()));
                        }
                    }
                }
            }

            // Changed files selector + selected file patch preview
            let mut files_row = div().flex().flex_wrap().gap(px(4.0));
            for (idx, f) in detail.files.iter().enumerate() {
                let active = idx == self.selected_pr_file_idx;
                files_row = files_row.child(
                    div()
                        .id(("pr-file-pill", idx))
                        .px(px(7.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if active {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_xs()
                        .font_family(crate::theme::active_code_font())
                        .text_color(palette.text.gpui())
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.selected_pr_file_idx = idx;
                                cx.notify();
                            }),
                        )
                        .child(format!(
                            "{} (+{} -{})",
                            f.filename, f.additions, f.deletions
                        )),
                );
            }

            let selected_patch = detail
                .files
                .get(self.selected_pr_file_idx)
                .and_then(|f| f.patch.as_deref())
                .unwrap_or("");
            let mut patch_col = div()
                .w_full()
                .p(px(8.0))
                .rounded(px(6.0))
                .bg(palette.chrome.gpui())
                .border_1()
                .border_color(palette.border.gpui())
                .font_family(crate::theme::active_code_font())
                .text_xs()
                .flex()
                .flex_col()
                .gap(px(1.0));
            for line in selected_patch.lines().take(120) {
                let (bg, fg) = if line.starts_with('+') {
                    (palette.diff.add_line_bg.gpui(), palette.success.gpui())
                } else if line.starts_with('-') {
                    (palette.diff.del_line_bg.gpui(), palette.danger.gpui())
                } else if line.starts_with("@@") {
                    (palette.diff.hunk_bg.gpui(), palette.primary.gpui())
                } else {
                    (gpui::rgba(0x0000_0000), palette.text.gpui())
                };
                patch_col = patch_col.child(
                    div()
                        .w_full()
                        .px(px(4.0))
                        .bg(bg)
                        .text_color(fg)
                        .child(line.to_string()),
                );
            }

            div()
                .id("pr-detail-scroll-body")
                .flex_1()
                .min_h_0()
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .child(format!("#{} {}", sum.number, sum.title)),
                                )
                                .child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(palette.card.gpui())
                                        .border_1()
                                        .border_color(review_badge.1)
                                        .text_xs()
                                        .text_color(review_badge.1)
                                        .child(review_badge.0),
                                )
                                .when_some(ci_pill, ParentElement::child),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("pr-checkout-local-btn")
                                        .px(px(10.0))
                                        .py(px(4.0))
                                        .rounded(px(6.0))
                                        .bg(palette.primary.gpui())
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.primary_text.gpui())
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                this.execute_command(
                                                    CommandId::CheckoutPrLocally {
                                                        number: pr_num,
                                                        head_ref: head_ref_co.clone(),
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child(if locale == Locale::Tr {
                                            "PR Branch'ini Yerelde Checkout Et"
                                        } else {
                                            "Checkout PR Locally"
                                        }),
                                )
                                .when(!pr_url.is_empty(), |el| {
                                    el.child(Self::gh_action_chip(
                                        "pr-open-web-btn",
                                        "GitHub ↗",
                                        CommandId::OpenUrlExternal(pr_url),
                                        cx,
                                    ))
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.0))
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .child(format!(
                            "@{} · {} → {}{}",
                            sum.author,
                            sum.head_ref,
                            sum.base_ref,
                            if sum.is_fork_pr { " (fork PR)" } else { "" }
                        ))
                        .children(sum.labels.iter().map(|lbl| {
                            div()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(999.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border_strong.gpui())
                                .text_xs()
                                .text_color(palette.text.gpui())
                                .child(lbl.name.clone())
                        })),
                )
                .child(
                    div()
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .child(md_col),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.muted.gpui())
                        .child(format!(
                            "{} ({})",
                            if locale == Locale::Tr {
                                "Değişen Dosyalar"
                            } else {
                                "Changed Files"
                            },
                            detail.files.len()
                        )),
                )
                .child(files_row)
                .when(!selected_patch.is_empty(), |el| el.child(patch_col))
                .into_any_element()
        } else {
            let signed_in_account = prefs
                .github_accounts
                .iter()
                .find(|a| a.is_default)
                .or_else(|| prefs.github_accounts.first());
            let open_pr_count = self.pull_requests.len();
            let repo_summary_line = self.active_github_remote.as_ref().map_or_else(
                || {
                    if locale == Locale::Tr {
                        "Bağlı GitHub deposu yok".to_string()
                    } else {
                        "No GitHub repository linked".to_string()
                    }
                },
                |r| {
                    if locale == Locale::Tr {
                        format!("{} · {} açık Pull Request", r.full_name(), open_pr_count)
                    } else {
                        format!("{} · {} open Pull Requests", r.full_name(), open_pr_count)
                    }
                },
            );
            let account_status = signed_in_account.map_or_else(
                || {
                    if locale == Locale::Tr {
                        "GitHub hesabı bağlı değil"
                    } else {
                        "No GitHub account connected"
                    }
                    .to_string()
                },
                |acc| {
                    if locale == Locale::Tr {
                        format!("Bağlı hesap: @{} ({})", acc.login, acc.host)
                    } else {
                        format!("Signed in as @{} ({})", acc.login, acc.host)
                    }
                },
            );
            let has_account = signed_in_account.is_some();

            let empty_secondary_btn =
                |id: &'static str,
                 icon: UiIcon,
                 label: &'static str,
                 cmd: CommandId,
                 cx: &mut Context<Self>| {
                    div()
                        .id(id)
                        .h(px(26.0))
                        .px(px(10.0))
                        .rounded(px(5.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .hover(|s| {
                            s.bg(palette.hover.gpui())
                                .border_color(palette.border_strong.gpui())
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(palette.text.gpui())
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.execute_command(cmd.clone(), window, cx);
                            }),
                        )
                        .child(render_ui_icon(icon, 12.0, palette.muted.gpui()))
                        .child(label)
                };

            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .p(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(560.0))
                        .p(px(18.0))
                        .rounded(px(8.0))
                        .bg(palette.sidebar_bg.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .child(if locale == Locale::Tr {
                                            "GitHub ve Pull Request Çalışma Alanı"
                                        } else {
                                            "GitHub & Pull Request Workspace"
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .line_height(px(17.0))
                                        .text_color(palette.muted.gpui())
                                        .child(if locale == Locale::Tr {
                                            "Sol kenar çubuğundan bir Pull Request seçin veya aşağıdaki hızlı işlemlerle GitHub hesabınızı bağlayın, depo klonlayın ya da yeni PR oluşturun."
                                        } else {
                                            "Select a Pull Request from the sidebar, or use the quick actions below to sign in to GitHub, clone repositories, publish your repo, or create a PR."
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .w_full()
                                .px(px(10.0))
                                .py(px(8.0))
                                .rounded(px(6.0))
                                .bg(palette.panel.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .text_xs()
                                .child(
                                    div()
                                        .font_family(crate::theme::active_code_font())
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(palette.text.gpui())
                                        .child(repo_summary_line),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded(px(999.0))
                                                .flex_shrink_0()
                                                .bg(if has_account {
                                                    palette.success.gpui()
                                                } else {
                                                    palette.subtle.gpui()
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_color(if has_account {
                                                    palette.success.gpui()
                                                } else {
                                                    palette.subtle.gpui()
                                                })
                                                .child(account_status),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .w_full()
                                .pt(px(2.0))
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("gh-empty-primary-cta")
                                        .h(px(26.0))
                                        .px(px(11.0))
                                        .rounded(px(5.0))
                                        .bg(palette.primary.gpui())
                                        .border_1()
                                        .border_color(palette.primary.gpui())
                                        .hover(|s| s.opacity(0.92))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(5.0))
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.primary_text.gpui())
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                let cmd = if has_account {
                                                    CommandId::OpenCreatePrDialog
                                                } else {
                                                    CommandId::OpenGitHubAuthDialog
                                                };
                                                this.execute_command(cmd, window, cx);
                                            }),
                                        )
                                        .child(render_ui_icon(
                                            UiIcon::PullRequest,
                                            12.0,
                                            palette.primary_text.gpui(),
                                        ))
                                        .child(if has_account {
                                            if locale == Locale::Tr {
                                                "Pull Request Oluştur"
                                            } else {
                                                "Create Pull Request"
                                            }
                                        } else if locale == Locale::Tr {
                                            "GitHub ile Giriş Yap"
                                        } else {
                                            "Sign In to GitHub"
                                        }),
                                )
                                .child(empty_secondary_btn(
                                    "gh-empty-clone",
                                    UiIcon::Download,
                                    if locale == Locale::Tr {
                                        "GitHub'dan Klonla"
                                    } else {
                                        "Clone from GitHub"
                                    },
                                    CommandId::OpenCloneFromGitHubDialog,
                                    cx,
                                ))
                                .child(empty_secondary_btn(
                                    "gh-empty-publish",
                                    UiIcon::ArrowUp,
                                    if locale == Locale::Tr {
                                        "GitHub'a Yayınla"
                                    } else {
                                        "Publish to GitHub"
                                    },
                                    CommandId::OpenPublishGitHubDialog,
                                    cx,
                                ))
                                .child(empty_secondary_btn(
                                    "gh-empty-refresh",
                                    UiIcon::Refresh,
                                    if locale == Locale::Tr {
                                        "Yenile"
                                    } else {
                                        "Refresh"
                                    },
                                    CommandId::RefreshGitHubData,
                                    cx,
                                )),
                        ),
                )
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .when_some(accounts_strip, ParentElement::child)
            .child(body)
    }

    fn gh_action_chip(
        id: &'static str,
        label: &'static str,
        cmd: CommandId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        div()
            .id(id)
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(5.0))
            .bg(palette.card.gpui())
            .border_1()
            .border_color(palette.border.gpui())
            .hover(|s| {
                s.bg(palette.hover.gpui())
                    .border_color(palette.border_strong.gpui())
            })
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(palette.text.gpui())
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.execute_command(cmd.clone(), window, cx);
                }),
            )
            .child(label)
    }

    /// Renders all GitHub modals (`GitHubAuthDialog`, `CloneFromGitHubDialog`, `PublishGitHubDialog`,
    /// `CreatePrDialog`, `CiChecksDialog`).
    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_github_modal(
        &mut self,
        overlay: ActiveOverlay,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let palette = active_palette();
        let locale = active_locale();

        let backdrop = |cx: &mut Context<Self>| {
            div()
                .id("github-modal-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .p(px(20.0))
                .bg(gpui::rgba(0x00_00_00_94))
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
        };
        let card = |w: f32| {
            div()
                .id("github-modal-card")
                .w(px(w))
                .max_w_full()
                .p(px(14.0))
                .rounded(px(10.0))
                .bg(palette.popup.gpui())
                .border_1()
                .border_color(palette.border_strong.gpui())
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        let cancel_btn = |cx: &mut Context<Self>| {
            div()
                .id("github-modal-cancel")
                .h(px(28.0))
                .px(px(12.0))
                .rounded(px(5.0))
                .bg(palette.card.gpui())
                .border_1()
                .border_color(palette.border.gpui())
                .hover(|s| {
                    s.bg(palette.hover.gpui())
                        .border_color(palette.border_strong.gpui())
                })
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(palette.text.gpui())
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.overlay = None;
                        cx.notify();
                    }),
                )
                .child(if locale == Locale::Tr {
                    "Kapat"
                } else {
                    "Close"
                })
        };

        match overlay {
            ActiveOverlay::GitHubAuthDialog {
                tab,
                device_flow,
                busy,
                error,
                host_input,
                label_input,
                token_input,
            } => {
                let prefs = self.prefs_store.snapshot();
                let current_host = {
                    let raw = host_input.read(cx).text().trim().to_string();
                    if raw.is_empty() {
                        DEFAULT_GITHUB_HOST.to_string()
                    } else {
                        raw
                    }
                };
                let pat_url = github_pat_creation_url(&current_host);
                let oauth_apps_url = github_oauth_apps_url(&current_host);

                let connected_accounts = if prefs.github_accounts.is_empty() {
                    None
                } else {
                    let mut list = div()
                        .flex_shrink_0()
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(palette.muted.gpui())
                                .child(if locale == Locale::Tr {
                                    "Bağlı Hesaplar"
                                } else {
                                    "Connected Accounts"
                                }),
                        );
                    for (idx, acc) in prefs.github_accounts.iter().enumerate() {
                        let def_id = acc.id.clone();
                        let signout_id = acc.id.clone();
                        list = list.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(6.0))
                                .bg(if acc.is_default {
                                    palette.select_soft.gpui()
                                } else {
                                    palette.panel.gpui()
                                })
                                .border_1()
                                .border_color(if acc.is_default {
                                    palette.active_border.gpui()
                                } else {
                                    palette.border.gpui()
                                })
                                .text_xs()
                                .child(
                                    div()
                                        .id(("auth-modal-acc-def", idx))
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                let _ = this.prefs_store.update(|p| {
                                                    if let Some(target_host) = p
                                                        .github_accounts
                                                        .iter()
                                                        .find(|a| a.id == def_id)
                                                        .map(|a| a.host.clone())
                                                    {
                                                        for a in &mut p.github_accounts {
                                                            if a.host
                                                                .eq_ignore_ascii_case(&target_host)
                                                            {
                                                                a.is_default = a.id == def_id;
                                                            }
                                                        }
                                                    }
                                                });
                                                this.refresh_github_context(cx);
                                                cx.notify();
                                            }),
                                        )
                                        .child(render_ui_icon(
                                            if acc.is_default {
                                                UiIcon::StarFilled
                                            } else {
                                                UiIcon::Star
                                            },
                                            12.0,
                                            if acc.is_default {
                                                palette.primary.gpui()
                                            } else {
                                                palette.subtle.gpui()
                                            },
                                        ))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(palette.text.gpui())
                                                .font_weight(if acc.is_default {
                                                    gpui::FontWeight::SEMIBOLD
                                                } else {
                                                    gpui::FontWeight::NORMAL
                                                })
                                                .child(format!(
                                                    "@{} · {} ({})",
                                                    acc.login, acc.label, acc.host
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("auth-modal-acc-rm", idx))
                                        .flex_shrink_0()
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(palette.card.gpui())
                                        .border_1()
                                        .border_color(palette.border.gpui())
                                        .hover(|s| {
                                            s.bg(palette.hover.gpui())
                                                .border_color(palette.danger.gpui())
                                        })
                                        .text_size(px(11.0))
                                        .text_color(palette.danger.gpui())
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                let mut accounts =
                                                    this.prefs_store.snapshot().github_accounts;
                                                let res = remove_github_account(
                                                    &mut accounts,
                                                    &signout_id,
                                                    &OsKeyringVault,
                                                );
                                                if res.is_ok() {
                                                    let _ = this.prefs_store.update(|p| {
                                                        p.github_accounts = accounts;
                                                    });
                                                    this.refresh_github_context(cx);
                                                } else {
                                                    this.report_core_result(res, None, cx);
                                                }
                                                cx.notify();
                                            }),
                                        )
                                        .child(if locale == Locale::Tr {
                                            "Çıkış"
                                        } else {
                                            "Sign Out"
                                        }),
                                ),
                        );
                    }
                    Some(list)
                };

                let token_for_tabs = token_input.clone();
                let tab_btn = |id: &'static str,
                               target: GitHubAuthTab,
                               title: &'static str,
                               cx: &mut Context<Self>| {
                    let active = tab == target;
                    let token_btn = token_for_tabs.clone();
                    div()
                        .id(id)
                        .flex_1()
                        .min_w_0()
                        .h(px(28.0))
                        .px(px(8.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            palette.select_soft.gpui()
                        } else {
                            gpui::rgba(0x00_00_00_00)
                        })
                        .border_1()
                        .border_color(if active {
                            palette.active_border.gpui()
                        } else {
                            gpui::rgba(0x00_00_00_00)
                        })
                        .when(!active, |el| el.hover(|s| s.bg(palette.hover.gpui())))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.5))
                        .font_weight(if active {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .text_color(if active {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                match target {
                                    GitHubAuthTab::QuickSignIn => {
                                        token_btn.update(cx, crate::text_field::TextField::clear);
                                    }
                                    GitHubAuthTab::PersonalAccessToken => {
                                        token_btn.update(cx, |f, cx| {
                                            f.set_placeholder("ghp_... / github_pat_...", cx);
                                            f.clear(cx);
                                            f.focus(window, cx);
                                        });
                                    }
                                    GitHubAuthTab::DeviceFlow => {
                                        let cid = resolve_oauth_client_id(
                                            this.prefs_store
                                                .snapshot()
                                                .github_oauth_client_id
                                                .as_deref(),
                                        );
                                        token_btn.update(cx, |f, cx| {
                                            f.set_placeholder(
                                                "Ov23li... (GitHub OAuth App Client ID)",
                                                cx,
                                            );
                                            f.set_text(cid, cx);
                                            f.focus(window, cx);
                                        });
                                    }
                                }
                                this.update_github_auth_dialog(target, None, false, None);
                                cx.notify();
                            }),
                        )
                        .child(div().truncate().child(title))
                };

                let auth_header = div()
                    .flex_shrink_0()
                    .px(px(16.0))
                    .py(px(12.0))
                    .bg(palette.sidebar_bg.gpui())
                    .border_b_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(palette.text.gpui())
                                    .child(if locale == Locale::Tr {
                                        "GitHub Giriş ve Hesaplar"
                                    } else {
                                        "GitHub Sign In & Accounts"
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(palette.muted.gpui())
                                    .child(if locale == Locale::Tr {
                                        "OS Kasa · Çoklu Hesap ve GitHub Enterprise (GHES)"
                                    } else {
                                        "OS Keyring Vault · Multi-Account & GitHub Enterprise (GHES)"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("auth-modal-close-x")
                            .flex_shrink_0()
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.overlay = None;
                                    cx.notify();
                                }),
                            )
                            .child(render_ui_icon(UiIcon::Close, 13.0, palette.muted.gpui())),
                    );

                let auth_body = div()
                    .id("auth-modal-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(16.0))
                    .py(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .when_some(connected_accounts, ParentElement::child)
                    // Full-width segmented mode switcher tabs
                    .child(
                        div()
                            .flex_shrink_0()
                            .w_full()
                            .p(px(3.0))
                            .rounded(px(7.0))
                            .bg(palette.chrome.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .child(tab_btn(
                                "auth-tab-quick",
                                GitHubAuthTab::QuickSignIn,
                                if locale == Locale::Tr {
                                    "Hızlı Giriş (Git / gh)"
                                } else {
                                    "Quick Sign-In (Git / gh)"
                                },
                                cx,
                            ))
                            .child(tab_btn(
                                "auth-tab-pat",
                                GitHubAuthTab::PersonalAccessToken,
                                "Personal Access Token",
                                cx,
                            ))
                            .child(tab_btn(
                                "auth-tab-device",
                                GitHubAuthTab::DeviceFlow,
                                "OAuth Device Flow",
                                cx,
                            )),
                    )
                    // Host + Label side-by-side
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_start()
                            .gap(px(10.0))
                            .w_full()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(palette.muted.gpui())
                                            .child(if locale == Locale::Tr {
                                                "GitHub Sunucusu"
                                            } else {
                                                "GitHub Host"
                                            }),
                                    )
                                    .child(host_input),
                            )
                            .child(
                                div()
                                    .w(px(176.0))
                                    .flex_shrink_0()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(palette.muted.gpui())
                                            .child(if locale == Locale::Tr {
                                                "Hesap Etiketi"
                                            } else {
                                                "Account Label"
                                            }),
                                    )
                                    .child(label_input),
                            ),
                    )
                    // Tab-specific section
                    .when(tab == GitHubAuthTab::QuickSignIn, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .p(px(12.0))
                                .rounded(px(8.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(render_ui_icon(
                                            UiIcon::Check,
                                            13.0,
                                            palette.primary.gpui(),
                                        ))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.text.gpui())
                                                .child(if locale == Locale::Tr {
                                                    "Tek tıkla mevcut GitHub oturumunuzu kullanın"
                                                } else {
                                                    "Use your existing GitHub session in one click"
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .line_height(px(17.0))
                                        .text_color(palette.muted.gpui())
                                        .child(if locale == Locale::Tr {
                                            "Sistemdeki GitHub CLI (gh) veya Git Credential Manager oturumunu otomatik algılar (oturum yoksa tarayıcı giriş penceresini açar) ve belirteci güvenli OS kasasında saklar."
                                        } else {
                                            "Automatically imports your GitHub CLI (gh) or Git Credential Manager session (or launches Git Credential Manager browser sign-in) and saves the verified token in the OS Credential Vault."
                                        }),
                                ),
                        )
                    })
                    .when(tab == GitHubAuthTab::PersonalAccessToken, |el| {
                        let pat_url_open = pat_url.clone();
                        let token_pat_render = token_input.clone();
                        let token_pat_paste = token_input.clone();
                        el.child(
                            div()
                                .flex_shrink_0()
                                .p(px(12.0))
                                .rounded(px(8.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(palette.muted.gpui())
                                                .child("Personal Access Token"),
                                        )
                                        .child(
                                            div()
                                                .id("auth-pat-create-url")
                                                .px(px(8.0))
                                                .py(px(3.0))
                                                .rounded(px(5.0))
                                                .bg(palette.panel.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .hover(|s| {
                                                    s.bg(palette.hover.gpui())
                                                        .border_color(palette.border_strong.gpui())
                                                })
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .text_size(px(11.0))
                                                .text_color(palette.primary.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        let res = open_url_in_browser(&pat_url_open);
                                                        this.report_core_result(res, None, cx);
                                                    }),
                                                )
                                                .child(if locale == Locale::Tr {
                                                    "GitHub'da Token Oluştur"
                                                } else {
                                                    "Generate Token on GitHub"
                                                })
                                                .child(render_ui_icon(
                                                    UiIcon::ExternalLink,
                                                    10.0,
                                                    palette.primary.gpui(),
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div().flex_1().min_w_0().child(token_pat_render),
                                        )
                                        .child(
                                            div()
                                                .id("auth-pat-paste-btn")
                                                .flex_shrink_0()
                                                .px(px(10.0))
                                                .h(px(30.0))
                                                .rounded(px(5.0))
                                                .bg(palette.panel.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .hover(|s| {
                                                    s.bg(palette.hover.gpui())
                                                        .border_color(palette.border_strong.gpui())
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |_this, _, window, cx| {
                                                        if let Some(item) =
                                                            cx.read_from_clipboard()
                                                            && let Some(text) = item.text()
                                                        {
                                                            let clean = text.trim().to_string();
                                                            token_pat_paste.update(cx, |f, cx| {
                                                                f.set_text(clean, cx);
                                                                f.focus(window, cx);
                                                            });
                                                        }
                                                    }),
                                                )
                                                .child(if locale == Locale::Tr {
                                                    "Yapıştır"
                                                } else {
                                                    "Paste"
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .line_height(px(16.0))
                                        .text_color(palette.subtle.gpui())
                                        .child(if locale == Locale::Tr {
                                            "Klasik (ghp_...) veya Fine-Grained (github_pat_...) token desteklenir. Önerilen yetkiler: repo, read:org, read:user."
                                        } else {
                                            "Supports Classic (ghp_...) and Fine-Grained (github_pat_...) tokens. Recommended scopes: repo, read:org, read:user."
                                        }),
                                ),
                        )
                    })
                    .when(tab == GitHubAuthTab::DeviceFlow, |el| {
                        let oauth_url_open = oauth_apps_url.clone();
                        el.child(
                            div()
                                .flex_shrink_0()
                                .p(px(12.0))
                                .rounded(px(8.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(palette.muted.gpui())
                                                .child("GitHub OAuth App Client ID"),
                                        )
                                        .child(
                                            div()
                                                .id("auth-oauth-apps-url")
                                                .px(px(8.0))
                                                .py(px(3.0))
                                                .rounded(px(5.0))
                                                .bg(palette.panel.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .hover(|s| {
                                                    s.bg(palette.hover.gpui())
                                                        .border_color(palette.border_strong.gpui())
                                                })
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .text_size(px(11.0))
                                                .text_color(palette.primary.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        let res =
                                                            open_url_in_browser(&oauth_url_open);
                                                        this.report_core_result(res, None, cx);
                                                    }),
                                                )
                                                .child(if locale == Locale::Tr {
                                                    "OAuth App Ayarları"
                                                } else {
                                                    "OAuth App Settings"
                                                })
                                                .child(render_ui_icon(
                                                    UiIcon::ExternalLink,
                                                    10.0,
                                                    palette.primary.gpui(),
                                                )),
                                        ),
                                )
                                .child(token_input.clone())
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .line_height(px(16.0))
                                        .text_color(palette.subtle.gpui())
                                        .child(if locale == Locale::Tr {
                                            "Kendi GitHub OAuth App Client ID'nizi (Device Flow etkin) girin veya GITRUST_GITHUB_CLIENT_ID ortam değişkenini tanımlayın."
                                        } else {
                                            "Enter your GitHub OAuth App Client ID (with Device Flow enabled) or set GITRUST_GITHUB_CLIENT_ID."
                                        }),
                                ),
                        )
                    })
                    .when_some(device_flow, |el, flow| {
                        let uri_open = flow.verification_uri.clone();
                        let uri_label = flow.verification_uri.clone();
                        let code_copy = flow.user_code.clone();
                        el.child(
                            div()
                                .flex_shrink_0()
                                .p(px(12.0))
                                .rounded(px(8.0))
                                .bg(palette.select_soft.gpui())
                                .border_1()
                                .border_color(palette.active_border.gpui())
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .font_family(crate::theme::active_code_font())
                                        .text_base()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.primary.gpui())
                                        .child(flow.user_code),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .line_height(px(16.0))
                                        .text_color(palette.text.gpui())
                                        .child(flow.status_message),
                                )
                                .child(
                                    div()
                                        .font_family(crate::theme::active_code_font())
                                        .text_size(px(11.0))
                                        .text_color(palette.muted.gpui())
                                        .child(uri_label),
                                )
                                .child(
                                    div()
                                        .pt(px(2.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id("auth-device-copy")
                                                .h(px(26.0))
                                                .px(px(10.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .hover(|s| s.bg(palette.hover.gpui()))
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                code_copy.clone(),
                                                            ),
                                                        );
                                                        this.status_bar.update(cx, |bar, cx| {
                                                            bar.push_notice(
                                                                NoticeLevel::Info,
                                                                if active_locale() == Locale::Tr {
                                                                    "Doğrulama kodu panoya kopyalandı."
                                                                } else {
                                                                    "Verification code copied to clipboard."
                                                                },
                                                                cx,
                                                            );
                                                        });
                                                    }),
                                                )
                                                .child(render_ui_icon(
                                                    UiIcon::Copy,
                                                    11.0,
                                                    palette.muted.gpui(),
                                                ))
                                                .child(if locale == Locale::Tr {
                                                    "Kodu Kopyala"
                                                } else {
                                                    "Copy Code"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("auth-device-open-url")
                                                .h(px(26.0))
                                                .px(px(10.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .hover(|s| s.bg(palette.hover.gpui()))
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_xs()
                                                .text_color(palette.primary.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        let res = open_url_in_browser(&uri_open);
                                                        this.report_core_result(res, None, cx);
                                                    }),
                                                )
                                                .child(if locale == Locale::Tr {
                                                    "Doğrulama Sayfasını Aç"
                                                } else {
                                                    "Open Verification URL"
                                                })
                                                .child(render_ui_icon(
                                                    UiIcon::ExternalLink,
                                                    10.0,
                                                    palette.primary.gpui(),
                                                )),
                                        ),
                                ),
                        )
                    })
                    .when_some(error, |el, err| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .p(px(10.0))
                                .rounded(px(6.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.danger.gpui())
                                .flex()
                                .items_start()
                                .gap(px(7.0))
                                .child(render_ui_icon(
                                    UiIcon::Warning,
                                    13.0,
                                    palette.danger.gpui(),
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .line_height(px(16.0))
                                        .text_color(palette.danger.gpui())
                                        .child(err),
                                ),
                        )
                    });

                let auth_footer = div()
                    .flex_shrink_0()
                    .px(px(16.0))
                    .py(px(12.0))
                    .bg(palette.sidebar_bg.gpui())
                    .border_t_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(cancel_btn(cx))
                    .child(
                        div()
                            .id("auth-modal-submit")
                            .h(px(28.0))
                            .px(px(14.0))
                            .rounded(px(5.0))
                            .bg(palette.primary.gpui())
                            .border_1()
                            .border_color(palette.primary.gpui())
                            .when(busy, |el| el.opacity(0.65))
                            .when(!busy, |el| el.hover(|s| s.opacity(0.92)).cursor_pointer())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.primary_text.gpui())
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if !busy {
                                        this.submit_active_github_auth_dialog(cx);
                                    }
                                }),
                            )
                            .child(if busy {
                                if locale == Locale::Tr {
                                    "Doğrulanıyor..."
                                } else {
                                    "Signing in..."
                                }
                            } else {
                                match tab {
                                    GitHubAuthTab::QuickSignIn => {
                                        if locale == Locale::Tr {
                                            "Git / GitHub CLI ile Giriş Yap"
                                        } else {
                                            "Sign In with Git / gh CLI"
                                        }
                                    }
                                    GitHubAuthTab::PersonalAccessToken => {
                                        if locale == Locale::Tr {
                                            "PAT Doğrula ve Kaydet"
                                        } else {
                                            "Verify & Save PAT"
                                        }
                                    }
                                    GitHubAuthTab::DeviceFlow => {
                                        if locale == Locale::Tr {
                                            "Tarayıcıda Yetkilendir"
                                        } else {
                                            "Authorize in Browser"
                                        }
                                    }
                                }
                            }),
                    );

                Some(
                    backdrop(cx)
                        .child(
                            div()
                                .id("github-auth-modal-card")
                                .w(px(560.0))
                                .max_w_full()
                                .max_h(px(640.0))
                                .rounded(px(10.0))
                                .bg(palette.panel.gpui())
                                .border_1()
                                .border_color(palette.border_strong.gpui())
                                .shadow_lg()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(auth_header)
                                .child(auth_body)
                                .child(auth_footer),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::CloneFromGitHubDialog {
                category,
                use_ssh,
                destination_input,
            } => {
                let query = self.github_repo_search_input.read(cx).text().to_string();
                let matching: Vec<GitHubRepoInfo> = self
                    .cloneable_github_repos
                    .iter()
                    .filter(|r| category.is_none_or(|c| r.category == c))
                    .filter(|r| {
                        query.trim().is_empty() || fuzzy_match(&query, &r.full_name).is_some()
                    })
                    .take(12)
                    .cloned()
                    .collect();

                let cats = [
                    (
                        None,
                        if locale == Locale::Tr {
                            "Tümü"
                        } else {
                            "All"
                        },
                    ),
                    (
                        Some(GitHubRepoCategory::Owned),
                        if locale == Locale::Tr {
                            "Kendi"
                        } else {
                            "Owned"
                        },
                    ),
                    (
                        Some(GitHubRepoCategory::Organization),
                        if locale == Locale::Tr {
                            "Organizasyon"
                        } else {
                            "Org"
                        },
                    ),
                    (
                        Some(GitHubRepoCategory::Starred),
                        if locale == Locale::Tr {
                            "Yıldızlı"
                        } else {
                            "Starred"
                        },
                    ),
                ];

                let mut rows = div()
                    .id("clone-gh-rows-scroll")
                    .w_full()
                    .max_h(px(260.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(3.0));
                if matching.is_empty() {
                    rows = rows.child(
                        div()
                            .p(px(10.0))
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(
                                if self.is_github_loading() {
                                    if locale == Locale::Tr {
                                        "GitHub repoları yükleniyor..."
                                    } else {
                                        "Loading GitHub repositories..."
                                    }
                                } else if let Some(ref err) = self.github_error {
                                    err.as_str()
                                } else if locale == Locale::Tr {
                                    "Eşleşen depo bulunamadı."
                                } else {
                                    "No matching repositories."
                                }
                                .to_string(),
                            ),
                    );
                } else {
                    for (idx, repo) in matching.into_iter().enumerate() {
                        let repo_clone = repo.clone();
                        rows = rows.child(
                            div()
                                .id(("clone-gh-row", idx))
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(6.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.text.gpui())
                                                .truncate()
                                                .child(format!(
                                                    "{}{}",
                                                    repo.full_name,
                                                    if repo.private { " 🔒" } else { "" }
                                                )),
                                        )
                                        .when_some(repo.description.clone(), |el, d| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(palette.subtle.gpui())
                                                    .truncate()
                                                    .child(d),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .id(("clone-gh-go", idx))
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(palette.primary.gpui())
                                        .text_xs()
                                        .text_color(palette.primary_text.gpui())
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.clone_selected_github_repo(
                                                    &repo_clone,
                                                    use_ssh,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child(if locale == Locale::Tr {
                                            "Klonla"
                                        } else {
                                            "Clone"
                                        }),
                                ),
                        );
                    }
                }

                Some(
                    backdrop(cx)
                        .child(
                            card(560.0)
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .child(if locale == Locale::Tr {
                                            "GitHub'dan Depo Klonla"
                                        } else {
                                            "Clone Repository from GitHub"
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(6.0))
                                        .child(div().flex().gap(px(4.0)).children(
                                            cats.into_iter().enumerate().map(|(i, (cat, lbl))| {
                                                let active = category == cat;
                                                div()
                                                    .id(("clone-gh-cat", i))
                                                    .px(px(8.0))
                                                    .py(px(3.0))
                                                    .rounded(px(5.0))
                                                    .bg(if active {
                                                        palette.active.gpui()
                                                    } else {
                                                        palette.card.gpui()
                                                    })
                                                    .border_1()
                                                    .border_color(palette.border.gpui())
                                                    .text_xs()
                                                    .text_color(palette.text.gpui())
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            if let Some(
                                                                ActiveOverlay::CloneFromGitHubDialog {
                                                                    category: ref mut c,
                                                                    ..
                                                                },
                                                            ) = this.overlay
                                                            {
                                                                *c = cat;
                                                            }
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .child(lbl)
                                            }),
                                        ))
                                        .child(
                                            div()
                                                .id("clone-gh-proto-toggle")
                                                .px(px(7.0))
                                                .py(px(3.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .font_family(crate::theme::active_code_font())
                                                .text_xs()
                                                .text_color(palette.primary.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        if let Some(
                                                            ActiveOverlay::CloneFromGitHubDialog {
                                                                use_ssh: ref mut s,
                                                                ..
                                                            },
                                                        ) = this.overlay
                                                        {
                                                            *s = !*s;
                                                        }
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(if use_ssh { "SSH" } else { "HTTPS" }),
                                        ),
                                )
                                .child(self.github_repo_search_input.clone())
                                .child({
                                    let dest_browse = destination_input.clone();
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(div().flex_1().min_w_0().child(destination_input))
                                        .child(
                                            div()
                                                .id("clone-gh-browse-dest")
                                                .flex_shrink_0()
                                                .px(px(9.0))
                                                .py(px(5.0))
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
                                                    cx.listener(move |_this, _, _, cx| {
                                                        Self::pick_native_directory_into(
                                                            "Select Clone Parent Folder",
                                                            dest_browse.clone(),
                                                            None,
                                                            cx,
                                                        );
                                                    }),
                                                )
                                                .child(if locale == Locale::Tr {
                                                    "Gözat…"
                                                } else {
                                                    "Browse…"
                                                }),
                                        )
                                })
                                .child(rows)
                                .child(div().flex().justify_end().child(cancel_btn(cx))),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::PublishGitHubDialog {
                private,
                use_ssh,
                busy,
                name_input,
                description_input,
                remote_input,
            } => Some(
                backdrop(cx)
                    .child(
                        card(460.0)
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(palette.text.gpui())
                                    .child(if locale == Locale::Tr {
                                        "Yerel Depoyu GitHub'a Yayınla"
                                    } else {
                                        "Publish Local Repository to GitHub"
                                    }),
                            )
                            .child(name_input)
                            .child(description_input)
                            .child(remote_input)
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .id("pub-vis-toggle")
                                            .px(px(9.0))
                                            .py(px(4.0))
                                            .rounded(px(5.0))
                                            .bg(palette.select_soft.gpui())
                                            .border_1()
                                            .border_color(palette.active_border.gpui())
                                            .text_xs()
                                            .text_color(palette.text.gpui())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Some(
                                                        ActiveOverlay::PublishGitHubDialog {
                                                            private: ref mut p,
                                                            ..
                                                        },
                                                    ) = this.overlay
                                                    {
                                                        *p = !*p;
                                                    }
                                                    cx.notify();
                                                }),
                                            )
                                            .child(if private {
                                                "🔒 Private"
                                            } else {
                                                "🌐 Public"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("pub-proto-toggle")
                                            .px(px(9.0))
                                            .py(px(4.0))
                                            .rounded(px(5.0))
                                            .bg(palette.card.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .font_family(crate::theme::active_code_font())
                                            .text_xs()
                                            .text_color(palette.text.gpui())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Some(
                                                        ActiveOverlay::PublishGitHubDialog {
                                                            use_ssh: ref mut s,
                                                            ..
                                                        },
                                                    ) = this.overlay
                                                    {
                                                        *s = !*s;
                                                    }
                                                    cx.notify();
                                                }),
                                            )
                                            .child(if use_ssh { "SSH" } else { "HTTPS" }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(8.0))
                                    .child(cancel_btn(cx))
                                    .child(
                                        div()
                                            .id("pub-submit-btn")
                                            .h(px(28.0))
                                            .px(px(14.0))
                                            .rounded(px(5.0))
                                            .bg(palette.primary.gpui())
                                            .border_1()
                                            .border_color(palette.primary.gpui())
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.primary_text.gpui())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    if !busy {
                                                        this.submit_publish_to_github(
                                                            private, use_ssh, cx,
                                                        );
                                                    }
                                                }),
                                            )
                                            .child(if busy {
                                                "..."
                                            } else if locale == Locale::Tr {
                                                "Yayınla ve Push Et"
                                            } else {
                                                "Publish & Push"
                                            }),
                                    ),
                            ),
                    )
                    .into_any_element(),
            ),
            ActiveOverlay::CreatePrDialog {
                draft,
                busy,
                title_input,
                base_input,
                head_input,
                body_input,
            } => Some(
                backdrop(cx)
                    .child(
                        card(540.0)
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(palette.text.gpui())
                                    .child(if locale == Locale::Tr {
                                        "Pull Request Oluştur"
                                    } else {
                                        "Create Pull Request"
                                    }),
                            )
                            .child(title_input)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(div().flex_1().child(head_input))
                                    .child(
                                        div().text_xs().text_color(palette.muted.gpui()).child("→"),
                                    )
                                    .child(div().flex_1().child(base_input)),
                            )
                            .child(body_input)
                            .child(
                                div()
                                    .id("create-pr-draft-toggle")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .bg(if draft {
                                        palette.select_soft.gpui()
                                    } else {
                                        palette.card.gpui()
                                    })
                                    .border_1()
                                    .border_color(palette.border.gpui())
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            if let Some(ActiveOverlay::CreatePrDialog {
                                                draft: ref mut d,
                                                ..
                                            }) = this.overlay
                                            {
                                                *d = !*d;
                                            }
                                            cx.notify();
                                        }),
                                    )
                                    .child(format!(
                                        "{} {}",
                                        if draft { "☑" } else { "☐" },
                                        if locale == Locale::Tr {
                                            "Taslak Pull Request (Draft PR)"
                                        } else {
                                            "Create as Draft Pull Request"
                                        }
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(8.0))
                                    .child(cancel_btn(cx))
                                    .child(
                                        div()
                                            .id("create-pr-browser-btn")
                                            .h(px(28.0))
                                            .px(px(12.0))
                                            .rounded(px(5.0))
                                            .bg(palette.card.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .hover(|s| {
                                                s.bg(palette.hover.gpui())
                                                    .border_color(palette.border_strong.gpui())
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .text_color(palette.text.gpui())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.submit_create_pr(draft, true, cx);
                                                }),
                                            )
                                            .child(if locale == Locale::Tr {
                                                "Tarayıcıda Aç ↗"
                                            } else {
                                                "Open in Browser ↗"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("create-pr-api-btn")
                                            .h(px(28.0))
                                            .px(px(14.0))
                                            .rounded(px(5.0))
                                            .bg(palette.primary.gpui())
                                            .border_1()
                                            .border_color(palette.primary.gpui())
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.primary_text.gpui())
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    if !busy {
                                                        this.submit_create_pr(draft, false, cx);
                                                    }
                                                }),
                                            )
                                            .child(if busy {
                                                "..."
                                            } else if locale == Locale::Tr {
                                                "PR Oluştur"
                                            } else {
                                                "Create PR"
                                            }),
                                    ),
                            ),
                    )
                    .into_any_element(),
            ),
            ActiveOverlay::CiChecksDialog { summary } => {
                let mut runs_col = div()
                    .id("ci-runs-scroll")
                    .w_full()
                    .max_h(px(280.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(3.0));
                for (idx, run) in summary.runs.iter().enumerate() {
                    let (glyph, col) = match run.state() {
                        CiAggregateState::Success => ("✓", palette.success.gpui()),
                        CiAggregateState::Running => ("◌", palette.warning.gpui()),
                        CiAggregateState::Failure => ("✕", palette.danger.gpui()),
                        CiAggregateState::Neutral | CiAggregateState::None => {
                            ("•", palette.muted.gpui())
                        }
                    };
                    let url = if run.html_url.is_empty() {
                        summary.actions_url.clone()
                    } else {
                        run.html_url.clone()
                    };
                    runs_col = runs_col.child(
                        div()
                            .id(("ci-run-row", idx))
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::OpenUrlExternal(url.clone()),
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .min_w_0()
                                    .child(div().text_xs().text_color(col).child(glyph))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.text.gpui())
                                            .truncate()
                                            .child(run.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.primary.gpui())
                                    .flex_shrink_0()
                                    .child(format!(
                                        "{} ↗",
                                        run.conclusion.as_deref().unwrap_or(&run.status)
                                    )),
                            ),
                    );
                }

                let actions_url = summary.actions_url.clone();
                Some(
                    backdrop(cx)
                        .child(
                            card(500.0)
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.text.gpui())
                                        .truncate()
                                        .child(format!(
                                            "GitHub Actions / Check Runs · {}",
                                            format_ci_modal_git_ref(&summary.git_ref)
                                        )),
                                )
                                .child(div().text_xs().text_color(palette.muted.gpui()).child(
                                    format!(
                                        "✓ {}   ◌ {}   ✕ {}",
                                        summary.passed_count,
                                        summary.running_count,
                                        summary.failed_count
                                    ),
                                ))
                                .child(runs_col)
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(Self::gh_action_chip(
                                            "ci-open-all-actions",
                                            if locale == Locale::Tr {
                                                "Actions Sayfasını Aç ↗"
                                            } else {
                                                "Open Actions Page ↗"
                                            },
                                            CommandId::OpenUrlExternal(actions_url),
                                            cx,
                                        ))
                                        .child(cancel_btn(cx)),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::ForkSyncConflictDialog {
                fork_full_name,
                parent_full_name,
                branch,
                upstream_branch,
                detail,
                fork_url,
                busy,
            } => {
                let merge_branch = branch.clone();
                let merge_upstream = upstream_branch.clone();
                let rebase_branch = branch.clone();
                let rebase_upstream = upstream_branch.clone();
                Some(
                    backdrop(cx)
                        .child(
                            card(480.0)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(render_ui_icon(
                                            UiIcon::Warning,
                                            16.0,
                                            palette.warning.gpui(),
                                        ))
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(palette.text.gpui())
                                                .child(if locale == Locale::Tr {
                                                    "Fork Eşitleme Çakışması"
                                                } else {
                                                    "Fork Sync Conflict"
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .line_height(px(17.0))
                                        .text_color(palette.muted.gpui())
                                        .child(if locale == Locale::Tr {
                                            format!(
                                                "GitHub sunucusu `{fork_full_name}` deposundaki `{branch}` dalını `{parent_full_name}/{upstream_branch}` ile otomatik eşitleyemedi çünkü çakışan commit'ler var."
                                            )
                                        } else {
                                            format!(
                                                "GitHub could not automatically sync `{branch}` in `{fork_full_name}` with `{parent_full_name}/{upstream_branch}` because of conflicting commits."
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(7.0))
                                        .rounded(px(6.0))
                                        .bg(palette.sidebar_bg.gpui())
                                        .border_1()
                                        .border_color(palette.border.gpui())
                                        .text_size(px(11.0))
                                        .line_height(px(16.0))
                                        .text_color(palette.subtle.gpui())
                                        .child(if locale == Locale::Tr {
                                            format!(
                                                "GitHub yanıtı: {detail}\nÇözüm: Upstream değişikliklerini yerele çekip Merge veya Rebase yapabilirsiniz. Çakışma çıkarsa GitRust'ın 3-yönlü Çakışma Çözücüsü otomatik açılır; ardından Push ile fork'u güncelleyebilirsiniz."
                                            )
                                        } else {
                                            format!(
                                                "GitHub response: {detail}\nFix: Fetch upstream and merge or rebase locally. If conflicts occur, GitRust's 3-way Conflict Resolver opens automatically, then push to update your fork."
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id("fork-sync-local-merge")
                                                .w_full()
                                                .px(px(12.0))
                                                .py(px(7.0))
                                                .rounded(px(6.0))
                                                .bg(palette.select_soft.gpui())
                                                .border_1()
                                                .border_color(palette.active_border.gpui())
                                                .hover(|s| s.bg(palette.hover.gpui()))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        this.trigger_local_fork_sync(
                                                            merge_branch.clone(),
                                                            merge_upstream.clone(),
                                                            false,
                                                            cx,
                                                        );
                                                    }),
                                                )
                                                .child(if busy {
                                                    if locale == Locale::Tr {
                                                        "Upstream çekiliyor..."
                                                    } else {
                                                        "Fetching upstream..."
                                                    }
                                                } else if locale == Locale::Tr {
                                                    "Upstream'i Çek & Yerelde Birleştir (Merge)"
                                                } else {
                                                    "Fetch Upstream & Merge Locally"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("fork-sync-local-rebase")
                                                .w_full()
                                                .px(px(12.0))
                                                .py(px(6.0))
                                                .rounded(px(6.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .hover(|s| s.bg(palette.hover.gpui()))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        this.trigger_local_fork_sync(
                                                            rebase_branch.clone(),
                                                            rebase_upstream.clone(),
                                                            true,
                                                            cx,
                                                        );
                                                    }),
                                                )
                                                .child(if locale == Locale::Tr {
                                                    "Upstream'i Çek & Rebase Uygula"
                                                } else {
                                                    "Fetch Upstream & Rebase Locally"
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .child(Self::gh_action_chip(
                                            "fork-sync-open-github",
                                            if locale == Locale::Tr {
                                                "GitHub'da Aç ↗"
                                            } else {
                                                "Open on GitHub ↗"
                                            },
                                            CommandId::OpenUrlExternal(fork_url),
                                            cx,
                                        ))
                                        .child(cancel_btn(cx)),
                                ),
                        )
                        .into_any_element(),
                )
            }
            _ => None,
        }
    }
}

fn format_ci_modal_git_ref(git_ref: &str) -> String {
    let trimmed = git_ref.trim();
    if matches!(trimmed.len(), 40 | 64) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        trimmed.chars().take(7).collect()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::format_ci_modal_git_ref;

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
}
