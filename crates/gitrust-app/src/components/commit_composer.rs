//! Isolated `CommitComposerView` GPUI entity for the Changes sidebar commit box.
//!
//! Owning the summary, body, and co-author `TextField` entities plus toggle flags (`amend`,
//! `signoff`, `no_verify`, `show_co_author`, `show_recent_menu`, `confirm_before_commit`) inside
//! a dedicated GPUI entity means typing a commit message, picking conventional prefixes, or
//! toggling options repaints ONLY this compact composer box rather than the entire 3-column cockpit.

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window, div,
    prelude::FluentBuilder, px,
};

use gitrust_core::{
    CONVENTIONAL_PREFIXES, CommitDraft, Locale, RecentCommitMessage, SummaryLengthStatus,
    active_locale, apply_conventional_prefix, evaluate_summary_guide,
};

use crate::components::status_bar::HoveredHintBar;
use crate::components::ui_icons::{UiIcon, render_ui_icon};
use crate::strings::UiStrings;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::active_palette;

/// Events emitted by [`CommitComposerView`] to `CockpitWorkspace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommitComposerEvent {
    /// Draft text or toggle options changed; parent should persist into `CommitDraftStore`
    /// without repainting the cockpit.
    DraftChanged,
    /// User clicked Commit (`and_push = false`) or Commit & Push (`and_push = true`).
    Commit { and_push: bool },
    /// User clicked the 1-click Undo Last Commit button.
    UndoLastCommit,
    /// User toggled the Review-before-commit preference pill.
    ConfirmBeforeCommitChanged(bool),
}

/// Snapshot of commit composer inputs read when constructing a `CommitRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommitComposerSnapshot {
    pub(crate) summary: String,
    pub(crate) description: String,
    pub(crate) co_author: String,
    pub(crate) amend: bool,
    pub(crate) signoff: bool,
    pub(crate) no_verify: bool,
}

/// Isolated GPUI view entity for composing commit messages.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct CommitComposerView {
    summary_input: Entity<TextField>,
    body_input: Entity<TextField>,
    co_author_input: Entity<TextField>,
    status_bar: Entity<HoveredHintBar>,
    recent_messages: Vec<RecentCommitMessage>,
    head_short_sha: Option<String>,
    last_body_height: Option<f32>,
    amend: bool,
    signoff: bool,
    no_verify: bool,
    show_co_author: bool,
    show_recent_menu: bool,
    confirm_before_commit: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<CommitComposerEvent> for CommitComposerView {}

impl CommitComposerView {
    pub(crate) fn new(
        status_bar: Entity<HoveredHintBar>,
        confirm_before_commit: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let strings = UiStrings::for_locale(active_locale());
        let summary_input =
            cx.new(|cx| TextField::new(strings.commit_summary_placeholder, false, cx));
        let body_input = cx.new(|cx| TextField::new(strings.commit_body_placeholder, true, cx));
        let co_author_input =
            cx.new(|cx| TextField::new(strings.co_author_placeholder, false, cx));

        let mut subs = Vec::new();
        subs.push(cx.subscribe(&summary_input, |_, _, event, cx| {
            if matches!(event, TextFieldEvent::Changed(_)) {
                cx.emit(CommitComposerEvent::DraftChanged);
                cx.notify();
            }
        }));
        subs.push(cx.subscribe(&body_input, |_, _, event, cx| {
            if matches!(event, TextFieldEvent::Changed(_)) {
                cx.emit(CommitComposerEvent::DraftChanged);
            }
        }));

        Self {
            summary_input,
            body_input,
            co_author_input,
            status_bar,
            recent_messages: Vec::new(),
            head_short_sha: None,
            last_body_height: None,
            amend: false,
            signoff: false,
            no_verify: false,
            show_co_author: false,
            show_recent_menu: false,
            confirm_before_commit,
            _subs: subs,
        }
    }

    pub(crate) fn refresh_placeholders(&mut self, locale: Locale, cx: &mut Context<Self>) {
        let strings = UiStrings::for_locale(locale);
        self.summary_input.update(cx, |f, cx| {
            f.set_placeholder(strings.commit_summary_placeholder, cx);
        });
        self.body_input.update(cx, |f, cx| {
            f.set_placeholder(strings.commit_body_placeholder, cx);
        });
        self.co_author_input.update(cx, |f, cx| {
            f.set_placeholder(strings.co_author_placeholder, cx);
        });
        cx.notify();
    }

