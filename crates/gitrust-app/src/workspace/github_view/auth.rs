//! GitHub authentication (Device Flow, Quick Login, PAT), repository clone/publish, fork sync,
//! and Pull Request checkout/creation actions.

#[cfg(feature = "gui")]
use std::path::PathBuf;
#[cfg(feature = "gui")]
use std::time::{Duration, Instant};

#[cfg(feature = "gui")]
use gpui::{ClipboardItem, Context};

#[cfg(feature = "gui")]
use gitrust_core::{
    AdvancedOpOutcome, CoreError, CreateGitHubRepoRequest, CreatePullRequestRequest,
    DEFAULT_GITHUB_HOST, GitHubRepoInfo, Locale, MergeMode, OsKeyringVault, active_locale,
    checkout_pull_request_locally, complete_device_sign_in, ensure_upstream_remote_for_fork,
    execute_merge, execute_rebase, fetch_remote, github_compare_pr_url, github_repo_url,
    is_placeholder_oauth_client_id, open_url_in_browser, poll_device_access_token,
    publish_local_repo_to_github, remove_github_account, request_device_code,
    resolve_oauth_client_id, sign_in_with_pat, sign_in_with_system_credentials,
    upsert_github_account,
};

#[cfg(feature = "gui")]
use super::{
    DevicePollState, DevicePollTransition, device_flow_sleep_duration,
    is_matching_device_flow_open, looks_like_github_token, step_device_poll,
};
#[cfg(feature = "gui")]
use crate::components::overlays::{ActiveDeviceFlow, ActiveOverlay, GitHubAuthTab};
#[cfg(feature = "gui")]
use crate::components::status_bar::NoticeLevel;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::{ActivityRailTab, CenterTab};
#[cfg(feature = "gui")]
use crate::workspace::state::AsyncRequestSeqs;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    pub(super) fn sign_out_github_account(&mut self, account_id: &str, cx: &mut Context<Self>) {
        let locale = active_locale();
        let mut accounts = self.prefs_store.snapshot().github_accounts;
        let res = remove_github_account(&mut accounts, account_id, &OsKeyringVault);
        if res.is_ok() {
            let _ = self.prefs_store.update(|p| p.github_accounts = accounts);
            AsyncRequestSeqs::bump(&mut self.async_seqs.github_cloneable);
            AsyncRequestSeqs::bump(&mut self.async_seqs.github_pr_detail);
            self.cloneable_github_repos.clear();
            self.active_github_repo_info = None;
            self.pull_requests.clear();
            self.active_pr_detail = None;
            self.selected_pr_number = None;
            self.selected_pr_file_idx = 0;
            self.ci_by_ref.clear();
            self.ci_cache.clear();
            self.github_error = None;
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
            self.refresh_github_context(cx);
        } else {
            self.report_core_result(res, None, cx);
        }
    }

    pub(super) fn push_no_github_remote_notice(&self, cx: &mut Context<Self>) {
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

    pub(super) fn update_github_auth_dialog(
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

    pub(super) fn start_quick_github_login(
        &mut self,
        allow_interactive: bool,
        cx: &mut Context<Self>,
    ) {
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
                    ws.clear_overlay();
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
    pub(super) fn start_device_flow_login(&mut self, cx: &mut Context<Self>) {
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
        if looks_like_github_token(&client_id) {
            self.update_github_auth_dialog(
                GitHubAuthTab::DeviceFlow,
                None,
                false,
                Some(if active_locale() == Locale::Tr {
                    "Bu alana bir GitHub token (ghp_/github_pat_) yapıştırıldı. OAuth Client ID yerine 'Personal Access Token' sekmesini kullanın; token preferences.toml dosyasına kaydedilmedi.".to_string()
                } else {
                    "A GitHub token (ghp_/github_pat_) was pasted into the OAuth Client ID field. Use the 'Personal Access Token' tab instead; the token was not saved.".to_string()
                }),
            );
            cx.notify();
            return;
        }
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
            if !is_placeholder_oauth_client_id(&client_id) && !looks_like_github_token(&client_id) {
                p.github_oauth_client_id = Some(client_id.clone());
            }
        });

        self.github_device_flow_gen = self.github_device_flow_gen.wrapping_add(1);
        let request_gen = self.github_device_flow_gen;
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
            let _ = this.update(cx, |ws, cx| {
                let still_waiting = ws.github_device_flow_gen == request_gen
                    && matches!(
                        ws.overlay,
                        Some(ActiveOverlay::GitHubAuthDialog {
                            tab: GitHubAuthTab::DeviceFlow,
                            ..
                        })
                    );
                if !still_waiting {
                    return;
                }
                match res {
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
                }
            });

            // Background OAuth Device Flow polling loop (automatically stops if modal closes,
            // another device flow is started, or the code expires).
            let Some(mut flow) = poll_state else {
                return;
            };
            let deadline = Instant::now() + Duration::from_secs(flow.expires_in);
            let mut poll_fsm = DevicePollState::new(flow.interval_secs);
            let mut finished = false;

            while Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let Some(sleep_dur) =
                    device_flow_sleep_duration(poll_fsm.interval_secs, remaining)
                else {
                    break;
                };
                cx.background_executor().timer(sleep_dur).await;

                // Stop polling if user dismissed the dialog, switched tabs, or restarted Device Flow.
                let still_open = this
                    .read_with(cx, |ws, _| {
                        is_matching_device_flow_open(ws.overlay.as_ref(), &flow.device_code)
                    })
                    .unwrap_or(false);
                if !still_open {
                    finished = true;
                    break;
                }

                let h = flow.host.clone();
                let cid = flow.client_id.clone();
                let dc = flow.device_code.clone();
                let interval = poll_fsm.interval_secs;
                let poll_res = cx
                    .background_executor()
                    .spawn(async move { poll_device_access_token(&h, &cid, &dc, interval) })
                    .await;

                match step_device_poll(&mut poll_fsm, poll_res) {
                    Ok(DevicePollTransition::Continue) => {
                        flow.interval_secs = poll_fsm.interval_secs;
                    }
                    Ok(DevicePollTransition::Authorize { access_token }) => {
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
                                if is_matching_device_flow_open(
                                    ws.overlay.as_ref(),
                                    &flow.device_code,
                                ) {
                                    ws.clear_overlay();
                                }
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
                                if is_matching_device_flow_open(
                                    ws.overlay.as_ref(),
                                    &flow.device_code,
                                ) {
                                    ws.update_github_auth_dialog(
                                        GitHubAuthTab::DeviceFlow,
                                        Some(flow.clone()),
                                        false,
                                        Some(e.user_message_active()),
                                    );
                                    cx.notify();
                                }
                            }
                        });
                        finished = true;
                        break;
                    }
                    Ok(DevicePollTransition::ExpiredOrDenied) => {
                        let _ = this.update(cx, |ws, cx| {
                            if is_matching_device_flow_open(ws.overlay.as_ref(), &flow.device_code)
                            {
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
                            }
                        });
                        finished = true;
                        break;
                    }
                    Err(e) => {
                        let _ = this.update(cx, |ws, cx| {
                            if is_matching_device_flow_open(ws.overlay.as_ref(), &flow.device_code)
                            {
                                ws.update_github_auth_dialog(
                                    GitHubAuthTab::DeviceFlow,
                                    Some(flow.clone()),
                                    false,
                                    Some(e.user_message_active()),
                                );
                                cx.notify();
                            }
                        });
                        finished = true;
                        break;
                    }
                }
            }

            if !finished {
                let _ = this.update(cx, |ws, cx| {
                    if is_matching_device_flow_open(ws.overlay.as_ref(), &flow.device_code) {
                        ws.update_github_auth_dialog(
                            GitHubAuthTab::DeviceFlow,
                            None,
                            false,
                            Some(if active_locale() == Locale::Tr {
                                "OAuth doğrulama kodunun süresi doldu. Yeni kod istemek için tekrar deneyin."
                                    .to_string()
                            } else {
                                "OAuth verification code expired. Please request a new code."
                                    .to_string()
                            }),
                        );
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn submit_pat_login(&mut self, cx: &mut Context<Self>) {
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
                    ws.clear_overlay();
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

    pub(super) fn load_cloneable_github_repos(&mut self, cx: &mut Context<Self>) {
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
            self.cloneable_github_repos.clear();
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

    pub(super) fn clone_selected_github_repo(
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
        self.clear_overlay();
        self.start_async_clone(url, dest, None, cx);
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn submit_publish_to_github(
        &mut self,
        private: bool,
        use_ssh: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.can_publish_to_github() {
            self.clear_overlay();
            cx.notify();
            return;
        }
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
        let host = prefs
            .github_accounts
            .iter()
            .find(|a| a.is_default)
            .or_else(|| prefs.github_accounts.first())
            .map_or_else(|| DEFAULT_GITHUB_HOST.to_string(), |a| a.host.clone());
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
            if *b {
                return;
            }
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
            move |ws, res, cx| match res {
                Ok(published) => {
                    if matches!(ws.overlay, Some(ActiveOverlay::PublishGitHubDialog { .. })) {
                        ws.clear_overlay();
                    }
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
                        ws.can_publish_to_github = false;
                        ws.refresh_active_repo(cx);
                        ws.refresh_github_context(cx);
                    }
                }
                Err(e) => {
                    if let Some(ActiveOverlay::PublishGitHubDialog { busy, .. }) =
                        ws.overlay.as_mut()
                    {
                        *busy = false;
                    }
                    // Creating origin may have succeeded even if the initial push failed.
                    if ws.active_real_repo_path().as_deref() == Some(repo_for_check.as_path()) {
                        ws.refresh_active_repo(cx);
                        ws.refresh_github_context(cx);
                    }
                    ws.report_core_error(&e, cx);
                }
            },
            cx,
        );
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn trigger_sync_active_fork(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn trigger_local_fork_sync(
        &mut self,
        branch: String,
        upstream_branch: String,
        use_rebase: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(repo_path) = self.active_real_repo_path() else {
            self.close_overlay(cx);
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
                            ws.clear_overlay();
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
                            ws.clear_overlay();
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
                            ws.clear_overlay();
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

    pub(super) fn trigger_checkout_pr_locally(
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

    #[allow(clippy::too_many_lines)]
    pub(super) fn submit_create_pr(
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
            self.clear_overlay();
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
            if *b {
                return;
            }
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
                match res {
                    Ok(pr) => {
                        if matches!(ws.overlay, Some(ActiveOverlay::CreatePrDialog { .. })) {
                            ws.clear_overlay();
                        }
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
                    Err(e) => {
                        if let Some(ActiveOverlay::CreatePrDialog { busy, .. }) =
                            ws.overlay.as_mut()
                        {
                            *busy = false;
                        }
                        ws.report_core_error(&e, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
