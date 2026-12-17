#![cfg(feature = "gui")]

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use gitrust_core::{Locale, WorktreeId, active_locale};
use gpui::{
    AppContext, Context, ExternalDragPayload, ExternalPaths, FileDragPaths, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px,
};

use super::CockpitWorkspace;
use crate::components::overlays::{CommandId, ContextMenuItem};
use crate::components::ui_icons::{UiIcon, render_ui_icon};
use crate::components::virtual_list::build_virtual_list;
use crate::theme::active_palette;
use crate::workspace::model::{BulkOp, BulkScope, RepoSyncMark};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingBoardItem {
    Repo {
        index: usize,
        depth: usize,
        parent: Option<WorktreeId>,
    },
    More {
        parent: WorktreeId,
        remaining: usize,
        depth: usize,
    },
}

/// Pushes a parent's visible children (and trailing `"Show more"` sentinel) onto the LIFO traversal
/// stack so visible children—and their nested subtrees—always render before `"Show more (N)"`.
fn push_limited_children(
    pending: &mut Vec<PendingBoardItem>,
    parent: WorktreeId,
    depth: usize,
    children: &[usize],
    limit: usize,
) {
    if children.len() > limit {
        pending.push(PendingBoardItem::More {
            parent,
            remaining: children.len() - limit,
            depth: depth + 1,
        });
    }
    pending.extend(children.iter().take(limit).copied().rev().map(|child| {
        PendingBoardItem::Repo {
            index: child,
            depth: depth + 1,
            parent: Some(parent),
        }
    }));
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SubtreeStats {
    any_match: bool,
    total_dirty: usize,
    total_ahead: u32,
    total_behind: u32,
}

/// Bottom-up, cycle-safe subtree aggregation for repository board rows so depth >= 2 nested repos
/// propagate filter matches up to their ancestors (preventing detached/flattened results) and roll
/// dirty/ahead/behind badge totals recursively up through every parent and group header.
fn compute_repo_subtree_stats(
    index: usize,
    repos: &[crate::workspace::model::RepoSummary],
    children_by_index: &HashMap<usize, Vec<usize>>,
    matches: &dyn Fn(usize) -> bool,
    memo: &mut HashMap<usize, SubtreeStats>,
    visiting: &mut HashSet<usize>,
) -> SubtreeStats {
    if let Some(&cached) = memo.get(&index) {
        return cached;
    }
    if !visiting.insert(index) {
        return SubtreeStats::default();
    }
    let repo = &repos[index];
    let mut stats = SubtreeStats {
        any_match: matches(index),
        total_dirty: repo.dirty_count,
        total_ahead: repo.ahead,
        total_behind: repo.behind,
    };
    if let Some(children) = children_by_index.get(&index) {
        for &child in children {
            let child_stats = compute_repo_subtree_stats(
                child,
                repos,
                children_by_index,
                matches,
                memo,
                visiting,
            );
            stats.any_match |= child_stats.any_match;
            stats.total_dirty = stats.total_dirty.saturating_add(child_stats.total_dirty);
            stats.total_ahead = stats.total_ahead.saturating_add(child_stats.total_ahead);
            stats.total_behind = stats.total_behind.saturating_add(child_stats.total_behind);
        }
    }
    visiting.remove(&index);
    memo.insert(index, stats);
    stats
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
    path: PathBuf,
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
        self.sidebar.repo_filter_mode.hash(&mut hash);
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
        if self.sidebar.repo_board.key == Some(key) {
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
            let mode = match self.sidebar.repo_filter_mode {
                RepoFilterMode::All => true,
                RepoFilterMode::Dirty => repo.dirty_count > 0,
                RepoFilterMode::Diverged => repo.ahead > 0 && repo.behind > 0,
            };
            mode && (query.is_empty()
                || [&repo.name, &repo.path, &repo.active_branch]
                    .into_iter()
                    .any(|value| value.to_lowercase().contains(query)))
        };
        let children_by_index: HashMap<usize, Vec<usize>> = self
            .repos
            .iter()
            .enumerate()
            .map(|(index, repo)| {
                let eligible = repo
                    .worktree_id
                    .and_then(|id| nested.get(&id))
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .copied()
                    .filter(|&child| {
                        child != index
                            && !self.repos[child]
                                .worktree_id
                                .is_some_and(|id| group_ids.contains(&id))
                    })
                    .collect::<Vec<_>>();
                (index, eligible)
            })
            .collect();
        let filtering = !query.is_empty() || self.sidebar.repo_filter_mode != RepoFilterMode::All;
        let mut subtree_memo: HashMap<usize, SubtreeStats> = HashMap::new();
        let mut visiting: HashSet<usize> = HashSet::new();
        for index in 0..self.repos.len() {
            compute_repo_subtree_stats(
                index,
                &self.repos,
                &children_by_index,
                &matches,
                &mut subtree_memo,
                &mut visiting,
            );
        }
        let mut rows = Vec::new();
        let mut emitted = HashSet::new();
        let mut append = |rows: &mut Vec<BoardRow>, roots: Vec<usize>, group: Option<i64>| {
            let mut pending: Vec<PendingBoardItem> = roots
                .into_iter()
                .rev()
                .map(|index| PendingBoardItem::Repo {
                    index,
                    depth: 0,
                    parent: None,
                })
                .collect();
            let mut group_seen = HashSet::new();
            while let Some(item) = pending.pop() {
                let (index, depth, parent) = match item {
                    PendingBoardItem::More {
                        parent,
                        remaining,
                        depth,
                    } => {
                        rows.push(BoardRow::More {
                            parent,
                            remaining,
                            depth,
                        });
                        continue;
                    }
                    PendingBoardItem::Repo {
                        index,
                        depth,
                        parent,
                    } => (index, depth, parent),
                };
                if !group_seen.insert(index) {
                    continue;
                }
                let repo = &self.repos[index];
                let id = repo.worktree_id;
                let all_children = children_by_index.get(&index).map_or(&[][..], Vec::as_slice);
                let stats = subtree_memo.get(&index).copied().unwrap_or_default();
                let visible = !filtering || stats.any_match;
                if !visible {
                    continue;
                }
                emitted.insert(index);
                let self_matches = matches(index);
                let visible_children: Vec<usize> = if filtering && !self_matches {
                    all_children
                        .iter()
                        .copied()
                        .filter(|child| {
                            subtree_memo
                                .get(child)
                                .is_some_and(|child_stats| child_stats.any_match)
                        })
                        .collect()
                } else {
                    all_children.to_vec()
                };
                rows.push(BoardRow::Repo {
                    index,
                    group,
                    parent,
                    depth,
                    nested: all_children.len(),
                    dirty: stats.total_dirty,
                    ahead: stats.total_ahead,
                    behind: stats.total_behind,
                });
                if let Some(parent) = id
                    && (!self.sidebar.repo_board.collapsed.contains(&parent) || filtering)
                {
                    let limit = if filtering {
                        visible_children.len()
                    } else {
                        self.sidebar
                            .repo_board
                            .limits
                            .get(&parent)
                            .copied()
                            .unwrap_or(10)
                    };
                    push_limited_children(&mut pending, parent, depth, &visible_children, limit);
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
                        let stats = subtree_memo.get(&index).copied().unwrap_or_default();
                        (
                            dirty.saturating_add(stats.total_dirty),
                            ahead.saturating_add(stats.total_ahead),
                            behind.saturating_add(stats.total_behind),
                        )
                    });
            rows.push(BoardRow::Group {
                group_index,
                count: members.len(),
                dirty,
                ahead,
                behind,
            });
            if !group.collapsed || filtering {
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
            .sidebar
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
        if !query.is_empty() || self.sidebar.repo_filter_mode != RepoFilterMode::All {
            for (index, repo) in self.repos.iter().enumerate() {
                if !emitted.contains(&index) && matches(index) {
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
        self.sidebar.repo_board.rows = rows;
        self.sidebar.repo_board.key = Some(key);
    }

    pub(crate) fn invalidate_repository_board(&mut self) {
        self.sidebar.repo_board.key = None;
    }

    /// One-click Fetch / Pull / Push across every repository. Progress shows on the rows.
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_bulk_sync_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = active_palette();
        let tr = active_locale() == Locale::Tr;
        let (behind_repos, ahead_repos) = self.bulk_pending_counts();
        let running = self.bulk_running;
        let button = |op: BulkOp, icon: UiIcon, label: &'static str, count: usize, hint: String| {
            let is_running = running == Some(op);
            let busy = running.is_some();
            let status_bar = self.status_bar.clone();
            let highlight = count > 0 && !busy;
            div()
                .id(match op {
                    BulkOp::Fetch => "bulk-fetch-all",
                    BulkOp::Pull => "bulk-pull-all",
                    BulkOp::Push => "bulk-push-all",
                })
                .flex_1()
                .h(px(22.0))
                .rounded(px(4.0))
                .bg(if highlight {
                    palette.select_soft.gpui()
                } else {
                    palette.card.gpui()
                })
                .border_1()
                .border_color(if highlight {
                    palette.active_border.gpui()
                } else {
                    palette.border.gpui()
                })
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .text_size(px(11.0))
                .text_color(palette.text.gpui())
                .when(busy && !is_running, |el| el.opacity(0.5))
                .when(!busy, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(palette.hover.gpui()))
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.execute_command(CommandId::BulkSync(op, BulkScope::All), window, cx);
                        }))
                })
                .on_hover(move |hovered, _, cx| {
                    let hint = hovered.then(|| hint.clone());
                    status_bar.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                })
                .child(render_ui_icon(
                    icon,
                    11.0,
                    if is_running || highlight {
                        palette.primary.gpui()
                    } else {
                        palette.muted.gpui()
                    },
                ))
                .child(if is_running {
                    format!("{label}…")
                } else {
                    label.to_string()
                })
                .when(count > 0, |el| {
                    el.child(
                        div()
                            .px(px(3.0))
                            .rounded(px(3.0))
                            .bg(palette.primary.gpui())
                            .text_size(px(10.0))
                            .text_color(palette.primary_text.gpui())
                            .font_family(crate::theme::active_code_font())
                            .child(count.to_string()),
                    )
                })
        };
        div()
            .flex()
            .items_center()
            .gap(px(3.0))
            .pb(px(3.0))
            .child(button(
                BulkOp::Fetch,
                UiIcon::Refresh,
                "Fetch",
                0,
                if tr {
                    "Tüm depoları fetch et".to_string()
                } else {
                    "Fetch every repository".to_string()
                },
            ))
            .child(button(
                BulkOp::Pull,
                UiIcon::ArrowDown,
                "Pull",
                behind_repos,
                if tr {
                    "Tüm depoları çek (yalnızca güvenli fast-forward; ayrışmış depolar atlanır)"
                        .to_string()
                } else {
                    "Pull every repository (safe fast-forward only; diverged ones are skipped)"
                        .to_string()
                },
            ))
            .child(button(
                BulkOp::Push,
                UiIcon::ArrowUp,
                "Push",
                ahead_repos,
                if tr {
                    "Commit'lenmiş ama push edilmemiş tüm depoları gönder".to_string()
                } else {
                    "Push every repository with committed but unpushed work".to_string()
                },
            ))
    }

    /// Add / Clone / Init plus an overflow menu for less frequent repository list tools.
    pub(super) fn render_repo_lifecycle_bar(
        locale: Locale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let tr = locale == Locale::Tr;
        let button = |id: &'static str, label: &'static str, cmd: CommandId| {
            div()
                .id(id)
                .flex_1()
                .py(px(2.0))
                .rounded(px(4.0))
                .bg(palette.card.gpui())
                .border_1()
                .border_color(palette.border.gpui())
                .hover(|s| s.bg(palette.hover.gpui()))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .text_color(palette.text.gpui())
                .cursor_pointer()
                .on_click(cx.listener(move |ws, _, window, cx| {
                    ws.execute_command(cmd.clone(), window, cx);
                }))
                .child(label)
        };
        div()
            .flex()
            .items_center()
            .gap(px(3.0))
            .pb(px(3.0))
            .border_b_1()
            .border_color(palette.border.gpui())
            .child(button(
                "repos-add-local-btn",
                if tr { "+ Ekle" } else { "+ Add" },
                CommandId::OpenAddRepoDialog,
            ))
            .child(button(
                "repos-clone-btn",
                if tr { "Klonla" } else { "Clone" },
                CommandId::OpenCloneRepoDialog,
            ))
            .child(button(
                "repos-init-btn",
                "Init",
                CommandId::OpenInitRepoDialog,
            ))
            .child(
                div()
                    .id("repos-more-btn")
                    .px(px(5.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(palette.border.gpui())
                    .bg(palette.card.gpui())
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |ws, event: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            ws.open_context_menu(
                                event.position.x.into(),
                                event.position.y.into(),
                                vec![
                                    board_action(
                                        CommandId::OpenCreateGroupDialog,
                                        if tr { "Yeni grup…" } else { "New group…" },
                                        false,
                                    ),
                                    board_action(
                                        CommandId::ScanNestedReposActive,
                                        if tr {
                                            "Aktif depodaki alt depoları tara"
                                        } else {
                                            "Scan active repository for nested repositories"
                                        },
                                        false,
                                    ),
                                ],
                                cx,
                            );
                        }),
                    )
                    .child(render_ui_icon(UiIcon::MoreDots, 11.0, palette.muted.gpui())),
            )
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn render_repository_board(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let query = self
            .sidebar
            .repo_filter_input
            .read(cx)
            .text()
            .trim()
            .to_lowercase();
        self.rebuild_sidebar_board(&query);
        let palette = active_palette();
        let tr = active_locale() == Locale::Tr;
        let list = build_virtual_list(
            "repository-board",
            self.sidebar.repo_board.rows.len(),
            &self.sidebar.repo_list_state,
            cx.processor(|ws, range: Range<usize>, _, cx| {
                range
                    .filter_map(|index| {
                        ws.sidebar
                            .repo_board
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
            .child(self.sidebar.repo_filter_input.clone())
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
                            self.sidebar.repo_filter_mode == mode,
                            false,
                            cx.listener(move |ws, _, _, cx| {
                                ws.sidebar.repo_filter_mode = mode;
                                cx.notify();
                            }),
                        )
                    }),
                ),
            )
            .when(cx.has_active_drag(), |el| {
                el.child(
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
            })
            .when(self.sidebar.repo_board.rows.is_empty(), |el| {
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
            .child(self.wrap_virtual_list_scrollbar(
                "repository-board-scrollbar",
                &self.sidebar.repo_list_state,
                list,
                32.0,
                cx,
            ))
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
                            board_action(CommandId::BulkSync(BulkOp::Fetch, BulkScope::Group(id)), "Fetch", false),
                            board_action(CommandId::BulkSync(BulkOp::Pull, BulkScope::Group(id)), "Pull", false),
                            board_action(CommandId::BulkSync(BulkOp::Push, BulkScope::Group(id)), "Push", false),
                            board_action(CommandId::OpenRenameGroupDialog { group_id: id, current_name: ws.repo_groups.iter().find(|g| g.id == id).map_or_default(|g| g.name.clone()) }, if tr { "Yeniden adlandır" } else { "Rename group" }, false),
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
                    *ws.sidebar.repo_board.limits.entry(parent).or_insert(10) += 30;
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
                let collapsed =
                    id.is_some_and(|id| self.sidebar.repo_board.collapsed.contains(&id));
                frame
                    .pl(px(5.0 + depth.min(8) as f32 * 10.0))
                    .when(index == self.active_repo_idx, |el| {
                        el.bg(palette.select_soft.gpui())
                    })
                    .when_some(id, |el, id| {
                        let drag_path = PathBuf::from(&repo.path);
                        el.on_drag(
                            DraggedRepo {
                                id,
                                name: repo.name.clone(),
                                path: drag_path,
                            },
                            |dragged, _, _, cx| cx.new(|_| RepoDragPreview(dragged.name.clone())),
                        )
                        .external_drag_payload(
                            |dragged: &DraggedRepo, _, _| {
                                (!dragged.path.as_os_str().is_empty()).then(|| {
                                    ExternalDragPayload::Files(FileDragPaths::new([(
                                        dragged.path.clone(),
                                        true,
                                    )]))
                                })
                            },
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
                                        CommandId::BulkSync(
                                            BulkOp::Fetch,
                                            BulkScope::ParentAndNested(id),
                                        ),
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
                            .child({
                                let (text, color) = match self.repo_sync_marks.get(&repo.path) {
                                    Some(RepoSyncMark::Running(op)) => (
                                        format!(
                                            "{} · {}",
                                            repo.active_branch,
                                            match (op, tr) {
                                                (BulkOp::Fetch, true) => "fetch ediliyor…",
                                                (BulkOp::Pull, true) => "pull ediliyor…",
                                                (BulkOp::Push, true) => "push ediliyor…",
                                                (BulkOp::Fetch, false) => "fetching…",
                                                (BulkOp::Pull, false) => "pulling…",
                                                (BulkOp::Push, false) => "pushing…",
                                            }
                                        ),
                                        palette.primary.gpui(),
                                    ),
                                    Some(RepoSyncMark::Skipped(reason)) => {
                                        (format!("⚠ {reason}"), palette.warning.gpui())
                                    }
                                    Some(RepoSyncMark::Failed(reason)) => (
                                        format!("✕ {}", reason.lines().next().unwrap_or_default()),
                                        palette.danger.gpui(),
                                    ),
                                    None => (repo.active_branch.clone(), palette.muted.gpui()),
                                };
                                div()
                                    .truncate()
                                    .text_size(px(10.0))
                                    .font_family(crate::theme::active_code_font())
                                    .text_color(color)
                                    .child(text)
                            }),
                    )
                    .when_some(
                        match self.repo_sync_marks.get(&repo.path) {
                            Some(RepoSyncMark::Skipped(reason) | RepoSyncMark::Failed(reason)) => {
                                Some(reason.clone())
                            }
                            _ => None,
                        },
                        |el, reason| {
                            let status_bar = self.status_bar.clone();
                            el.on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| reason.clone());
                                status_bar.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                        },
                    )
                    .when(
                        matches!(
                            self.repo_sync_marks.get(&repo.path),
                            Some(RepoSyncMark::Running(_))
                        ),
                        |el| {
                            el.child(render_ui_icon(
                                UiIcon::Refresh,
                                11.0,
                                palette.primary.gpui(),
                            ))
                        },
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
    ContextMenuItem::action(id, label, None, danger)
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
        .when(behind > 0, |el| {
            el.child(
                div()
                    .text_color(palette.remote.gpui())
                    .child(format!("↓{behind}")),
            )
        })
        .when(ahead > 0, |el| {
            el.child(
                div()
                    .text_color(palette.primary.gpui())
                    .child(format!("↑{ahead}")),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::model::RepoSummary;
    use gitrust_core::PathRevision;

    fn sample_repo(id: i64, name: &str, dirty: usize, ahead: u32, behind: u32) -> RepoSummary {
        RepoSummary {
            worktree_id: Some(WorktreeId(id)),
            path_revision: PathRevision(1),
            common_dir: None,
            name: name.to_string(),
            path: format!("/repos/{name}"),
            active_branch: "main".to_string(),
            linked_worktree: None,
            upstream: Some("origin/main".to_string()),
            ahead,
            behind,
            dirty_count: dirty,
            last_fetched: None,
            is_missing: false,
            is_real_repo: true,
        }
    }

    #[test]
    fn sidebar_board_cache_tracks_collapsed_and_progressive_limits() {
        let mut cache = SidebarBoardCache::default();
        assert!(cache.key.is_none());
        assert!(cache.rows.is_empty());

        let parent = WorktreeId(42);
        cache.collapsed.insert(parent);
        assert!(cache.collapsed.contains(&parent));
        cache.collapsed.remove(&parent);
        assert!(!cache.collapsed.contains(&parent));

        let limit = cache.limits.entry(parent).or_insert(10);
        *limit += 30;
        assert_eq!(cache.limits.get(&parent), Some(&40));
    }

    #[test]
    fn repo_filter_mode_classifies_all_dirty_and_diverged_repos() {
        let clean = sample_repo(1, "clean", 0, 0, 0);
        let dirty = sample_repo(2, "dirty", 3, 0, 0);
        let diverged = sample_repo(3, "diverged", 0, 2, 1);

        let matches_mode = |r: &RepoSummary, mode: RepoFilterMode| match mode {
            RepoFilterMode::All => true,
            RepoFilterMode::Dirty => r.dirty_count > 0,
            RepoFilterMode::Diverged => r.ahead > 0 && r.behind > 0,
        };

        assert!(matches_mode(&clean, RepoFilterMode::All));
        assert!(!matches_mode(&clean, RepoFilterMode::Dirty));
        assert!(matches_mode(&dirty, RepoFilterMode::Dirty));
        assert!(!matches_mode(&dirty, RepoFilterMode::Diverged));
        assert!(matches_mode(&diverged, RepoFilterMode::Diverged));
    }

    #[test]
    fn action_priority_sort_places_dirty_and_diverged_before_clean_alphabetically() {
        let mut repos = [
            sample_repo(1, "zeta-clean", 0, 0, 0),
            sample_repo(2, "beta-dirty", 2, 0, 0),
            sample_repo(3, "alpha-clean", 0, 0, 0),
            sample_repo(4, "gamma-diverged", 0, 1, 2),
        ];
        repos.sort_by_key(|r| {
            let needs_action = r.dirty_count > 0 || (r.ahead > 0 && r.behind > 0);
            (!needs_action, r.name.to_ascii_lowercase())
        });
        let names: Vec<&str> = repos.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["beta-dirty", "gamma-diverged", "alpha-clean", "zeta-clean"]
        );
    }

    #[test]
    fn more_row_emits_after_visible_children_and_nested_subtrees() {
        let root_a = WorktreeId(1);
        let child_1 = WorktreeId(2);
        let mut pending = vec![
            PendingBoardItem::Repo {
                index: 99,
                depth: 0,
                parent: None,
            },
            PendingBoardItem::Repo {
                index: 0,
                depth: 0,
                parent: None,
            },
        ];
        let mut order = Vec::new();
        while let Some(item) = pending.pop() {
            match item {
                PendingBoardItem::More {
                    parent,
                    remaining,
                    depth,
                } => order.push(format!("more:{}:{remaining}:{depth}", parent.0)),
                PendingBoardItem::Repo { index, depth, .. } => {
                    order.push(format!("repo:{index}:{depth}"));
                    if index == 0 {
                        push_limited_children(&mut pending, root_a, depth, &[1, 2, 3, 4], 2);
                    } else if index == 1 {
                        push_limited_children(&mut pending, child_1, depth, &[10, 11], 10);
                    }
                }
            }
        }
        assert_eq!(
            order,
            vec![
                "repo:0:0",
                "repo:1:1",
                "repo:10:2",
                "repo:11:2",
                "repo:2:1",
                "more:1:2:1",
                "repo:99:0",
            ]
        );
    }

    #[test]
    fn subtree_stats_propagate_depth_two_filter_matches_and_badge_totals() {
        let repos = vec![
            sample_repo(1, "root-parent", 0, 1, 0),
            sample_repo(2, "mid-child", 1, 0, 2),
            sample_repo(3, "deep-grandchild", 4, 3, 1),
        ];
        let mut children = HashMap::new();
        children.insert(0usize, vec![1usize]);
        children.insert(1usize, vec![2usize]);
        children.insert(2usize, Vec::new());

        let mut memo = HashMap::new();
        let mut visiting = HashSet::new();
        let matches = |idx: usize| repos[idx].name.contains("grandchild");
        let root_stats =
            compute_repo_subtree_stats(0, &repos, &children, &matches, &mut memo, &mut visiting);
        assert!(root_stats.any_match);
        assert_eq!(root_stats.total_dirty, 5);
        assert_eq!(root_stats.total_ahead, 4);
        assert_eq!(root_stats.total_behind, 3);
        assert!(memo[&1].any_match);
        assert!(memo[&2].any_match);
    }
}