    pub(crate) fn sync_body_height(&mut self, commit_box_height: f32, cx: &mut Context<Self>) {
        let body_box_h = (commit_box_height - 116.0).clamp(44.0, 260.0);
        if self.last_body_height != Some(body_box_h) {
            self.last_body_height = Some(body_box_h);
            self.body_input
                .update(cx, |f, cx| f.set_height(Some(px(body_box_h)), cx));
        }
    }

    pub(crate) fn set_recent_messages(
        &mut self,
        recent: Vec<RecentCommitMessage>,
        cx: &mut Context<Self>,
    ) {
        self.recent_messages = recent;
        cx.notify();
    }

    pub(crate) fn set_head_oid(&mut self, head_oid: Option<&str>, cx: &mut Context<Self>) {
        let short = head_oid.map(|h| h.chars().take(7).collect::<String>());
        if self.head_short_sha != short {
            self.head_short_sha = short;
            cx.notify();
        }
    }

    pub(crate) fn clear_repo_context(&mut self, cx: &mut Context<Self>) {
        self.recent_messages.clear();
        self.head_short_sha = None;
        self.show_recent_menu = false;
        cx.notify();
    }

    pub(crate) fn to_draft(&self, cx: &App) -> CommitDraft {
        CommitDraft {
            summary: self.summary_input.read(cx).text().to_string(),
            description: self.body_input.read(cx).text().to_string(),
            amend: self.amend,
            signoff: self.signoff,
            no_verify: self.no_verify,
        }
    }

    pub(crate) fn restore_draft(&mut self, draft: CommitDraft, cx: &mut Context<Self>) {
        self.summary_input
            .update(cx, |f, cx| f.set_text(draft.summary, cx));
        self.body_input
            .update(cx, |f, cx| f.set_text(draft.description, cx));
        self.amend = draft.amend;
        self.signoff = draft.signoff;
        self.no_verify = draft.no_verify;
        cx.notify();
    }

    pub(crate) fn clear_after_commit(&mut self, cx: &mut Context<Self>) {
        self.summary_input.update(cx, TextField::clear);
        self.body_input.update(cx, TextField::clear);
        self.amend = false;
        cx.notify();
    }

    pub(crate) fn set_message(&mut self, summary: String, description: String, cx: &mut Context<Self>) {
        self.summary_input
            .update(cx, |f, cx| f.set_text(summary, cx));
        self.body_input
            .update(cx, |f, cx| f.set_text(description, cx));
        cx.notify();
    }

    pub(crate) fn snapshot(&self, cx: &App) -> CommitComposerSnapshot {
        CommitComposerSnapshot {
            summary: self.summary_input.read(cx).text().trim().to_string(),
            description: self.body_input.read(cx).text().to_string(),
            co_author: self.co_author_input.read(cx).text().trim().to_string(),
            amend: self.amend,
            signoff: self.signoff,
            no_verify: self.no_verify,
        }
    }

    pub(crate) const fn confirm_before_commit(&self) -> bool {
        self.confirm_before_commit
    }
}

impl Render for CommitComposerView {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = active_palette();
        let locale = active_locale();
        let strings = UiStrings::for_locale(locale);

        let summary_text = self.summary_input.read(cx).text().to_string();
        let guide = evaluate_summary_guide(&summary_text);
        let guide_color = match guide.status {
            SummaryLengthStatus::Ideal => palette.success.gpui(),
            SummaryLengthStatus::SoftWarning => palette.warning.gpui(),
            SummaryLengthStatus::TooLong => palette.danger.gpui(),
        };

