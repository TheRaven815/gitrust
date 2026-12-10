#![cfg(feature = "gui")]

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use gitrust_core::{Locale, WorktreeId, active_locale};
use gpui::{
    AppContext, Context, ExternalPaths, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
    px,
};

use super::CockpitWorkspace;
use crate::components::overlays::{CommandId, ContextMenuItem};
use crate::components::ui_icons::{UiIcon, render_ui_icon};
use crate::components::virtual_list::build_virtual_list;
use crate::theme::active_palette;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum RepoFilterMode {
    #[default]
    All,
    Dirty,
    Diverged,
}

#[derive(Clone, Copy)]
enum BoardRow {
    Group {
        group_index: usize,
        count: usize,
        dirty: usize,
        ahead: u32,
        behind: u32,
    },
    Repo {
        index: usize,
        group: Option<i64>,
        parent: Option<WorktreeId>,
        depth: usize,
        nested: usize,
        dirty: usize,
        ahead: u32,
        behind: u32,
    },
    More {
        parent: WorktreeId,
        remaining: usize,
        depth: usize,
    },
}

#[derive(Default)]
pub(crate) struct SidebarBoardCache {
    key: Option<u64>,
    rows: Vec<BoardRow>,
    pub(crate) collapsed: HashSet<WorktreeId>,
    pub(crate) ungrouped_order: Vec<WorktreeId>,
    limits: HashMap<WorktreeId, usize>,
}

#[derive(Clone)]
struct DraggedRepo {
    id: WorktreeId,
    name: String,
}

struct RepoDragPreview(String);

impl Render for RepoDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = active_palette();
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(palette.active_border.gpui())
            .bg(palette.panel.gpui())
            .text_color(palette.text.gpui())
            .text_xs()
            .child(self.0.clone())
    }
}

