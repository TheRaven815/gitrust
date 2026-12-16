#![cfg(feature = "gui")]

use gitrust_core::{Locale, active_locale};
use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use std::ops::Range;

use super::CockpitWorkspace;
use crate::components::overlays::{CommandId, ContextMenuItem};
use crate::components::ui_icons::{UiIcon, render_ui_icon};
use crate::components::virtual_list::build_virtual_list;
use crate::theme::active_palette;

impl CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_worktree_board(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = active_palette();
        let tr = active_locale() == Locale::Tr;
        let query = self
            .worktrees
            .filter_input
            .read(cx)
            .text()
            .trim()
            .to_lowercase();
        let indices: Vec<_> = self
            .worktrees
            .detailed
            .iter()
            .enumerate()
            .filter_map(|(index, worktree)| {
                (self.worktrees.detailed.len() < 5
                    || query.is_empty()
                    || worktree.name.to_lowercase().contains(&query)
                    || worktree.branch.to_lowercase().contains(&query)
                    || worktree
                        .path
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&query))
                .then_some(index)
            })
            .collect();
        let active = self.active_real_repo_path();
        let prunable = self
            .worktrees
            .detailed
            .iter()
            .filter(|worktree| worktree.is_prunable)
            .count();
        let count = indices.len();
        let rows = build_virtual_list(
            "worktree-board",
            count,
            &self.worktrees.list_state,
            cx.processor(move |ws, range: Range<usize>, _, cx| {
                range
                    .filter_map(|index| indices.get(index).copied())
                    .filter_map(|index| {
                        ws.worktrees
                            .detailed
                            .get(index)
                            .map(|worktree| (index, worktree))
                    })
                    .map(|(index, worktree)| {
                        let path = worktree.path.to_string_lossy().into_owned();
                        let context_path = path.clone();
                        let name = worktree.name.clone();
                        let unavailable = worktree.is_prunable || worktree.is_bare;
                        let group = worktree.clone();
                        div()
                            .id(("worktree-board-row", index))
                            .w_full()
                            .h(px(37.0))
                            .px(px(5.0))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .rounded(px(4.0))
                            .when(active.as_ref() == Some(&worktree.path), |el| {
                                el.bg(palette.select_soft.gpui())
                            })
                            .when(!unavailable, |el| {
                                el.hover(|el| el.bg(palette.hover.gpui())).cursor_pointer()
                            })
                            .when(unavailable, |el| el.opacity(0.65))
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                if !unavailable {
                                    ws.execute_command(
                                        CommandId::SwitchToWorktreeContext {
                                            name: name.clone(),
                                            path: path.clone(),
                                        },
                                        window,
                                        cx,
                                    );
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |ws, event: &gpui::MouseDownEvent, _, cx| {
                                    let mut items = vec![action(
                                        CommandId::WorktreePathAction {
                                            path: context_path.clone(),
                                            action: 2,
                                        },
                                        if tr { "Yolu kopyala" } else { "Copy path" },
                                        false,
                                    )];
                                    if !group.is_prunable {
                                        items.push(action(
                                            CommandId::WorktreePathAction {
                                                path: context_path.clone(),
                                                action: 0,
                                            },
                                            if tr { "Göster" } else { "Reveal" },
                                            false,
                                        ));
                                        items.push(action(
                                            CommandId::WorktreePathAction {
                                                path: context_path.clone(),
                                                action: 1,
                                            },
                                            if tr { "Terminal" } else { "Open terminal" },
                                            false,
                                        ));
                                    }
                                    if !group.is_main {
                                        if !unavailable {
                                            items.push(action(
                                                CommandId::OpenWorktreeSyncDialog(
                                                    context_path.clone(),
                                                ),
                                                if tr {
                                                    "Ana ile eşitle"
                                                } else {
                                                    "Sync with main"
                                                },
                                                false,
                                            ));
                                        }
                                        items.push(action(
                                            CommandId::ToggleLockWorktree {
                                                path: context_path.clone(),
                                                currently_locked: group.is_locked,
                                            },
                                            if group.is_locked { "Unlock" } else { "Lock" },
                                            false,
                                        ));
                                        items.push(action(
                                            CommandId::RemoveWorktreeConfirm {
                                                path: context_path.clone(),
                                                branch: group.branch.clone(),
                                            },
                                            if tr { "Kaldır" } else { "Remove" },
                                            true,
                                        ));
                                    }
                                    ws.open_context_menu(
                                        event.position.x.into(),
                                        event.position.y.into(),
                                        items,
                                        cx,
                                    );
                                }),
                            )
                            .child(render_ui_icon(
                                if worktree.is_prunable {
                                    UiIcon::Warning
                                } else {
                                    UiIcon::Worktree
                                },
                                13.0,
                                if worktree.is_prunable {
                                    palette.warning.gpui()
                                } else {
                                    palette.primary.gpui()
                                },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(palette.text.gpui())
                                            .child(worktree.branch.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(10.0))
                                            .text_color(palette.muted.gpui())
                                            .child(worktree.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .flex_shrink_0()
                                    .text_size(px(10.0))
                                    .text_color(palette.muted.gpui())
                                    .font_family(crate::theme::active_code_font())
                                    .children(worktree.is_prunable.then_some(if tr {
                                        "Eksik"
                                    } else {
                                        "Missing"
                                    }))
                                    .children(worktree.is_bare.then_some("Bare"))
                                    .children(worktree.is_main.then_some(if tr {
                                        "Ana"
                                    } else {
                                        "Main"
                                    }))
                                    .children(worktree.is_locked.then_some("Lock"))
                                    .children(
                                        (worktree.dirty_count > 0)
                                            .then(|| format!("●{}", worktree.dirty_count)),
                                    )
                                    .children(
                                        (worktree.conflict_count > 0)
                                            .then(|| format!("!{}", worktree.conflict_count)),
                                    )
                                    .children(
                                        (worktree.ahead_of_main > 0 || worktree.behind_main > 0)
                                            .then(|| {
                                                format!(
                                                    "↑{} ↓{}",
                                                    worktree.ahead_of_main, worktree.behind_main
                                                )
                                            }),
                                    ),
                            )
                    })
                    .collect::<Vec<_>>()
            }),
        );
        div().flex_1().min_h_0().flex().flex_col().gap(px(4.0))
            .child(div().flex().gap(px(4.0)).child(Self::action_chip("create-worktree", "+ Worktree", true, false,
                cx.listener(|ws, _, window, cx| ws.execute_command(CommandId::OpenCreateWorktreeDialog, window, cx))))
                .child(Self::action_chip("prune-worktrees", "Prune", false, false, cx.listener(|ws, _, window, cx| ws.execute_command(CommandId::PruneWorktrees, window, cx)))))
            .when(self.worktrees.detailed.len() >= 5, |el| el.child(self.worktrees.filter_input.clone()))
            .when(prunable > 0, |el| el.child(div().p(px(5.0)).text_xs().text_color(palette.warning.gpui()).child(if tr {
                format!("{prunable} worktree eksik; eski kayıtlar temizlenebilir.")
            } else { format!("{prunable} worktree path(s) are missing. Prune to clear stale entries.") })))
            .when(count == 0, |el| el.child(div().p(px(7.0)).text_xs().text_color(palette.muted.gpui()).child(if tr { "Gösterilecek worktree yok" } else { "No matching worktrees" })))
            .child(self.wrap_virtual_list_scrollbar(
                "worktree-board-scrollbar",
                &self.worktrees.list_state,
                rows,
                37.0,
                cx,
            ))
    }
}

fn action(id: CommandId, label: &str, danger: bool) -> ContextMenuItem {
    ContextMenuItem::action(id, label, None, danger)
}
