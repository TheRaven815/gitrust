//! Shared modal dialog shell, button, and action-chip primitives for `GitRust`.
//!
//! Centralizes backdrop dimming, card elevation, title/label typography, and button styling
//! across Git dialogs (`git_actions.rs`), advanced operations (`operations.rs`), GitHub dialogs
//! (`github_view.rs`), updater dialogs (`updater_ui.rs`), and workspace tool panels (`tool_views.rs`).

use gpui::{
    App, ClickEvent, Context, Div, ElementId, FontWeight, InteractiveElement, MouseButton,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::theme::active_palette;
use crate::workspace::CockpitWorkspace;

/// Visual emphasis for modal buttons and action chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModalButtonStyle {
    Primary,
    Secondary,
    Danger,
}

/// Full-window dimming modal backdrop that dismisses the active overlay on left-click.
pub(crate) fn modal_backdrop(
    id: impl Into<ElementId>,
    cx: &mut Context<CockpitWorkspace>,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .p(px(20.0))
        .bg(gpui::rgba(0x00_00_00_80))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.close_overlay(cx);
            }),
        )
}

/// Elevated modal dialog card that stops backdrop click-through propagation.
pub(crate) fn modal_card(id: impl Into<ElementId>, width: f32) -> Stateful<Div> {
    let palette = active_palette();
    div()
        .id(id.into())
        .w(px(width))
        .max_w_full()
        .p(px(14.0))
        .rounded(px(9.0))
        .bg(palette.popup.gpui())
        .border_1()
        .border_color(palette.border_strong.gpui())
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Standard modal dialog heading.
pub(crate) fn modal_title(title: impl Into<SharedString>) -> Div {
    let palette = active_palette();
    div()
        .text_sm()
        .font_weight(FontWeight::BOLD)
        .text_color(palette.text.gpui())
        .child(title.into())
}

/// Standard modal form field label.
pub(crate) fn modal_field_label(label: impl Into<SharedString>) -> Div {
    let palette = active_palette();
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.muted.gpui())
        .child(label.into())
}

/// Standard modal footer button (`Primary`, `Secondary`, or `Danger`).
pub(crate) fn modal_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    style: ModalButtonStyle,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let palette = active_palette();
    let (bg, border, fg, weight) = match style {
        ModalButtonStyle::Primary => (
            palette.primary.gpui(),
            palette.primary.gpui(),
            palette.primary_text.gpui(),
            FontWeight::SEMIBOLD,
        ),
        ModalButtonStyle::Secondary => (
            palette.card.gpui(),
            palette.border.gpui(),
            palette.text.gpui(),
            FontWeight::MEDIUM,
        ),
        ModalButtonStyle::Danger => (
            palette.card.gpui(),
            palette.danger.gpui(),
            palette.danger.gpui(),
            FontWeight::SEMIBOLD,
        ),
    };
    div()
        .id(id.into())
        .px(px(10.0))
        .py(px(4.5))
        .rounded(px(5.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .hover(move |s| {
            if style == ModalButtonStyle::Primary {
                s.opacity(0.9)
            } else {
                s.bg(palette.hover.gpui())
                    .border_color(palette.border_strong.gpui())
            }
        })
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .font_weight(weight)
        .text_color(fg)
        .cursor_pointer()
        .on_click(on_click)
        .child(label.into())
}

/// Standard modal "Cancel / Vazgeç" button wired to [`CockpitWorkspace::close_overlay`].
pub(crate) fn modal_cancel_button(
    id: impl Into<ElementId>,
    is_tr: bool,
    cx: &mut Context<CockpitWorkspace>,
) -> Stateful<Div> {
    modal_button(
        id,
        if is_tr { "Vazgeç" } else { "Cancel" },
        ModalButtonStyle::Secondary,
        cx.listener(|this, _, _, cx| {
            this.close_overlay(cx);
        }),
    )
}

/// Compact inline action chip shared across tool panels and conflict/compare headers.
pub(crate) fn action_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    style: ModalButtonStyle,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let palette = active_palette();
    let (bg, border, fg, weight) = match style {
        ModalButtonStyle::Primary => (
            palette.primary.gpui(),
            palette.primary.gpui(),
            palette.primary_text.gpui(),
            FontWeight::SEMIBOLD,
        ),
        ModalButtonStyle::Danger => (
            palette.card.gpui(),
            palette.danger.gpui(),
            palette.danger.gpui(),
            FontWeight::NORMAL,
        ),
        ModalButtonStyle::Secondary => (
            palette.card.gpui(),
            palette.border.gpui(),
            palette.text.gpui(),
            FontWeight::NORMAL,
        ),
    };
    div()
        .id(id.into())
        .px(px(7.0))
        .py(px(2.5))
        .rounded(px(4.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .hover(move |s| {
            if style == ModalButtonStyle::Primary {
                s
            } else {
                s.bg(palette.hover.gpui())
            }
        })
        .text_size(px(11.0))
        .font_weight(weight)
        .text_color(fg)
        .cursor_pointer()
        .on_click(on_click)
        .child(label.into())
}