        let mut prefix_row = div().flex().flex_wrap().gap(px(2.0));
        for (p_idx, &pfx) in CONVENTIONAL_PREFIXES.iter().enumerate() {
            prefix_row = prefix_row.child(
                div()
                    .id(("conv-pfx", p_idx))
                    .px(px(4.0))
                    .py(px(0.5))
                    .rounded(px(3.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .font_family(crate::theme::active_code_font())
                    .text_size(px(10.5))
                    .text_color(palette.muted.gpui())
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let cur = this.summary_input.read(cx).text().to_string();
                        let updated = apply_conventional_prefix(&cur, pfx);
                        this.summary_input
                            .update(cx, |f, cx| f.set_text(updated, cx));
                        cx.emit(CommitComposerEvent::DraftChanged);
                        cx.notify();
                    }))
                    .child(pfx),
            );
        }

        let opt_pill =
            |id: &'static str, label: &'static str, active: bool, on_toggle: fn(&mut Self)| {
                div()
                    .id(id)
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(px(3.0))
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
                    .text_size(px(10.5))
                    .text_color(if active {
                        palette.primary.gpui()
                    } else {
                        palette.muted.gpui()
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        on_toggle(this);
                        cx.emit(CommitComposerEvent::DraftChanged);
                        cx.notify();
                    }))
                    .child(format!("{} {label}", if active { "✓" } else { "○" }))
            };

        let recent_count = self.recent_messages.len();
        let recent_recall_bar = (recent_count > 0).then(|| {
            let show_menu = self.show_recent_menu;
            let mut dropdown = div().flex().flex_col().gap(px(2.0)).child(
                div()
                    .id("commit-recall-recent-toggle")
                    .px(px(5.0))
                    .py(px(1.5))
                    .rounded(px(4.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .text_size(px(10.5))
                    .text_color(palette.subtle.gpui())
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_recent_menu = !this.show_recent_menu;
                        cx.notify();
                    }))
                    .child(if locale == Locale::Tr {
                        format!("↺ Son Mesajlar ({recent_count})")
                    } else {
                        format!("↺ Recent Messages ({recent_count})")
                    })
                    .child(if show_menu { "▴" } else { "▾" }),
            );
            if show_menu {
                let mut list = div()
                    .id("recent-commit-msgs-list")
                    .max_h(px(120.0))
                    .overflow_y_scroll()
                    .p(px(2.0))
                    .rounded(px(4.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(1.0));
                for (r_idx, rec) in self.recent_messages.iter().enumerate() {
                    let sum = rec.summary.clone();
                    let desc = rec.description.clone();
                    let short = rec.short_sha.clone();
                    list = list.child(
                        div()
                            .id(("recent-msg-item", r_idx))
                            .px(px(5.0))
                            .py(px(2.0))
                            .rounded(px(3.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_size(px(10.5))
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .truncate()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.summary_input
                                    .update(cx, |f, cx| f.set_text(sum.clone(), cx));
                                this.body_input
                                    .update(cx, |f, cx| f.set_text(desc.clone(), cx));
                                this.show_recent_menu = false;
                                cx.emit(CommitComposerEvent::DraftChanged);
                                cx.notify();
                            }))
                            .child(format!("{short}: {}", rec.summary)),
                    );
                }
                dropdown = dropdown.child(list);
            }
            dropdown
        });

        let status_bar_undo = self.status_bar.clone();
        let status_bar_commit_push = self.status_bar.clone();
        let amend_active = self.amend;
        let review_active = self.confirm_before_commit;

        div()
            .pt(px(3.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .flex_shrink_0()
            .child(prefix_row)
            .when(amend_active, |el| {
                let badge = self.head_short_sha.as_deref().unwrap_or("HEAD");
                el.child(
                    div()
                        .px(px(5.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(palette.select_soft.gpui())
                        .border_1()
                        .border_color(palette.warning.gpui())
                        .font_family(crate::theme::active_code_font())
                        .text_size(px(10.0))
                        .text_color(palette.warning.gpui())
                        .child(if locale == Locale::Tr {
                            format!("✎ Amend hedefi: {badge}")
                        } else {
                            format!("✎ Amending HEAD {badge}")
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(3.0))
                    .child(div().flex_1().min_w_0().child(self.summary_input.clone()))
                    .child(
                        div()
                            .px(px(4.0))
                            .rounded(px(3.0))
                            .bg(palette.card.gpui())
                            .font_family(crate::theme::active_code_font())
                            .text_size(px(10.5))
                            .text_color(guide_color)
                            .flex_shrink_0()
                            .child(format!("{}/{}", guide.char_count, guide.soft_limit)),
                    ),
            )
            .child(self.body_input.clone())
            .when(self.show_co_author, |el| {
                el.child(self.co_author_input.clone())
            })
            .when_some(recent_recall_bar, ParentElement::child)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(3.0))
                    .child(
                        div()
                            .id("opt-amend")
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .bg(if amend_active {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(if amend_active {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .text_size(px(10.5))
                            .text_color(if amend_active {
                                palette.warning.gpui()
                            } else {
                                palette.muted.gpui()
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.amend = !this.amend;
                                if this.amend
                                    && this.summary_input.read(cx).text().trim().is_empty()
                                    && let Some(head_msg) = this.recent_messages.first().cloned()
                                {
                                    this.summary_input
                                        .update(cx, |f, cx| f.set_text(head_msg.summary, cx));
                                    if !head_msg.description.is_empty() {
                                        this.body_input.update(cx, |f, cx| {
                                            f.set_text(head_msg.description, cx);
                                        });
                                    }
                                }
                                cx.emit(CommitComposerEvent::DraftChanged);
                                cx.notify();
                            }))
                            .child(format!("{} Amend", if amend_active { "✓" } else { "○" })),
                    )
                    .child(opt_pill("opt-signoff", "-s", self.signoff, |s| {
                        s.signoff = !s.signoff;
                    }))
                    .child(opt_pill(
                        "opt-noverify",
                        "--no-verify",
                        self.no_verify,
                        |s| {
                            s.no_verify = !s.no_verify;
                        },
                    ))
                    .child(opt_pill(
                        "opt-coauthor",
                        "Co-auth",
                        self.show_co_author,
                        |s| {
                            s.show_co_author = !s.show_co_author;
                        },
                    ))
                    .child(
                        div()
                            .id("opt-review")
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .bg(if review_active {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(if review_active {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .text_size(px(10.5))
                            .text_color(if review_active {
                                palette.primary.gpui()
                            } else {
                                palette.muted.gpui()
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_before_commit = !this.confirm_before_commit;
                                cx.emit(CommitComposerEvent::ConfirmBeforeCommitChanged(
                                    this.confirm_before_commit,
                                ));
                                cx.notify();
                            }))
                            .child(format!("{} Review", if review_active { "✓" } else { "○" })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        div()
                            .id("sidebar-commit-btn")
                            .flex_1()
                            .h(px(25.0))
                            .rounded(px(5.0))
                            .bg(palette.primary.gpui())
                            .text_color(palette.primary_text.gpui())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .on_click(cx.listener(|_this, _, _, cx| {
                                cx.emit(CommitComposerEvent::Commit { and_push: false });
                            }))
                            .child(format!(
                                "{} ({})",
                                strings.commit_button,
                                crate::keymap::format_keystroke_for_platform("secondary-enter")
                            )),
                    )
                    .child(
                        div()
                            .id("sidebar-commit-push-btn")
                            .w(px(26.0))
                            .h(px(25.0))
                            .rounded(px(5.0))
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
                            .on_hover(move |hovered, _, cx| {
                                let sc = crate::keymap::format_keystroke_for_platform(
                                    "secondary-shift-enter",
                                );
                                let hint = hovered.then(|| {
                                    if locale == Locale::Tr {
                                        format!("Commit ve Push ({sc})")
                                    } else {
                                        format!("Commit & Push ({sc})")
                                    }
                                });
                                status_bar_commit_push
                                    .update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(|_this, _, _, cx| {
                                cx.emit(CommitComposerEvent::Commit { and_push: true });
                            }))
                            .child(render_ui_icon(UiIcon::ArrowUp, 12.0, palette.text.gpui())),
                    )
                    .child(
                        div()
                            .w(px(1.0))
                            .h(px(16.0))
                            .mx(px(3.0))
                            .bg(palette.border.gpui())
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .id("sidebar-undo-commit-btn")
                            .w(px(26.0))
                            .h(px(25.0))
                            .rounded(px(5.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| {
                                s.bg(palette.hover.gpui())
                                    .border_color(palette.warning.gpui())
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(palette.warning.gpui())
                            .cursor_pointer()
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if locale == Locale::Tr {
                                        "Son Commit'i Geri Al… (git reset --soft HEAD^)".to_string()
                                    } else {
                                        "Undo Last Commit… (git reset --soft HEAD^)".to_string()
                                    }
                                });
                                status_bar_undo
                                    .update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(|_this, _, _, cx| {
                                cx.emit(CommitComposerEvent::UndoLastCommit);
                            }))
                            .child(render_ui_icon(UiIcon::Undo, 12.0, palette.warning.gpui())),
                    ),
            )
    }
}