impl CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    fn rebuild_sidebar_board(&mut self, query: &str) {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        query.hash(&mut hash);
        self.repo_filter_mode.hash(&mut hash);
        for repo in &self.repos {
            (
                &repo.name,
                &repo.path,
                &repo.active_branch,
                repo.worktree_id,
                repo.dirty_count,
                repo.ahead,
                repo.behind,
                repo.is_missing,
            )
                .hash(&mut hash);
        }
        let key = hash.finish();
        if self.repo_board.key == Some(key) {
            return;
        }
        let index_by_id: HashMap<_, _> = self
            .repos
            .iter()
            .enumerate()
            .filter_map(|(index, repo)| repo.worktree_id.map(|id| (id, index)))
            .collect();
        let nested: HashMap<_, Vec<_>> = self
            .nested_repos
            .iter()
            .map(|(&id, edges)| {
                (
                    id,
                    edges
                        .iter()
                        .filter_map(|edge| index_by_id.get(&edge.child_worktree_id).copied())
                        .collect(),
                )
            })
            .collect();
        let group_ids: HashSet<_> = self.group_memberships.values().flatten().copied().collect();
        let nested_children: HashSet<_> = nested
            .iter()
            .filter(|(id, _)| index_by_id.contains_key(id))
            .flat_map(|(_, children)| children.iter().copied())
            .collect();
        let matches = |index: usize| {
            let repo = &self.repos[index];
            let mode = match self.repo_filter_mode {
                RepoFilterMode::All => true,
                RepoFilterMode::Dirty => repo.dirty_count > 0,
                RepoFilterMode::Diverged => repo.ahead > 0 && repo.behind > 0,
            };
            mode && (query.is_empty()
                || [&repo.name, &repo.path, &repo.active_branch]
                    .into_iter()
                    .any(|value| value.to_lowercase().contains(query)))
        };
        let mut rows = Vec::new();
        let mut emitted = HashSet::new();
        let mut append = |rows: &mut Vec<BoardRow>, roots: Vec<usize>, group: Option<i64>| {
            let mut pending: Vec<_> = roots
                .into_iter()
                .rev()
                .map(|index| (index, 0, None))
                .collect();
            let mut group_seen = HashSet::new();
            while let Some((index, depth, parent)) = pending.pop() {
                if !group_seen.insert(index) {
                    continue;
                }
                let repo = &self.repos[index];
                let id = repo.worktree_id;
                let children = id
                    .and_then(|id| nested.get(&id))
                    .map_or(&[][..], Vec::as_slice);
                let children: Vec<_> = children
                    .iter()
                    .copied()
                    .filter(|&child| {
                        !self.repos[child]
                            .worktree_id
                            .is_some_and(|id| group_ids.contains(&id))
                    })
                    .collect();
                let filtering = !query.is_empty() || self.repo_filter_mode != RepoFilterMode::All;
                let visible =
                    !filtering || matches(index) || children.iter().any(|&child| matches(child));
                if !visible {
                    continue;
                }
                emitted.insert(index);
                let dirty = children
                    .iter()
                    .map(|&child| self.repos[child].dirty_count)
                    .fold(repo.dirty_count, usize::saturating_add);
                let ahead = children
                    .iter()
                    .map(|&child| self.repos[child].ahead)
                    .fold(repo.ahead, u32::saturating_add);
                let behind = children
                    .iter()
                    .map(|&child| self.repos[child].behind)
                    .fold(repo.behind, u32::saturating_add);
                rows.push(BoardRow::Repo {
                    index,
                    group,
                    parent,
                    depth,
                    nested: children.len(),
                    dirty,
                    ahead,
                    behind,
                });
                if let Some(parent) = id
                    && (!self.repo_board.collapsed.contains(&parent) || filtering)
                {
                    let limit = if filtering {
                        children.len()
                    } else {
                        self.repo_board.limits.get(&parent).copied().unwrap_or(10)
                    };
                    if children.len() > limit {
                        rows.push(BoardRow::More {
                            parent,
                            remaining: children.len() - limit,
                            depth: depth + 1,
                        });
                    }
                    pending.extend(
                        children
                            .into_iter()
                            .take(limit)
                            .rev()
                            .map(|child| (child, depth + 1, Some(parent))),
                    );
                }
            }
        };
        for (group_index, group) in self.repo_groups.iter().enumerate() {
            let members: Vec<_> = self
                .group_memberships
                .get(&group.id)
                .into_iter()
                .flatten()
                .filter_map(|id| index_by_id.get(id).copied())
                .collect();
            let (dirty, ahead, behind) =
                members
                    .iter()
                    .fold((0_usize, 0_u32, 0_u32), |(dirty, ahead, behind), &index| {
                        let repo = &self.repos[index];
                        (
                            dirty.saturating_add(repo.dirty_count),
                            ahead.saturating_add(repo.ahead),
                            behind.saturating_add(repo.behind),
                        )
                    });
            rows.push(BoardRow::Group {
                group_index,
                count: members.len(),
                dirty,
                ahead,
                behind,
            });
            if !group.collapsed || !query.is_empty() || self.repo_filter_mode != RepoFilterMode::All
            {
                append(&mut rows, members, Some(group.id));
            }
        }
        let mut free: Vec<_> = self
            .repos
            .iter()
            .enumerate()
            .filter_map(|(index, repo)| {
                (!repo.worktree_id.is_some_and(|id| group_ids.contains(&id))
                    && !nested_children.contains(&index))
                .then_some(index)
            })
            .collect();
        let manual_order: HashMap<_, _> = self
            .repo_board
            .ungrouped_order
            .iter()
            .copied()
            .enumerate()
            .map(|(index, id)| (id, index))
            .collect();
        free.sort_by_key(|&index| {
            let repo = &self.repos[index];
            (
                repo.worktree_id
                    .and_then(|id| manual_order.get(&id))
                    .copied()
                    .unwrap_or(usize::MAX),
                !repo.is_missing,
                repo.dirty_count == 0,
                repo.behind == 0,
                repo.ahead == 0,
                index,
            )
        });
        append(&mut rows, free, None);
        if !query.is_empty() || self.repo_filter_mode != RepoFilterMode::All {
            for index in 0..self.repos.len() {
                if !emitted.contains(&index) && matches(index) {
                    let repo = &self.repos[index];
                    rows.push(BoardRow::Repo {
                        index,
                        group: None,
                        parent: None,
                        depth: 0,
                        nested: 0,
                        dirty: repo.dirty_count,
                        ahead: repo.ahead,
                        behind: repo.behind,
                    });
                }
            }
        }
        self.repo_board.rows = rows;
        self.repo_board.key = Some(key);
    }

    pub(crate) fn invalidate_repository_board(&mut self) {
        self.repo_board.key = None;
    }

    pub(super) fn render_repository_board(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let query = self.repo_filter_input.read(cx).text().trim().to_lowercase();
        self.rebuild_sidebar_board(&query);
        let palette = active_palette();
        let tr = active_locale() == Locale::Tr;
        let list = build_virtual_list(
            "repository-board",
            self.repo_board.rows.len(),
            &self.repo_list_state,
            cx.processor(|ws, range: Range<usize>, _, cx| {
                range
                    .filter_map(|index| {
                        ws.repo_board
                            .rows
                            .get(index)
                            .copied()
                            .map(|row| ws.render_board_row(index, row, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        );
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(self.repo_filter_input.clone())
            .child(
                div().flex().flex_wrap().gap(px(4.0)).children(
                    [
                        (RepoFilterMode::All, if tr { "Tümü" } else { "All" }),
                        (
                            RepoFilterMode::Dirty,
                            if tr { "Değişiklikli" } else { "Dirty" },
                        ),
                        (
                            RepoFilterMode::Diverged,
                            if tr { "Ayrışmış" } else { "Diverged" },
                        ),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(index, (mode, label))| {
                        Self::action_chip(
                            ("repo-filter", index),
                            label,
                            self.repo_filter_mode == mode,
                            false,
                            cx.listener(move |ws, _, _, cx| {
                                ws.repo_filter_mode = mode;
                                cx.notify();
                            }),
                        )
                    }),
                ),
            )
            .child(
                div()
                    .id("ungrouped-drop")
                    .px(px(5.0))
                    .py(px(3.0))
                    .text_xs()
                    .text_color(palette.muted.gpui())
                    .drag_over::<ExternalPaths>(move |style, _, _, _| {
                        style.bg(palette.select_soft.gpui())
                    })
                    .drag_over::<DraggedRepo>(move |style, _, _, _| {
                        style.bg(palette.select_soft.gpui())
                    })
                    .on_drop(cx.listener(|ws, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        ws.drop_repository_paths(paths.paths(), None, cx);
                    }))
                    .on_drop(cx.listener(|ws, dragged: &DraggedRepo, _, cx| {
                        cx.stop_propagation();
                        ws.move_dragged_repo(dragged.id, None, None, cx);
                    }))
                    .child(if tr {
                        "Grupsuz alana bırak"
                    } else {
                        "Drop here to ungroup"
                    }),
            )
            .when(self.repo_board.rows.is_empty(), |el| {
                el.child(
                    div()
                        .p(px(6.0))
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .child(if tr {
                            "Gösterilecek depo yok"
                        } else {
                            "No repositories to show"
                        }),
                )
            })
            .child(div().flex_1().min_h_0().child(list))
    }

    #[allow(clippy::too_many_lines)]
    fn render_board_row(
        &self,
        row_index: usize,
        row: BoardRow,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let palette = active_palette();
        let tr = active_locale() == Locale::Tr;
        let frame = div()
            .id(("board-row", row_index))
            .h(px(32.0))
            .w_full()
            .px(px(5.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .rounded(px(4.0))
            .hover(|el| el.bg(palette.hover.gpui()))
            .cursor_pointer();
        match row {
            BoardRow::Group {
                group_index,
                count,
                dirty,
                ahead,
                behind,
            } => {
                let group = &self.repo_groups[group_index];
                let id = group.id;
                frame.bg(palette.chrome.gpui())
                    .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(palette.select_soft.gpui()))
                    .drag_over::<DraggedRepo>(move |style, _, _, _| style.bg(palette.select_soft.gpui()))
                    .on_drop(cx.listener(move |ws, paths: &ExternalPaths, _, cx| { cx.stop_propagation(); ws.drop_repository_paths(paths.paths(), Some(id), cx); }))
                    .on_drop(cx.listener(move |ws, dragged: &DraggedRepo, _, cx| { cx.stop_propagation(); ws.move_dragged_repo(dragged.id, Some(id), None, cx); }))
                    .on_click(cx.listener(move |ws, _, window, cx| ws.execute_command(CommandId::ToggleGroupCollapsed(id), window, cx)))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |ws, event: &gpui::MouseDownEvent, _, cx| {
                        ws.open_context_menu(event.position.x.into(), event.position.y.into(), vec![
                            board_action(CommandId::BatchFetchGroup(id), "Fetch", false),
                            board_action(CommandId::OpenRenameGroupDialog { group_id: id, current_name: ws.repo_groups.iter().find(|g| g.id == id).map(|g| g.name.clone()).unwrap_or_default() }, if tr { "Yeniden adlandır" } else { "Rename group" }, false),
                            board_action(CommandId::MoveGroupOrder { group_id: id, delta: -1 }, if tr { "Yukarı taşı" } else { "Move up" }, false),
                            board_action(CommandId::MoveGroupOrder { group_id: id, delta: 1 }, if tr { "Aşağı taşı" } else { "Move down" }, false),
                            board_action(CommandId::DeleteGroup(id), if tr { "Grubu sil" } else { "Delete group" }, true),
                            board_action(CommandId::PreviewRegistryRemoval(gitrust_core::registry::RemovalTarget::ClearGroup(id)), if tr { "Grubu boşalt" } else { "Clear group" }, true),
                            board_action(CommandId::PreviewRegistryRemoval(gitrust_core::registry::RemovalTarget::DeleteGroupWithRepos(id)), if tr { "Grubu ve depoları listeden kaldır" } else { "Remove group and repositories" }, true),
                        ], cx);
                    }))
                    .child(render_ui_icon(if group.collapsed { UiIcon::ChevronRight } else { UiIcon::ChevronDown }, 11.0, palette.muted.gpui()))
                    .child(div().flex_1().min_w_0().truncate().text_xs().font_weight(gpui::FontWeight::SEMIBOLD).text_color(palette.text.gpui()).child(format!("{} ({count})", group.name)))
                    .child(board_badges(dirty, ahead, behind, 0)).into_any_element()
            }
            BoardRow::More {
                parent,
                remaining,
                depth,
            } => frame
                .pl(px(18.0 + depth as f32 * 9.0))
                .text_xs()
                .text_color(palette.primary.gpui())
                .child(if tr {
                    format!("{remaining} alt depo daha")
                } else {
                    format!("Show more ({remaining})")
                })
                .on_click(cx.listener(move |ws, _, _, cx| {
                    *ws.repo_board.limits.entry(parent).or_insert(10) += 30;
                    ws.invalidate_repository_board();
                    cx.notify();
                }))
                .into_any_element(),
            BoardRow::Repo {
                index,
                group,
                parent,
                depth,
                nested,
                dirty,
                ahead,
                behind,
            } => {
                let repo = &self.repos[index];
                let id = repo.worktree_id;
                let collapsed = id.is_some_and(|id| self.repo_board.collapsed.contains(&id));
                frame
                    .pl(px(5.0 + depth.min(8) as f32 * 10.0))
                    .when(index == self.active_repo_idx, |el| {
                        el.bg(palette.select_soft.gpui())
                    })
                    .when_some(id, |el, id| {
                        el.on_drag(
                            DraggedRepo {
                                id,
                                name: repo.name.clone(),
                            },
                            |dragged, _, _, cx| cx.new(|_| RepoDragPreview(dragged.name.clone())),
                        )
                    })
                    .drag_over::<ExternalPaths>(move |style, _, _, _| {
                        style.bg(palette.select_soft.gpui())
                    })
                    .drag_over::<DraggedRepo>(move |style, _, _, _| {
                        style.bg(palette.select_soft.gpui())
                    })
                    .on_drop(cx.listener(move |ws, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        ws.drop_repository_paths(paths.paths(), group, cx);
                    }))
                    .on_drop(cx.listener(move |ws, dragged: &DraggedRepo, _, cx| {
                        cx.stop_propagation();
                        if Some(dragged.id) != id {
                            ws.move_dragged_repo(dragged.id, group, id, cx);
                        }
                    }))
                    .on_click(cx.listener(move |ws, _, _, cx| ws.switch_repo(index, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |ws, event: &gpui::MouseDownEvent, _, cx| {
                            let mut actions = vec![
                                board_action(
                                    CommandId::RepoBoardPathAction { index, action: 0 },
                                    if tr {
                                        "Dosya gezgininde göster"
                                    } else {
                                        "Reveal in file manager"
                                    },
                                    false,
                                ),
                                board_action(
                                    CommandId::RepoBoardPathAction { index, action: 1 },
                                    if tr {
                                        "Terminalde aç"
                                    } else {
                                        "Open in terminal"
                                    },
                                    false,
                                ),
                                board_action(
                                    CommandId::RepoBoardPathAction { index, action: 2 },
                                    if tr { "Yolu kopyala" } else { "Copy path" },
                                    false,
                                ),
                                board_action(
                                    CommandId::RepairMissingRepo(index),
                                    if tr { "Yolu onar" } else { "Repair path" },
                                    false,
                                ),
                            ];
                            if let Some(id) = id {
                                if let Some(parent) = parent {
                                    actions.push(board_action(
                                        CommandId::DetachNestedRepo { parent, child: id },
                                        if tr {
                                            "Alt depoyu ayır"
                                        } else {
                                            "Detach nested repository"
                                        },
                                        false,
                                    ));
                                }
                                if nested > 0 {
                                    actions.push(board_action(
                                        CommandId::BatchFetchParentAndNested(id),
                                        if tr {
                                            "Depo ve alt depoları fetch et"
                                        } else {
                                            "Fetch repository and children"
                                        },
                                        false,
                                    ));
                                }
                                for group in &ws.repo_groups {
                                    actions.push(board_action(
                                        CommandId::AddRepoToGroup {
                                            group_id: group.id,
                                            worktree_id: id,
                                        },
                                        &format!(
                                            "{} → {}",
                                            if tr { "Gruba ekle" } else { "Add to group" },
                                            group.name
                                        ),
                                        false,
                                    ));
                                }
                            }
                            let removal = id.map_or(CommandId::RemoveRepo(index), |id| {
                                CommandId::PreviewRegistryRemoval(
                                    gitrust_core::registry::RemovalTarget::Unregister(id),
                                )
                            });
                            actions.push(board_action(
                                removal,
                                if tr {
                                    "Listeden kaldır"
                                } else {
                                    "Remove from list"
                                },
                                true,
                            ));
                            ws.open_context_menu(
                                event.position.x.into(),
                                event.position.y.into(),
                                actions,
                                cx,
                            );
                        }),
                    )
                    .child(
                        div()
                            .id(("toggle-repo-children", row_index))
                            .w(px(14.0))
                            .flex_shrink_0()
                            .when(nested > 0, |el| {
                                el.child(render_ui_icon(
                                    if collapsed {
                                        UiIcon::ChevronRight
                                    } else {
                                        UiIcon::ChevronDown
                                    },
                                    11.0,
                                    palette.muted.gpui(),
                                ))
                                .on_click(cx.listener(
                                    move |ws, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(id) = id {
                                            match ws.registry.set_nested_collapsed(id, !collapsed) {
                                                Ok(()) => ws.reload_repo_groups(cx),
                                                Err(err) => {
                                                    ws.push_error_notice(err.to_string(), cx);
                                                }
                                            }
                                        }
                                    },
                                ))
                            }),
                    )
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
                                    .text_color(if repo.is_missing {
                                        palette.danger.gpui()
                                    } else {
                                        palette.text.gpui()
                                    })
                                    .child(repo.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.0))
                                    .font_family(crate::theme::active_code_font())
                                    .text_color(palette.muted.gpui())
                                    .child(repo.active_branch.clone()),
                            ),
                    )
                    .child(board_badges(dirty, ahead, behind, nested))
                    .into_any_element()
            }
        }
    }

    fn move_dragged_repo(
        &mut self,
        id: WorktreeId,
        group: Option<i64>,
        before: Option<WorktreeId>,
        cx: &mut Context<Self>,
    ) {
        match self.registry.move_member(id, group, before) {
            Ok(()) => self.reload_repo_groups(cx),
            Err(err) => self.push_error_notice(err.to_string(), cx),
        }
    }
}

fn board_action(id: CommandId, label: &str, danger: bool) -> ContextMenuItem {
    ContextMenuItem::Action {
        id,
        label: label.to_owned(),
        shortcut: None,
        danger,
    }
}

fn board_badges(dirty: usize, ahead: u32, behind: u32, nested: usize) -> impl IntoElement {
    let palette = active_palette();
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(4.0))
        .text_size(px(10.0))
        .font_family(crate::theme::active_code_font())
        .when(ahead > 0 || behind > 0, |el| {
            el.child(
                div()
                    .text_color(palette.muted.gpui())
                    .child(format!("↑{ahead} ↓{behind}")),
            )
        })
        .when(dirty > 0, |el| {
            el.child(
                div()
                    .text_color(palette.warning.gpui())
                    .child(format!("●{dirty}")),
            )
        })
        .when(nested > 0, |el| {
            el.child(
                div()
                    .text_color(palette.primary.gpui())
                    .child(format!("+{nested}")),
            )
        })
}
