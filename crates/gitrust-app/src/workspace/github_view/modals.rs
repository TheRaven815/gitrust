//! GitHub modal overlays: Auth, Clone from GitHub, Publish, Create PR, CI Checks, and Fork Sync.

#[cfg(feature = "gui")]
use gpui::{
    ClipboardItem, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{
    CiAggregateState, DEFAULT_GITHUB_HOST, GitHubRepoCategory, GitHubRepoInfo, Locale,
    active_locale, github_oauth_apps_url, github_pat_creation_url, open_url_in_browser,
    resolve_oauth_client_id,
};

#[cfg(feature = "gui")]
use super::looks_like_github_token;
#[cfg(feature = "gui")]
use crate::components::overlays::{ActiveOverlay, CommandId, GitHubAuthTab};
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
impl CockpitWorkspace {
    /// Renders all GitHub modals (`GitHubAuthDialog`, `CloneFromGitHubDialog`, `PublishGitHubDialog`,
    /// `CreatePrDialog`, `CiChecksDialog`).
    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_github_modal(
        &self,
        overlay: &ActiveOverlay,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let palette = active_palette();
        let locale = active_locale();

        let backdrop = |cx: &mut Context<Self>| {
            crate::components::modal::modal_backdrop("github-modal-backdrop", cx)
        };
        let card = |w: f32| crate::components::modal::modal_card("github-modal-card", w);
        let cancel_btn = |cx: &mut Context<Self>| {
            crate::components::modal::modal_button(
                "github-modal-cancel",
                if locale == Locale::Tr { "Kapat" } else { "Close" },
                crate::components::modal::ModalButtonStyle::Secondary,
                cx.listener(|this, _, _, cx| {
                    this.close_overlay(cx);
                }),
            )
            .h(px(28.0))
            .px(px(12.0))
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
                let tab = *tab;
                let busy = *busy;
                let host_input = host_input.clone();
                let label_input = label_input.clone();
                let token_input = token_input.clone();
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
                                        .on_click(cx.listener(move |this, _, _, cx| {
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
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                this.sign_out_github_account(&signout_id, cx);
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
                        .on_click(cx.listener(move |this, _, window, cx| {
                                this.github_device_flow_gen =
                                    this.github_device_flow_gen.wrapping_add(1);
                                match target {
                                    GitHubAuthTab::QuickSignIn => {
                                        token_btn.update(cx, |f, cx| {
                                            f.set_masked(false, cx);
                                            f.clear(cx);
                                        });
                                    }
                                    GitHubAuthTab::PersonalAccessToken => {
                                        token_btn.update(cx, |f, cx| {
                                            f.set_masked(true, cx);
                                            f.set_placeholder("ghp_... / github_pat_...", cx);
                                            f.clear(cx);
                                            f.focus(window, cx);
                                        });
                                    }
                                    GitHubAuthTab::DeviceFlow => {
                                        let saved_cid = this
                                            .prefs_store
                                            .snapshot()
                                            .github_oauth_client_id;
                                        let cid = resolve_oauth_client_id(
                                            saved_cid
                                                .as_deref()
                                                .filter(|s| !looks_like_github_token(s)),
                                        );
                                        token_btn.update(cx, |f, cx| {
                                            f.set_masked(false, cx);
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
                            .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_overlay(cx);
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
                        let token_pat_mask = token_input.clone();
                        let pat_is_masked = token_input.read(cx).is_masked();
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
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
                                                .id("auth-pat-mask-toggle")
                                                .flex_shrink_0()
                                                .px(px(9.0))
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
                                                .text_color(palette.muted.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |_this, _, _, cx| {
                                                        token_pat_mask.update(cx, |f, cx| {
                                                            f.toggle_masked(cx);
                                                        });
                                                    }),
                                                )
                                                .child(if pat_is_masked {
                                                    if locale == Locale::Tr {
                                                        "Göster"
                                                    } else {
                                                        "Show"
                                                    }
                                                } else if locale == Locale::Tr {
                                                    "Gizle"
                                                } else {
                                                    "Hide"
                                                }),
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
                                                .on_click(cx.listener(move |_this, _, window, cx| {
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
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
                    .when_some(device_flow.as_ref(), |el, flow| {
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
                                        .child(flow.user_code.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .line_height(px(16.0))
                                        .text_color(palette.text.gpui())
                                        .child(flow.status_message.clone()),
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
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
                    .when_some(error.clone(), |el, err| {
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
                            .on_click(cx.listener(move |this, _, _, cx| {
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
                let category = *category;
                let use_ssh = *use_ssh;
                let destination_input = destination_input.clone();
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
                                        .on_click(cx.listener(move |this, _, _, cx| {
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
                                                    .on_click(cx.listener(move |this, _, _, cx| {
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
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
                                                .on_click(cx.listener(move |_this, _, _, cx| {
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
            } => {
                let private = *private;
                let use_ssh = *use_ssh;
                let busy = *busy;
                let name_input = name_input.clone();
                let description_input = description_input.clone();
                let remote_input = remote_input.clone();
                Some(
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
                                            .on_click(cx.listener(move |this, _, _, cx| {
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
                                            .on_click(cx.listener(move |this, _, _, cx| {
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
                                            .when(busy, |el| el.opacity(0.65))
                                            .when(!busy, |el| {
                                                el.hover(|s| s.opacity(0.92)).cursor_pointer()
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.primary_text.gpui())
                                            .on_click(cx.listener(move |this, _, _, cx| {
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
                )
            }
            ActiveOverlay::CreatePrDialog {
                draft,
                busy,
                title_input,
                base_input,
                head_input,
                body_input,
            } => {
                let draft = *draft;
                let busy = *busy;
                let title_input = title_input.clone();
                let base_input = base_input.clone();
                let head_input = head_input.clone();
                let body_input = body_input.clone();
                Some(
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
                                    .on_click(cx.listener(move |this, _, _, cx| {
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
                                            .on_click(cx.listener(move |this, _, _, cx| {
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
                                            .when(busy, |el| el.opacity(0.65))
                                            .when(!busy, |el| {
                                                el.hover(|s| s.opacity(0.92)).cursor_pointer()
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.primary_text.gpui())
                                            .on_click(cx.listener(move |this, _, _, cx| {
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
                )
            }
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
                            .on_click(cx.listener(move |this, _, window, cx| {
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
                let busy = *busy;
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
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
                                            CommandId::OpenUrlExternal(fork_url.clone()),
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

#[cfg(any(feature = "gui", test))]
pub(super) fn format_ci_modal_git_ref(git_ref: &str) -> String {
    let trimmed = git_ref.trim();
    if matches!(trimmed.len(), 40 | 64) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        trimmed.chars().take(7).collect()
    } else {
        trimmed.to_string()
    }
}
