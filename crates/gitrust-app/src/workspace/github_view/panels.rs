//! GitHub CI status pill, Pull Requests sidebar panel, and Pull Request detail center view.

#[cfg(feature = "gui")]
use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    CiAggregateState, Locale, PrFilter, PrReviewState, active_locale, filter_pull_requests,
    open_url_in_browser, select_account_for_host,
};

#[cfg(feature = "gui")]
use crate::components::overlays::CommandId;
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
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
                .on_click(cx.listener(move |this, _, window, cx| {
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
                            .on_click(cx.listener(|this, _, window, cx| {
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
                            .on_click(cx.listener(|this, _, window, cx| {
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
                        .on_click(cx.listener(move |this, _, _, cx| {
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
                    .on_click(cx.listener(move |this, _, _, cx| {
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
                                .on_click(cx.listener(|this, _, window, cx| {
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
                                .on_click(cx.listener(|this, _, window, cx| {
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
                                .on_click(cx.listener(move |this, _, window, cx| {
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
                                .on_click(cx.listener(move |this, _, window, cx| {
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
        let body = if let Some(detail) = self.active_pr_detail.as_ref() {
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

            // Render cached Markdown description via `markdown::parse_document` + `markdown_preview`
            let mut md_col = div().flex().flex_col().gap(px(5.0)).w_full();
            let current_dark = palette.resolved.is_dark();
            if sum.body.trim().is_empty() {
                md_col = md_col.child(div().text_xs().text_color(palette.subtle.gpui()).child(
                    if locale == Locale::Tr {
                        "PR açıklaması girilmemiş."
                    } else {
                        "No description provided."
                    },
                ));
            } else {
                let follow: crate::components::markdown_preview::FollowLink =
                    std::rc::Rc::new(|href: &str, _window, cx| {
                        if href.starts_with("https://") || href.starts_with("http://") {
                            let url = href.to_string();
                            cx.background_executor()
                                .spawn(async move {
                                    let _ = open_url_in_browser(&url);
                                })
                                .detach();
                        }
                    });
                let rendered = if let Some((cached_dark, doc)) = &self.active_pr_markdown
                    && *cached_dark == current_dark
                {
                    crate::components::markdown_preview::render_markdown_static(doc, &follow)
                } else {
                    let doc = gitrust_core::markdown::parse_document(&sum.body, current_dark);
                    crate::components::markdown_preview::render_markdown_static(&doc, &follow)
                };
                md_col = md_col.child(rendered);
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
                        .on_click(cx.listener(move |this, _, _, cx| {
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

            let partial_banner = (!detail.partial_errors.is_empty()).then(|| {
                div()
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.warning.gpui())
                    .text_xs()
                    .text_color(palette.warning.gpui())
                    .child(detail.partial_errors.join(" · "))
            });

            div()
                .id("pr-detail-scroll-body")
                .flex_1()
                .min_h_0()
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .overflow_y_scroll()
                .when_some(partial_banner, ParentElement::child)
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
                                        .on_click(cx.listener(move |this, _, window, cx| {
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
                        .on_click(cx.listener(move |this, _, window, cx| {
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
                                        .on_click(cx.listener(move |this, _, window, cx| {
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

    pub(super) fn gh_action_chip(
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
            .on_click(cx.listener(move |this, _, window, cx| {
                this.execute_command(cmd.clone(), window, cx);
            }))
            .child(label)
    }
}
