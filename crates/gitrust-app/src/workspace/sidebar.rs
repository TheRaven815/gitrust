//! Far-Left Activity Rail + Resizable Left Sidebar:
//! - Activity Rail: Git Workspace, Project Files, GitHub/PRs, Settings
//! - Top segmented tabs with adaptive counter pills (`Repos`, `Changes`, `Worktree`, `Stash`, `PRs`)
//! - Resizable & collapsible bottom **Branches & Tags** drawer (`HEAD`, `Favorites`, `Local`,
//!   `Remote`, `Tags`, `/` folder grouping, instant filter `TextField`)
//! - Fixed bottom strip: active `Upstream` (1-click connect when unbound) + last `Fetched` time.

#[cfg(any(feature = "gui", test))]
use std::collections::{BTreeMap, BTreeSet, HashMap};
#[cfg(any(feature = "gui", test))]
use std::sync::Arc;

#[cfg(feature = "gui")]
use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::active_locale;
#[cfg(any(feature = "gui", test))]
use gitrust_core::{
    Locale, StagingMode, StatusEntry, StatusTreeNode, TriCheckState, UnifiedSelection,
    build_filtered_compacted_status_tree, build_status_tree, compact_status_tree,
};

#[cfg(feature = "gui")]
use crate::components::overlays::{CommandId, ContextMenuItem};
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::components::virtual_list::build_virtual_list;
#[cfg(any(feature = "gui", test))]
use crate::fuzzy::PreparedQuery;
#[cfg(feature = "gui")]
use crate::icons::icon_for_path;
#[cfg(any(feature = "gui", test))]
use crate::strings::UiStrings;
#[cfg(feature = "gui")]
use crate::theme::{ColorToken, active_palette};
#[cfg(feature = "gui")]
use crate::workspace::model::{
    ActivityRailTab, CenterTab, EffectiveLayout, SidebarTab,
};
#[cfg(any(feature = "gui", test))]
use crate::workspace::model::{BranchEntry, ChangesListLayout, RefKind};
#[cfg(feature = "gui")]
use crate::workspace::{CockpitWorkspace, DragTarget};

#[cfg(any(feature = "gui", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BranchDrawerRow {
    SectionHeader {
        title: &'static str,
        count: usize,
    },
    FolderHeader {
        folder: String,
        count: usize,
        collapsed: bool,
    },
    Branch {
        branch_idx: usize,
        indented: bool,
    },
}

#[cfg(any(feature = "gui", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct BranchDrawerCacheKey {
    branches_rev: u64,
    collapsed_folders_rev: u64,
    query: String,
    favorites_only: bool,
    show_tags: bool,
    group_by_slash: bool,
    locale: Locale,
}

/// Generation-keyed cache for the Branches & Tags drawer:
/// - `local_branch_is_head`: built once per `branches_rev` for O(1) remote-to-local lookups
/// - `rows`: filtered + folder-grouped virtual list rows, rebuilt only when inputs change.
#[cfg(any(feature = "gui", test))]
#[derive(Debug, Default)]
pub(crate) struct BranchDrawerCache {
    local_map_rev: Option<u64>,
    local_branch_is_head: HashMap<String, bool>,
    rows_key: Option<BranchDrawerCacheKey>,
    rows: Arc<Vec<BranchDrawerRow>>,
    #[cfg(test)]
    pub(crate) rebuild_count: usize,
    #[cfg(test)]
    pub(crate) local_map_rebuild_count: usize,
}

#[cfg(any(feature = "gui", test))]
impl BranchDrawerCache {
    pub(crate) fn ensure_local_map(&mut self, branches_rev: u64, branches: &[BranchEntry]) {
        if self.local_map_rev == Some(branches_rev) {
            return;
        }
        self.local_branch_is_head.clear();
        for b in branches {
            if matches!(b.kind, RefKind::Head | RefKind::Local) {
                let is_head = b.kind == RefKind::Head;
                let slot = self
                    .local_branch_is_head
                    .entry(b.name.clone())
                    .or_insert(is_head);
                *slot |= is_head;
            }
        }
        self.local_map_rev = Some(branches_rev);
        #[cfg(test)]
        {
            self.local_map_rebuild_count += 1;
        }
    }

    pub(crate) fn lookup_local_for_remote(&self, remote_name: &str) -> Option<(String, bool)> {
        let (_, suffix) = remote_name.split_once('/')?;
        self.local_branch_is_head
            .get(suffix)
            .map(|&is_head| (suffix.to_string(), is_head))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rows(
        &mut self,
        branches_rev: u64,
        collapsed_folders_rev: u64,
        branches: &[BranchEntry],
        query: &str,
        favorites_only: bool,
        show_tags: bool,
        group_by_slash: bool,
        collapsed_folders: &BTreeSet<String>,
        locale: Locale,
    ) -> Arc<Vec<BranchDrawerRow>> {
        self.ensure_local_map(branches_rev, branches);

        let key_matches = self.rows_key.as_ref().is_some_and(|k| {
            k.branches_rev == branches_rev
                && k.collapsed_folders_rev == collapsed_folders_rev
                && k.query == query
                && k.favorites_only == favorites_only
                && k.show_tags == show_tags
                && k.group_by_slash == group_by_slash
                && k.locale == locale
        });
        if key_matches {
            return Arc::clone(&self.rows);
        }

        let prepared = PreparedQuery::new(query);
        let mut favorites: Vec<(usize, &BranchEntry)> = Vec::new();
        let mut heads: Vec<(usize, &BranchEntry)> = Vec::new();
        let mut local_branches: Vec<(usize, &BranchEntry)> = Vec::new();
        let mut remotes: Vec<(usize, &BranchEntry)> = Vec::new();
        let mut tags: Vec<(usize, &BranchEntry)> = Vec::new();

        for (idx, b) in branches.iter().enumerate() {
            if favorites_only && !b.favorite {
                continue;
            }
            if !show_tags && b.kind == RefKind::Tag {
                continue;
            }
            if prepared.match_candidate(&b.name).is_none() {
                continue;
            }
            if b.favorite {
                favorites.push((idx, b));
            }
            match b.kind {
                RefKind::Head => heads.push((idx, b)),
                RefKind::Local => local_branches.push((idx, b)),
                RefKind::Remote => remotes.push((idx, b)),
                RefKind::Tag => tags.push((idx, b)),
            }
        }

        let strings = UiStrings::for_locale(locale);
        let approx_cap =
            favorites.len() + heads.len() + local_branches.len() + remotes.len() + tags.len() + 16;
        let mut rows = Vec::with_capacity(approx_cap);
        push_branch_section_rows_into(
            strings.section_favorites,
            &favorites,
            group_by_slash,
            collapsed_folders,
            &mut rows,
        );
        push_branch_section_rows_into(
            strings.section_head,
            &heads,
            group_by_slash,
            collapsed_folders,
            &mut rows,
        );
        push_branch_section_rows_into(
            strings.section_local,
            &local_branches,
            group_by_slash,
            collapsed_folders,
            &mut rows,
        );
        push_branch_section_rows_into(
            strings.section_remote,
            &remotes,
            group_by_slash,
            collapsed_folders,
            &mut rows,
        );
        push_branch_section_rows_into(
            strings.section_tags,
            &tags,
            group_by_slash,
            collapsed_folders,
            &mut rows,
        );

        let arc = Arc::new(rows);
        self.rows = Arc::clone(&arc);
        self.rows_key = Some(BranchDrawerCacheKey {
            branches_rev,
            collapsed_folders_rev,
            query: query.to_string(),
            favorites_only,
            show_tags,
            group_by_slash,
            locale,
        });
        #[cfg(test)]
        {
            self.rebuild_count += 1;
        }
        arc
    }
}

#[cfg(any(feature = "gui", test))]
fn push_branch_section_rows_into(
    title: &'static str,
    entries: &[(usize, &BranchEntry)],
    group_by_slash: bool,
    collapsed_folders: &BTreeSet<String>,
    out: &mut Vec<BranchDrawerRow>,
) {
    if entries.is_empty() {
        return;
    }
    out.push(BranchDrawerRow::SectionHeader {
        title,
        count: entries.len(),
    });
    if !group_by_slash {
        for &(branch_idx, _) in entries {
            out.push(BranchDrawerRow::Branch {
                branch_idx,
                indented: false,
            });
        }
        return;
    }

    let mut root_items: Vec<usize> = Vec::new();
    let mut folders: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for &(branch_idx, entry) in entries {
        match entry.split_folder() {
            (Some(folder), _) => folders
                .entry(folder.to_string())
                .or_default()
                .push(branch_idx),
            (None, _) => root_items.push(branch_idx),
        }
    }
    for branch_idx in root_items {
        out.push(BranchDrawerRow::Branch {
            branch_idx,
            indented: false,
        });
    }
    for (folder, items) in folders {
        let collapsed = collapsed_folders.contains(&folder);
        out.push(BranchDrawerRow::FolderHeader {
            folder,
            count: items.len(),
            collapsed,
        });
        if !collapsed {
            for branch_idx in items {
                out.push(BranchDrawerRow::Branch {
                    branch_idx,
                    indented: true,
                });
            }
        }
    }
}

#[cfg(any(feature = "gui", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChangesRow {
    ClassicHeader {
        staged: bool,
        count: usize,
        open: bool,
    },
    Directory {
        name: String,
        full_path: String,
        collapse_key: String,
        depth: usize,
        check_state: TriCheckState,
        collapsed: bool,
        classic_section_staged: Option<bool>,
    },
    File {
        entry_idx: usize,
        depth: usize,
        classic_section_staged: Option<bool>,
    },
}

#[cfg(any(feature = "gui", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct ChangesRowsCacheKey {
    status_rev: u64,
    selection_rev: u64,
    collapsed_dirs_rev: u64,
    staging_mode: StagingMode,
    changes_layout: ChangesListLayout,
    classic_staged_open: bool,
    classic_unstaged_open: bool,
}

/// Generation-keyed cache for flattened working-tree changes rows (`Tree` / `Flat`,
/// `Unified` / `Classic`), avoiding per-frame `build_status_tree` + compaction + flattening.
#[cfg(any(feature = "gui", test))]
#[derive(Debug, Default)]
pub(crate) struct ChangesRowsCache {
    key: Option<ChangesRowsCacheKey>,
    rows: Arc<Vec<ChangesRow>>,
    #[cfg(test)]
    pub(crate) rebuild_count: usize,
}

#[cfg(any(feature = "gui", test))]
impl ChangesRowsCache {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rows(
        &mut self,
        status_rev: u64,
        selection_rev: u64,
        collapsed_dirs_rev: u64,
        staging_mode: StagingMode,
        changes_layout: ChangesListLayout,
        classic_staged_open: bool,
        classic_unstaged_open: bool,
        status_entries: &[StatusEntry],
        unified_selection: &UnifiedSelection,
        collapsed_change_dirs: &BTreeSet<String>,
    ) -> Arc<Vec<ChangesRow>> {
        let next_key = ChangesRowsCacheKey {
            status_rev,
            selection_rev,
            collapsed_dirs_rev,
            staging_mode,
            changes_layout,
            classic_staged_open,
            classic_unstaged_open,
        };
        if self.key.as_ref() == Some(&next_key) {
            return Arc::clone(&self.rows);
        }

        let mut rows = Vec::with_capacity(status_entries.len() + 8);
        if staging_mode == StagingMode::Classic {
            let staged_indices: Vec<(usize, &StatusEntry)> = status_entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.has_staged())
                .collect();
            let unstaged_indices: Vec<(usize, &StatusEntry)> = status_entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.has_unstaged() || e.is_untracked)
                .collect();

            push_classic_changes_section(
                true,
                classic_staged_open,
                changes_layout,
                &staged_indices,
                collapsed_change_dirs,
                &mut rows,
            );
            push_classic_changes_section(
                false,
                classic_unstaged_open,
                changes_layout,
                &unstaged_indices,
                collapsed_change_dirs,
                &mut rows,
            );
        } else if changes_layout == ChangesListLayout::Tree && !status_entries.is_empty() {
            let tree = compact_status_tree(build_status_tree(status_entries, |entry| {
                if unified_selection.is_selected(&entry.path) {
                    TriCheckState::Checked
                } else {
                    TriCheckState::Unchecked
                }
            }));
            flatten_status_tree_nodes(&tree, 0, collapsed_change_dirs, None, &mut rows);
        } else {
            for idx in 0..status_entries.len() {
                rows.push(ChangesRow::File {
                    entry_idx: idx,
                    depth: 0,
                    classic_section_staged: None,
                });
            }
        }

        let arc = Arc::new(rows);
        self.rows = Arc::clone(&arc);
        self.key = Some(next_key);
        #[cfg(test)]
        {
            self.rebuild_count += 1;
        }
        arc
    }
}

#[cfg(any(feature = "gui", test))]
fn push_classic_changes_section(
    staged: bool,
    open: bool,
    changes_layout: ChangesListLayout,
    indices: &[(usize, &StatusEntry)],
    collapsed_change_dirs: &BTreeSet<String>,
    rows: &mut Vec<ChangesRow>,
) {
    rows.push(ChangesRow::ClassicHeader {
        staged,
        count: indices.len(),
        open,
    });
    if !open {
        return;
    }
    if changes_layout == ChangesListLayout::Tree && !indices.is_empty() {
        let state = if staged {
            TriCheckState::Checked
        } else {
            TriCheckState::Unchecked
        };
        let tree = build_filtered_compacted_status_tree(indices, |_| state);
        flatten_status_tree_nodes(&tree, 0, collapsed_change_dirs, Some(staged), rows);
    } else {
        for (idx, _) in indices {
            rows.push(ChangesRow::File {
                entry_idx: *idx,
                depth: 0,
                classic_section_staged: Some(staged),
            });
        }
    }
}

#[cfg(any(feature = "gui", test))]
pub(crate) fn change_dir_collapse_key(
    full_path: &str,
    classic_section_staged: Option<bool>,
) -> String {
    match classic_section_staged {
        Some(true) => format!("staged:{full_path}"),
        Some(false) => format!("unstaged:{full_path}"),
        None => format!("unified:{full_path}"),
    }
}

#[cfg(any(feature = "gui", test))]
fn flatten_status_tree_nodes(
    nodes: &[StatusTreeNode],
    depth: usize,
    collapsed_dirs: &BTreeSet<String>,
    classic_section_staged: Option<bool>,
    out: &mut Vec<ChangesRow>,
) {
    for node in nodes {
        match node {
            StatusTreeNode::Directory {
                name,
                full_path,
                check_state,
                children,
            } => {
                let collapse_key = change_dir_collapse_key(full_path, classic_section_staged);
                let collapsed = collapsed_dirs.contains(&collapse_key);
                out.push(ChangesRow::Directory {
                    name: name.clone(),
                    full_path: full_path.clone(),
                    collapse_key,
                    depth,
                    check_state: *check_state,
                    collapsed,
                    classic_section_staged,
                });
                if !collapsed {
                    flatten_status_tree_nodes(
                        children,
                        depth + 1,
                        collapsed_dirs,
                        classic_section_staged,
                        out,
                    );
                }
            }
            StatusTreeNode::File { entry_index, .. } => {
                out.push(ChangesRow::File {
                    entry_idx: *entry_index,
                    depth,
                    classic_section_staged,
                });
            }
        }
    }
}

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_activity_rail(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());

        let items = [
            (ActivityRailTab::Git, UiIcon::GitBranch, strings.rail_git),
            (ActivityRailTab::Files, UiIcon::Folder, strings.rail_files),
            (
                ActivityRailTab::GitHub,
                UiIcon::PullRequest,
                strings.rail_github,
            ),
            (
                ActivityRailTab::Settings,
                UiIcon::Settings,
                strings.rail_settings,
            ),
        ];

        let mut col = div()
            .w(px(36.0))
            .h_full()
            .py(px(6.0))
            .bg(palette.rail_bg.gpui())
            .border_r_1()
            .border_color(palette.border.gpui())
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0();

        for (idx, (tab, icon, tooltip)) in items.into_iter().enumerate() {
            let active = self.rail_tab == tab;
            let status_bar_hover = self.status_bar.clone();
            let icon_color = if active {
                palette.primary.gpui()
            } else {
                palette.muted.gpui()
            };
            col = col.child(
                div()
                    .id(("activity-rail-btn", idx))
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        palette.active.gpui()
                    } else {
                        gpui::rgba(0x0000_0000)
                    })
                    .border_1()
                    .border_color(if active {
                        palette.active_border.gpui()
                    } else {
                        gpui::rgba(0x0000_0000)
                    })
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_hover(move |hovered, _, cx| {
                        let hint = hovered.then(|| tooltip.to_string());
                        status_bar_hover.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                            this.rail_tab = tab;
                            match tab {
                                ActivityRailTab::Files => {
                                    this.center_tab = CenterTab::FileViewer;
                                    this.reload_project_files(cx);
                                }
                                ActivityRailTab::GitHub => {
                                    this.sidebar.tab = SidebarTab::Prs;
                                    this.center_tab = CenterTab::PrDiff;
                                    if this.pull_requests.is_empty() && !this.is_github_loading() {
                                        this.refresh_github_context(cx);
                                    }
                                }
                                ActivityRailTab::Git => {
                                    if this.sidebar.tab == SidebarTab::Prs {
                                        this.sidebar.tab = if this.changes.working_files.is_empty()
                                        {
                                            SidebarTab::Repos
                                        } else {
                                            SidebarTab::Changes
                                        };
                                    }
                                    if matches!(
                                        this.center_tab,
                                        CenterTab::FileViewer | CenterTab::PrDiff
                                    ) {
                                        this.center_tab = CenterTab::Log;
                                    }
                                }
                                ActivityRailTab::Settings => {}
                            }
                            cx.notify();
                        }),
                    )
                    .child(render_ui_icon(icon, 15.0, icon_color)),
            );
        }

        col
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn render_left_sidebar(
        &mut self,
        effective: EffectiveLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());
        let repo_count = self.repos.len();
        let dirty_count = self.changes.working_files.len();
        let wt_count = self
            .worktrees
            .detailed
            .len()
            .max(self.worktrees.items.len());
        let stash_count =
            self.detailed_stashes.len().max(self.real_stashes.len()) + self.shelves.len();

        let tabs = [
            (
                SidebarTab::Repos,
                strings.tab_repos,
                UiIcon::Repo,
                repo_count,
            ),
            (
                SidebarTab::Changes,
                strings.tab_changes,
                UiIcon::Changes,
                dirty_count,
            ),
            (
                SidebarTab::Worktrees,
                strings.tab_worktrees,
                UiIcon::Worktree,
                wt_count,
            ),
            (
                SidebarTab::Stashes,
                strings.tab_stashes,
                UiIcon::Stash,
                stash_count,
            ),
            (
                SidebarTab::Prs,
                strings.tab_prs,
                UiIcon::PullRequest,
                self.pull_requests.len(),
            ),
        ];

        let active_tab_title = match self.sidebar.tab {
            SidebarTab::Repos => strings.tab_repos,
            SidebarTab::Changes => strings.tab_changes,
            SidebarTab::Worktrees => strings.tab_worktrees,
            SidebarTab::Stashes => strings.tab_stashes,
            SidebarTab::Prs => strings.tab_prs,
        };

        // Single-row, never-wrapping icon + counter segmented strip
        let mut tab_row = div()
            .w_full()
            .px(px(5.0))
            .pt(px(4.0))
            .pb(px(3.0))
            .flex()
            .items_center()
            .gap(px(3.0))
            .flex_shrink_0();

        for (idx, (tab, full_label, icon, count)) in tabs.into_iter().enumerate() {
            let active = self.sidebar.tab == tab;
            let status_bar_hover = self.status_bar.clone();
            let icon_color = if active {
                palette.primary.gpui()
            } else {
                palette.muted.gpui()
            };
            tab_row = tab_row.child(
                div()
                    .id(("sidebar-seg-tab", idx))
                    .flex_1()
                    .min_w_0()
                    .h(px(22.0))
                    .px(px(3.0))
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
                    .hover(|s| s.bg(palette.hover.gpui()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(3.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .on_hover(move |hovered, _, cx| {
                        let sc = crate::keymap::format_keystroke_for_platform(&format!(
                            "secondary-{}",
                            idx + 1
                        ));
                        let hint = hovered.then(|| format!("{full_label} ({count}) · {sc}"));
                        status_bar_hover.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_sidebar_tab(tab, cx);
                        }),
                    )
                    .child(render_ui_icon(icon, 12.0, icon_color))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_family(crate::theme::active_code_font())
                            .font_weight(if active {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(if active {
                                palette.primary.gpui()
                            } else {
                                palette.subtle.gpui()
                            })
                            .child(format!("{count}")),
                    ),
            );
        }

        let status_bar_refresh = self.status_bar.clone();
        let refresh_locale = active_locale();
        let tab_strip = div()
            .w_full()
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(tab_row)
            .child(
                div()
                    .w_full()
                    .px(px(7.0))
                    .pb(px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.muted.gpui())
                            .child(active_tab_title),
                    )
                    .child(
                        div()
                            .id("sidebar-refresh-repo-btn")
                            .px(px(5.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .text_size(px(10.5))
                            .text_color(palette.subtle.gpui())
                            .cursor_pointer()
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| {
                                    if refresh_locale == Locale::Tr {
                                        "Depo durumunu, dalları ve geçmişi yenile".to_string()
                                    } else {
                                        "Refresh repository status, branches & history".to_string()
                                    }
                                });
                                status_bar_refresh
                                    .update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_active_repo(cx);
                                    if this.sidebar.tab == SidebarTab::Prs {
                                        this.refresh_github_context(cx);
                                    }
                                }),
                            )
                            .child(render_ui_icon(UiIcon::Refresh, 11.0, palette.subtle.gpui())),
                    ),
            );

        // Upper sidebar content according to active segmented tab
        let upper_content = self.render_sidebar_tab_body(window, cx);

        // Collapsible + drag-resizable bottom Branches & Tags drawer (when not detached into Log)
        let branches_drawer = if effective.show_detached_branches {
            None
        } else {
            Some(self.render_branches_drawer(false, window, cx))
        };

        // Fixed bottom strip: Upstream + Fetched time
        let repo = self.active_repo().cloned();
        let upstream = repo.as_ref().and_then(|r| r.upstream.clone());
        let fetched = repo
            .as_ref()
            .and_then(|r| r.last_fetched.clone())
            .unwrap_or_else(|| strings.fetched_never.to_string());

        let bottom_strip = div()
            .w_full()
            .h(px(22.0))
            .px(px(7.0))
            .bg(palette.chrome.gpui())
            .border_t_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(5.0))
            .flex_shrink_0()
            .text_size(px(11.0))
            .child(if let Some(up) = upstream {
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .min_w_0()
                    .child(render_ui_icon(
                        UiIcon::SyncArrows,
                        12.0,
                        palette.remote.gpui(),
                    ))
                    .child(
                        div()
                            .font_family(crate::theme::active_code_font())
                            .text_color(palette.muted.gpui())
                            .truncate()
                            .child(up),
                    )
                    .into_any_element()
            } else if repo.is_some() {
                div()
                    .text_color(palette.subtle.gpui())
                    .truncate()
                    .child(strings.upstream_none)
                    .into_any_element()
            } else {
                div()
                    .text_color(palette.subtle.gpui())
                    .child("—")
                    .into_any_element()
            })
            .child(
                div()
                    .text_color(palette.subtle.gpui())
                    .flex_shrink_0()
                    .child(format!("{}: {fetched}", strings.fetched_label)),
            );

        // Right-edge resize splitter handle (crisp 1px hairline inside a 3px drag zone)
        let resize_handle = div()
            .id("sidebar-resize-handle")
            .w(px(3.0))
            .h_full()
            .bg(palette.sidebar_bg.gpui())
            .border_r_1()
            .border_color(palette.border.gpui())
            .hover(|s| s.bg(palette.active_border.gpui()))
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.active_drag = Some((DragTarget::SidebarWidth, ev.position));
                    cx.notify();
                }),
            );

        div()
            .h_full()
            .flex()
            .flex_shrink_0()
            .child(
                div()
                    .w(px(effective.sidebar_width))
                    .h_full()
                    .bg(palette.sidebar_bg.gpui())
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(tab_strip)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(upper_content),
                    )
                    .when_some(branches_drawer, ParentElement::child)
                    .child(bottom_strip),
            )
            .child(resize_handle)
    }

    #[allow(clippy::too_many_lines)]
    fn render_sidebar_tab_body(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());
        let is_dark = palette.resolved.is_dark();

        let mut list = div()
            .id("sidebar-tab-body-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(5.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .when(
                !matches!(
                    self.sidebar.tab,
                    SidebarTab::Repos | SidebarTab::Worktrees | SidebarTab::Changes
                ),
                StatefulInteractiveElement::overflow_y_scroll,
            )
            .when(
                matches!(
                    self.sidebar.tab,
                    SidebarTab::Repos | SidebarTab::Worktrees | SidebarTab::Changes
                ),
                Styled::overflow_hidden,
            );

        match self.sidebar.tab {
            SidebarTab::Repos => {
                let locale = active_locale();
                // Quick Repo Lifecycle actions strip (+ Add, Clone, Init)
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .pb(px(3.0))
                        .border_b_1()
                        .border_color(palette.border.gpui())
                        .child(
                            div()
                                .id("repos-add-local-btn")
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
                                .on_click(cx.listener(|this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::OpenAddRepoDialog,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(if locale == Locale::Tr {
                                    "+ Ekle"
                                } else {
                                    "+ Add"
                                }),
                        )
                        .child(
                            div()
                                .id("repos-clone-btn")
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
                                .on_click(cx.listener(|this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::OpenCloneRepoDialog,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(if locale == Locale::Tr {
                                    "Klonla"
                                } else {
                                    "Clone"
                                }),
                        )
                        .child(
                            div()
                                .id("repos-init-btn")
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
                                .on_click(cx.listener(|this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::OpenInitRepoDialog,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child("Init"),
                        ),
                );

                // Multi-Repo Groups & Batch Fetch toolbar
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .pb(px(3.0))
                        .child(Self::action_chip(
                            "repos-new-group-btn",
                            if locale == Locale::Tr {
                                "+ Grup"
                            } else {
                                "+ Group"
                            },
                            false,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::OpenCreateGroupDialog, window, cx);
                            }),
                        ))
                        .child(Self::action_chip(
                            "repos-scan-nested-btn",
                            if locale == Locale::Tr {
                                "Alt Tara"
                            } else {
                                "Nested"
                            },
                            false,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::ScanNestedReposActive, window, cx);
                            }),
                        ))
                        .child(Self::action_chip(
                            "repos-batch-fetch-all",
                            if locale == Locale::Tr {
                                "Toplu Fetch"
                            } else {
                                "Fetch All"
                            },
                            false,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::BatchFetchAllRepos, window, cx);
                            }),
                        )),
                );

                list = list.child(self.render_repository_board(cx));
            }
            SidebarTab::Changes => {
                list = list.child(self.render_changes_panel(is_dark, &strings, cx));
            }
            SidebarTab::Worktrees => {
                list = list.child(self.render_worktree_board(cx));
            }
            SidebarTab::Stashes => {
                let locale = active_locale();
                let is_tr = locale == Locale::Tr;
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .pb(px(4.0))
                        .border_b_1()
                        .border_color(palette.border.gpui())
                        .child(Self::action_chip(
                            "st-save-btn",
                            "+ Stash",
                            true,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::OpenSaveStashDialog, window, cx);
                            }),
                        ))
                        .child(Self::action_chip(
                            "st-shelve-btn",
                            if is_tr { "+ Raf (Shelf)" } else { "+ Shelve" },
                            false,
                            false,
                            cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::OpenShelveFilesDialog, window, cx);
                            }),
                        )),
                );

                list = list.child(
                    div()
                        .pt(px(2.0))
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.subtle.gpui())
                        .child(format!("Git Stashes ({})", self.detailed_stashes.len())),
                );

                if self.detailed_stashes.is_empty() {
                    list = list.child(
                        div()
                            .p(px(7.0))
                            .rounded(px(5.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(if is_tr {
                                "Kayıtlı Git stash yok."
                            } else {
                                "No Git stashes saved."
                            }),
                    );
                } else {
                    for (i, st) in self.detailed_stashes.iter().enumerate() {
                        let sref = st.reference.clone();
                        let is_sel = self
                            .selected_stash_preview
                            .as_ref()
                            .is_some_and(|p| p.reference == st.reference);
                        list = list.child(
                            div()
                                .id(("sidebar-stash-item", i))
                                .px(px(6.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .bg(if is_sel {
                                    palette.select_soft.gpui()
                                } else {
                                    palette.card.gpui()
                                })
                                .border_1()
                                .border_color(if is_sel {
                                    palette.active_border.gpui()
                                } else {
                                    palette.border.gpui()
                                })
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::SelectStashRef(sref.clone()),
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.primary.gpui())
                                        .child(format!("{} · {}", st.reference, st.short_oid)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .truncate()
                                        .child(st.message.clone()),
                                ),
                        );
                    }
                }

                // Independent Patch Shelf section (`<git-common-dir>/gitrust-shelf/`)
                list = list.child(
                    div()
                        .pt(px(6.0))
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.subtle.gpui())
                        .child(format!("Patch Shelf ({})", self.shelves.len())),
                );

                if self.shelves.is_empty() {
                    list = list.child(
                        div()
                            .p(px(7.0))
                            .rounded(px(5.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_xs()
                            .text_color(palette.subtle.gpui())
                            .child(if is_tr {
                                "refs/stash'e dokunmadan dosya yamaları saklayın."
                            } else {
                                "Shelve selected files without touching refs/stash."
                            }),
                    );
                } else {
                    for (i, shelf) in self.shelves.iter().enumerate() {
                        let sid = shelf.id.clone();
                        let is_sel = self.selected_shelf_id.as_deref() == Some(shelf.id.as_str());
                        list = list.child(
                            div()
                                .id(("sidebar-shelf-item", i))
                                .px(px(6.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .bg(if is_sel {
                                    palette.select_soft.gpui()
                                } else {
                                    palette.card.gpui()
                                })
                                .border_1()
                                .border_color(if is_sel {
                                    palette.active_border.gpui()
                                } else {
                                    palette.border.gpui()
                                })
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                        this.execute_command(
                                            CommandId::SelectShelfId(sid.clone()),
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.text.gpui())
                                        .truncate()
                                        .child(shelf.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.subtle.gpui())
                                        .child(format!(
                                            "{} · {} file(s)",
                                            shelf.branch,
                                            shelf.files.len()
                                        )),
                                ),
                        );
                    }
                }
            }
            SidebarTab::Prs => {
                list = list.child(self.render_prs_sidebar_panel(cx));
            }
        }

        list
    }

    /// Renders the **Branches & Tags** drawer either inside the Left Sidebar bottom (resizable +
    /// collapsible) or detached into a dedicated Log side column (`Ctrl+B`).
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_branches_drawer(
        &mut self,
        detached: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let active_lang = active_locale();
        let strings = UiStrings::for_locale(active_lang);
        let query = self.sidebar.branch_filter_input.read(cx).text().to_string();

        let header = div()
            .w_full()
            .h(px(25.0))
            .px(px(7.0))
            .bg(palette.chrome.gpui())
            .border_t_1()
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id(if detached {
                        "branches-drawer-hdr-detached"
                    } else {
                        "branches-drawer-hdr"
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.text.gpui())
                    .on_click(cx.listener(move |this, _, _, cx| {
                            if !detached {
                                this.layout.branches_drawer_open =
                                    !this.layout.branches_drawer_open;
                                this.persist_layout_preferences();
                                cx.notify();
                            }
                        }),
                    )
                    .child(render_ui_icon(
                        if detached || self.layout.branches_drawer_open {
                            UiIcon::ChevronDown
                        } else {
                            UiIcon::ChevronRight
                        },
                        11.0,
                        palette.muted.gpui(),
                    ))
                    .child(strings.branches_drawer_title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        div()
                            .id(if detached {
                                "branches-new-btn-det"
                            } else {
                                "branches-new-btn"
                            })
                            .px(px(5.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_size(px(10.5))
                            .text_color(palette.primary.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::OpenCreateBranchDialog,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child(if active_locale() == Locale::Tr {
                                "+ Dal"
                            } else {
                                "+ Branch"
                            }),
                    )
                    .child(
                        div()
                            .id(if detached {
                                "tags-new-btn-det"
                            } else {
                                "tags-new-btn"
                            })
                            .px(px(5.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_size(px(10.5))
                            .text_color(palette.warning.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                    this.execute_command(
                                        CommandId::OpenCreateTagDialog,
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .child(if active_locale() == Locale::Tr {
                                "+ Etiket"
                            } else {
                                "+ Tag"
                            }),
                    )
                    .child(
                        div()
                            .id(if detached {
                                "branches-reattach-btn"
                            } else {
                                "branches-detach-btn"
                            })
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                    this.layout.branches_detached_in_log =
                                        !this.layout.branches_detached_in_log;
                                    this.persist_layout_preferences();
                                    cx.notify();
                                }),
                            )
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(render_ui_icon(
                                if detached {
                                    UiIcon::AttachLeft
                                } else {
                                    UiIcon::DetachRight
                                },
                                12.0,
                                palette.muted.gpui(),
                            )),
                    ),
            );

        let mut drawer = div().flex().flex_col().bg(palette.sidebar_bg.gpui());
        if detached {
            drawer = drawer
                .w(px(210.0))
                .h_full()
                .border_r_1()
                .border_color(palette.border.gpui())
                .flex_shrink_0();
        } else {
            drawer = drawer.w_full();
            if self.layout.branches_drawer_open {
                // Top drag handle to resize the Branches drawer vertically
                drawer = drawer.child(
                    div()
                        .id("branches-drawer-resize-handle")
                        .w_full()
                        .h(px(3.0))
                        .bg(palette.sidebar_bg.gpui())
                        .border_t_1()
                        .border_color(palette.border.gpui())
                        .hover(|s| s.bg(palette.active_border.gpui()))
                        .cursor_row_resize()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                this.active_drag =
                                    Some((DragTarget::BranchesDrawerHeight, ev.position));
                                cx.notify();
                            }),
                        ),
                );
            }
        }

        drawer = drawer.child(header);

        if detached || self.layout.branches_drawer_open {
            let rows_arc = self.sidebar.branch_cache.rows(
                self.sidebar.branches_rev,
                self.sidebar.collapsed_branch_folders_rev,
                &self.branches,
                &query,
                self.sidebar.branches_favorites_only,
                self.sidebar.branches_show_tags,
                self.sidebar.branches_group_by_slash,
                &self.sidebar.collapsed_branch_folders,
                active_lang,
            );
            let scroll_list = if rows_arc.is_empty() {
                div()
                    .id(if detached {
                        "branches-scroll-detached"
                    } else {
                        "branches-scroll-docked"
                    })
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(6.0))
                    .py(px(8.0))
                    .text_xs()
                    .text_color(palette.subtle.gpui())
                    .child(if self.branches.is_empty() {
                        if active_lang == Locale::Tr {
                            "Henüz branch veya etiket yok (ilk commit bekleniyor)."
                        } else {
                            "No branches or tags yet (awaiting initial commit)."
                        }
                    } else {
                        strings.no_matches
                    })
                    .into_any_element()
            } else {
                let row_count = rows_arc.len();
                let list_state = if detached {
                    &self.sidebar.branches_detached_list_state
                } else {
                    &self.sidebar.branches_docked_list_state
                };
                let branches_list = build_virtual_list(
                    if detached {
                        "branches-vlist-detached"
                    } else {
                        "branches-vlist-docked"
                    },
                    row_count,
                    list_state,
                    cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                        let mut items = Vec::with_capacity(range.len());
                        for row_idx in range {
                            let Some(row) = rows_arc.get(row_idx) else {
                                continue;
                            };
                            items.push(this.render_branch_drawer_row(row_idx, row, detached, cx));
                        }
                        items
                    }),
                );
                div()
                    .id(if detached {
                        "branches-scroll-detached"
                    } else {
                        "branches-scroll-docked"
                    })
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(self.wrap_virtual_list_scrollbar(
                        if detached {
                            "branches-scrollbar-detached"
                        } else {
                            "branches-scrollbar-docked"
                        },
                        list_state,
                        branches_list,
                        23.0,
                        cx,
                    ))
                    .into_any_element()
            };

            let is_tr = active_locale() == Locale::Tr;
            let fav_only = self.sidebar.branches_favorites_only;
            let show_tags = self.sidebar.branches_show_tags;
            let group_slash = self.sidebar.branches_group_by_slash;
            let click_filters = self.sidebar.branches_click_filters_log;
            let filter_toggles = div()
                .flex()
                .items_center()
                .gap(px(3.0))
                .child(
                    div()
                        .id(if detached {
                            "br-tog-fav-det"
                        } else {
                            "br-tog-fav"
                        })
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(if fav_only {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if fav_only {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_size(px(10.0))
                        .text_color(if fav_only {
                            palette.warning.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar.branches_favorites_only =
                                    !this.sidebar.branches_favorites_only;
                                this.persist_branch_view_preferences();
                                cx.notify();
                            }),
                        )
                        .child("★"),
                )
                .child(
                    div()
                        .id(if detached {
                            "br-tog-tags-det"
                        } else {
                            "br-tog-tags"
                        })
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(if show_tags {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if show_tags {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_size(px(10.0))
                        .text_color(if show_tags {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar.branches_show_tags = !this.sidebar.branches_show_tags;
                                this.persist_branch_view_preferences();
                                cx.notify();
                            }),
                        )
                        .child(if is_tr { "Etiket" } else { "Tags" }),
                )
                .child(
                    div()
                        .id(if detached {
                            "br-tog-grp-det"
                        } else {
                            "br-tog-grp"
                        })
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(if group_slash {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if group_slash {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_size(px(10.0))
                        .font_family(crate::theme::active_code_font())
                        .text_color(if group_slash {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar.branches_group_by_slash =
                                    !this.sidebar.branches_group_by_slash;
                                this.persist_branch_view_preferences();
                                cx.notify();
                            }),
                        )
                        .child("/"),
                )
                .child(
                    div()
                        .id(if detached {
                            "br-tog-click-det"
                        } else {
                            "br-tog-click"
                        })
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(if click_filters {
                            palette.select_soft.gpui()
                        } else {
                            palette.card.gpui()
                        })
                        .border_1()
                        .border_color(if click_filters {
                            palette.active_border.gpui()
                        } else {
                            palette.border.gpui()
                        })
                        .text_size(px(10.0))
                        .text_color(if click_filters {
                            palette.primary.gpui()
                        } else {
                            palette.muted.gpui()
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar.branches_click_filters_log =
                                    !this.sidebar.branches_click_filters_log;
                                this.persist_branch_view_preferences();
                                cx.notify();
                            }),
                        )
                        .child(if click_filters {
                            if is_tr { "Tık: Log" } else { "Click: Log" }
                        } else if is_tr {
                            "Tık: Geç"
                        } else {
                            "Click: Switch"
                        }),
                );

            let mut body = div()
                .w_full()
                .p(px(5.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .overflow_hidden()
                .child(self.sidebar.branch_filter_input.clone())
                .child(filter_toggles)
                .child(scroll_list);

            if detached {
                body = body.flex_1().min_h_0();
            } else {
                body = body
                    .h(px(self.layout.branches_drawer_height))
                    .flex_shrink_0();
            }

            drawer = drawer.child(body);
        }

        drawer
    }

    #[allow(clippy::too_many_lines)]
    fn render_branch_drawer_row(
        &self,
        row_idx: usize,
        row: &BranchDrawerRow,
        detached: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let palette = active_palette();
        let id_prefix: &'static str = if detached { "br-det" } else { "br-doc" };
        match row {
            BranchDrawerRow::SectionHeader { title, count } => div()
                .w_full()
                .h(px(22.0))
                .px(px(4.0))
                .flex()
                .items_end()
                .pb(px(2.0))
                .text_size(px(10.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(palette.subtle.gpui())
                .child(format!("{title} ({count})"))
                .into_any_element(),
            BranchDrawerRow::FolderHeader {
                folder,
                count,
                collapsed,
            } => {
                let folder_key = folder.clone();
                let is_collapsed = *collapsed;
                div()
                    .w_full()
                    .h(px(22.0))
                    .pb(px(1.0))
                    .child(
                        div()
                            .id((id_prefix, row_idx * 2))
                            .w_full()
                            .h_full()
                            .px(px(6.0))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.sidebar.collapsed_branch_folders.remove(&folder_key) {
                                        this.sidebar
                                            .collapsed_branch_folders
                                            .insert(folder_key.clone());
                                    }
                                    this.sidebar.bump_collapsed_branch_folders_rev();
                                    cx.notify();
                                }),
                            )
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(render_ui_icon(
                                if is_collapsed {
                                    UiIcon::ChevronRight
                                } else {
                                    UiIcon::ChevronDown
                                },
                                10.0,
                                palette.muted.gpui(),
                            ))
                            .child(format!("{folder}/ ({count})")),
                    )
                    .into_any_element()
            }
            BranchDrawerRow::Branch {
                branch_idx,
                indented,
            } => {
                let Some(branch) = self.branches.get(*branch_idx) else {
                    return div().w_full().h(px(22.0)).into_any_element();
                };
                let branch_name = branch.name.clone();
                let branch_name_star = branch.name.clone();
                let (_, leaf) = branch.split_folder();
                let indent = if *indented { 12.0 } else { 5.0 };
                let is_head = branch.kind == RefKind::Head;
                let is_remote = branch.kind == RefKind::Remote;
                let is_tag = branch.kind == RefKind::Tag;
                let matching_local = if is_remote {
                    self.sidebar
                        .branch_cache
                        .lookup_local_for_remote(&branch.name)
                } else {
                    None
                };
                let hover_hint = {
                    let loc = active_locale();
                    match branch.kind {
                        RefKind::Head => {
                            if loc == Locale::Tr {
                                format!("Aktif yerel dal: {}", branch.name)
                            } else {
                                format!("Active local branch: {}", branch.name)
                            }
                        }
                        RefKind::Local => {
                            if loc == Locale::Tr {
                                format!("'{}' yerel dalına geçmek için tıklayın", branch.name)
                            } else {
                                format!("Click to switch to local branch '{}'", branch.name)
                            }
                        }
                        RefKind::Remote => match &matching_local {
                            Some((local, true)) => {
                                if loc == Locale::Tr {
                                    format!(
                                        "Uzak dal {} — zaten yerel '{}' dalındasınız",
                                        branch.name, local
                                    )
                                } else {
                                    format!(
                                        "Remote {} — already on local branch '{}'",
                                        branch.name, local
                                    )
                                }
                            }
                            Some((local, false)) => {
                                if loc == Locale::Tr {
                                    format!(
                                        "Uzak dal {} — yerel '{}' dalına geçmek için tıklayın",
                                        branch.name, local
                                    )
                                } else {
                                    format!(
                                        "Remote {} — click to switch to local '{}'",
                                        branch.name, local
                                    )
                                }
                            }
                            None => {
                                if loc == Locale::Tr {
                                    format!(
                                        "Uzak dal {} — yerel dal oluşturmak için sağ tıklayın",
                                        branch.name
                                    )
                                } else {
                                    format!(
                                        "Remote {} — right-click to create a local branch",
                                        branch.name
                                    )
                                }
                            }
                        },
                        RefKind::Tag => {
                            if loc == Locale::Tr {
                                format!("Etiket {} — commit'e gitmek için tıklayın", branch.name)
                            } else {
                                format!("Tag {} — click to jump to commit", branch.name)
                            }
                        }
                    }
                };
                let status_bar_hover = self.status_bar.clone();
                let sync_badge = if !is_remote && !is_tag {
                    let mut parts = Vec::new();
                    if branch.upstream_gone {
                        parts.push("[gone]".to_string());
                    }
                    if branch.ahead > 0 {
                        parts.push(format!("↑{}", branch.ahead));
                    }
                    if branch.behind > 0 {
                        parts.push(format!("↓{}", branch.behind));
                    }
                    if branch.worktree_path.is_some() && !is_head {
                        parts.push("WT".to_string());
                    }
                    (!parts.is_empty()).then(|| parts.join(" "))
                } else {
                    None
                };
                let matching_local_menu = matching_local.clone();
                let b_ahead = branch.ahead;
                let b_behind = branch.behind;
                let b_upstream = branch.upstream.clone();
                let b_gone = branch.upstream_gone;
                div()
                    .w_full()
                    .h(px(22.0))
                    .pb(px(1.0))
                    .child(
                        div()
                            .id((id_prefix, row_idx * 2))
                            .w_full()
                            .h_full()
                            .pl(px(indent))
                            .pr(px(5.0))
                            .rounded(px(4.0))
                            .bg(if is_head {
                                palette.select_soft.gpui()
                            } else {
                                gpui::rgba(0x0000_0000)
                            })
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.0))
                            .cursor_pointer()
                            .on_hover(move |hovered, _, cx| {
                                let hint = hovered.then(|| hover_hint.clone());
                                status_bar_hover.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.sidebar.branches_click_filters_log {
                                        this.center_tab = CenterTab::Log;
                                        this.execute_command(
                                            CommandId::SetHistoryScope(
                                                gitrust_core::HistoryScope::Ref(
                                                    branch_name.clone(),
                                                ),
                                            ),
                                            window,
                                            cx,
                                        );
                                    } else {
                                        this.checkout_branch(&branch_name, cx);
                                    }
                                }),
                            )
                            .on_mouse_down(MouseButton::Right, {
                                let bname = branch.name.clone();
                                let bkind = branch.kind;
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    let x: f32 = ev.position.x.into();
                                    let y: f32 = ev.position.y.into();
                                    let loc = active_locale();
                                    let mut items = Vec::new();
                                    let is_tr = loc == Locale::Tr;
                                    if bkind == RefKind::Tag {
                                        items.push(ContextMenuItem::action(
                                            CommandId::PushTag(bname.clone()),
                                            if is_tr {
                                                "Etiketi Remote'a Push Et..."
                                            } else {
                                                "Push Tag to Remote..."
                                            },
                                            None,
                                            false,
                                        ));
                                        items.push(ContextMenuItem::action(
                                            CommandId::DeleteTagConfirm(bname.clone()),
                                            if is_tr {
                                                "Etiketi Sil..."
                                            } else {
                                                "Delete Tag..."
                                            },
                                            None,
                                            true,
                                        ));
                                    } else {
                                        if bkind == RefKind::Local {
                                            items.push(ContextMenuItem::action(
                                                CommandId::CheckoutBranch(bname.clone()),
                                                if is_tr {
                                                    "Branch'e Geç (Checkout)"
                                                } else {
                                                    "Checkout Branch"
                                                },
                                                None,
                                                false,
                                            ));
                                            if b_behind > 0 && b_upstream.is_some() && !b_gone {
                                                items.push(ContextMenuItem::action(
                                                    CommandId::FastForwardBranchInPlace(
                                                        bname.clone(),
                                                    ),
                                                    if is_tr {
                                                        "Checkout Olmadan Fast-Forward Pull"
                                                    } else {
                                                        "Fast-Forward Pull (No Checkout)"
                                                    },
                                                    None,
                                                    false,
                                                ));
                                            }
                                            if b_ahead > 0 || b_upstream.is_none() {
                                                items.push(ContextMenuItem::action(
                                                    CommandId::PushBranchInPlace(bname.clone()),
                                                    if is_tr {
                                                        "Checkout Olmadan Push Et"
                                                    } else {
                                                        "Push Branch (No Checkout)"
                                                    },
                                                    None,
                                                    false,
                                                ));
                                            }
                                        } else if bkind == RefKind::Remote {
                                            match &matching_local_menu {
                                                Some((local, false)) => {
                                                    items.push(ContextMenuItem::action(
                                                        CommandId::CheckoutBranch(local.clone()),
                                                        if is_tr {
                                                            format!("Yerel '{local}' Dalına Geç")
                                                        } else {
                                                            format!("Switch to Local '{local}'")
                                                        },
                                                        None,
                                                        false,
                                                    ));
                                                }
                                                Some((_, true)) => {}
                                                None => {
                                                    items.push(ContextMenuItem::action(
                                                        CommandId::OpenCreateBranchFromRemote(
                                                            bname.clone(),
                                                        ),
                                                        if is_tr {
                                                            "Bu Uzak Daldan Yerel Dal Oluştur..."
                                                        } else {
                                                            "Create Local Branch from Remote..."
                                                        },
                                                        None,
                                                        false,
                                                    ));
                                                }
                                            }
                                        }
                                        if bkind == RefKind::Local || bkind == RefKind::Head {
                                            if let Some(ref up) = b_upstream {
                                                items.push(ContextMenuItem::action(
                                                    CommandId::SetBranchUpstream {
                                                        branch: bname.clone(),
                                                        upstream: None,
                                                    },
                                                    if is_tr {
                                                        format!(
                                                            "Upstream Bağlantısını Kaldır ({up})"
                                                        )
                                                    } else {
                                                        format!("Unset Upstream ({up})")
                                                    },
                                                    None,
                                                    false,
                                                ));
                                            }
                                            // Offer matching remote tracking branch as upstream target.
                                            let candidate_remote = this
                                                .branches
                                                .iter()
                                                .find(|r| {
                                                    r.kind == RefKind::Remote
                                                        && r.name
                                                            .split_once('/')
                                                            .is_some_and(|(_, tail)| tail == bname)
                                                })
                                                .map(|r| r.name.clone());
                                            if let Some(cand) = candidate_remote
                                                && b_upstream.as_deref() != Some(cand.as_str())
                                            {
                                                items.push(ContextMenuItem::action(
                                                    CommandId::SetBranchUpstream {
                                                        branch: bname.clone(),
                                                        upstream: Some(cand.clone()),
                                                    },
                                                    if is_tr {
                                                        format!("Upstream Ayarla → {cand}")
                                                    } else {
                                                        format!("Set Upstream → {cand}")
                                                    },
                                                    None,
                                                    false,
                                                ));
                                            }
                                        }
                                        if bkind != RefKind::Head {
                                            items.push(ContextMenuItem::action(
                                                CommandId::OpenMergeDialog(Some(bname.clone())),
                                                if is_tr {
                                                    "Aktif Branch'e Birleştir (Merge)..."
                                                } else {
                                                    "Merge into Current Branch..."
                                                },
                                                None,
                                                false,
                                            ));
                                            items.push(ContextMenuItem::action(
                                                CommandId::OpenStandardRebaseDialog(bname.clone()),
                                                if is_tr {
                                                    "Aktif Branch'i Bunun Üzerine Rebase Et..."
                                                } else {
                                                    "Rebase Current Branch onto Here..."
                                                },
                                                None,
                                                false,
                                            ));
                                            if bkind == RefKind::Local {
                                                items.push(ContextMenuItem::action(
                                                    CommandId::CheckoutAndRebaseOntoCurrent(
                                                        bname.clone(),
                                                    ),
                                                    if is_tr {
                                                        "Geç ve Aktif Branch Üzerine Rebase Et"
                                                    } else {
                                                        "Checkout & Rebase onto Current"
                                                    },
                                                    None,
                                                    false,
                                                ));
                                            }
                                            items.push(ContextMenuItem::action(
                                                CommandId::OpenInteractiveRebaseDialog(
                                                    bname.clone(),
                                                ),
                                                if is_tr {
                                                    "Üzerine İnteraktif Rebase..."
                                                } else {
                                                    "Interactive Rebase onto Here..."
                                                },
                                                None,
                                                false,
                                            ));
                                            items.push(ContextMenuItem::action(
                                                CommandId::OpenCompareTab {
                                                    left: bname.clone(),
                                                    right: "HEAD".to_string(),
                                                },
                                                if is_tr {
                                                    "HEAD ile Karşılaştır"
                                                } else {
                                                    "Compare with HEAD"
                                                },
                                                None,
                                                false,
                                            ));
                                        }
                                        if bkind == RefKind::Local || bkind == RefKind::Head {
                                            items.push(ContextMenuItem::action(
                                                CommandId::RenameBranch(Some(bname.clone())),
                                                if is_tr {
                                                    "Yeniden Adlandır"
                                                } else {
                                                    "Rename Branch"
                                                },
                                                Some("F2".to_string()),
                                                false,
                                            ));
                                        }
                                        if bkind == RefKind::Local {
                                            items.push(ContextMenuItem::Separator);
                                            items.push(ContextMenuItem::action(
                                                CommandId::DeleteBranchConfirm(bname.clone()),
                                                if is_tr {
                                                    "Branch'i Sil (-d)..."
                                                } else {
                                                    "Delete Branch (-d)..."
                                                },
                                                None,
                                                true,
                                            ));
                                            items.push(ContextMenuItem::action(
                                                CommandId::DeleteBranchForceConfirm(bname.clone()),
                                                if is_tr {
                                                    "Branch'i Zorla Sil (-D)..."
                                                } else {
                                                    "Force Delete Branch (-D)..."
                                                },
                                                None,
                                                true,
                                            ));
                                        } else if bkind == RefKind::Remote {
                                            items.push(ContextMenuItem::Separator);
                                            items.push(ContextMenuItem::action(
                                                CommandId::DeleteRemoteBranchConfirm(bname.clone()),
                                                if is_tr {
                                                    "Uzak Branch'i Sunucudan Sil..."
                                                } else {
                                                    "Delete Remote Branch..."
                                                },
                                                None,
                                                true,
                                            ));
                                        }
                                    }
                                    this.open_context_menu(x, y, items, cx);
                                })
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .font_family(crate::theme::active_code_font())
                                    .text_color(if is_head {
                                        palette.primary.gpui()
                                    } else if is_remote {
                                        palette.muted.gpui()
                                    } else {
                                        palette.text.gpui()
                                    })
                                    .truncate()
                                    .child(leaf.to_string()),
                            )
                            .when_some(sync_badge, |el, badge| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(10.0))
                                        .font_family(crate::theme::active_code_font())
                                        .text_color(palette.subtle.gpui())
                                        .child(badge),
                                )
                            })
                            .child(
                                div()
                                    .id((id_prefix, row_idx * 2 + 1))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(if branch.favorite {
                                        palette.warning.gpui()
                                    } else {
                                        palette.subtle.gpui()
                                    })
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_branch_favorite(&branch_name_star, cx);
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child(render_ui_icon(
                                        if branch.favorite {
                                            UiIcon::StarFilled
                                        } else {
                                            UiIcon::Star
                                        },
                                        11.0,
                                        if branch.favorite {
                                            palette.warning.gpui()
                                        } else {
                                            palette.subtle.gpui()
                                        },
                                    )),
                            ),
                    )
                    .into_any_element()
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn render_changes_panel(
        &mut self,
        is_dark: bool,
        _strings: &UiStrings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let locale = active_locale();
        let staging_mode = self.changes.staging_mode;
        let list_layout = self.changes.changes_layout;

        let mode_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .pb(px(4.0))
            .border_b_1()
            .border_color(palette.border.gpui())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        div()
                            .id("changes-mode-unified")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(if staging_mode == StagingMode::Unified {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(if staging_mode == StagingMode::Unified {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                    this.changes.staging_mode = StagingMode::Unified;
                                    cx.notify();
                                }),
                            )
                            .child(if locale == Locale::Tr {
                                "Birleşik"
                            } else {
                                "Unified"
                            }),
                    )
                    .child(
                        div()
                            .id("changes-mode-classic")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(if staging_mode == StagingMode::Classic {
                                palette.select_soft.gpui()
                            } else {
                                palette.card.gpui()
                            })
                            .border_1()
                            .border_color(if staging_mode == StagingMode::Classic {
                                palette.active_border.gpui()
                            } else {
                                palette.border.gpui()
                            })
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                    this.changes.staging_mode = StagingMode::Classic;
                                    cx.notify();
                                }),
                            )
                            .child(if locale == Locale::Tr {
                                "Klasik"
                            } else {
                                "Classic"
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .when(list_layout == ChangesListLayout::Tree, |el| {
                        let any_collapsed = match staging_mode {
                            StagingMode::Classic => self
                                .changes
                                .collapsed_change_dirs
                                .iter()
                                .any(|k| k.starts_with("staged:") || k.starts_with("unstaged:")),
                            StagingMode::Unified => self
                                .changes
                                .collapsed_change_dirs
                                .iter()
                                .any(|k| k.starts_with("unified:")),
                        };
                        el.child(
                            div()
                                .id("changes-expand-collapse-all")
                                .px(px(5.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.card.gpui())
                                .border_1()
                                .border_color(palette.border.gpui())
                                .text_size(px(10.0))
                                .text_color(palette.muted.gpui())
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                        if any_collapsed {
                                            match staging_mode {
                                                StagingMode::Classic => {
                                                    this.changes.collapsed_change_dirs.retain(
                                                        |k| {
                                                            !k.starts_with("staged:")
                                                                && !k.starts_with("unstaged:")
                                                        },
                                                    );
                                                }
                                                StagingMode::Unified => {
                                                    this.changes
                                                        .collapsed_change_dirs
                                                        .retain(|k| !k.starts_with("unified:"));
                                                }
                                            }
                                        } else {
                                            for entry in &this.changes.status_entries {
                                                let mut acc = String::new();
                                                let parts: Vec<&str> =
                                                    entry.path.split('/').collect();
                                                for seg in
                                                    parts.iter().take(parts.len().saturating_sub(1))
                                                {
                                                    if !acc.is_empty() {
                                                        acc.push('/');
                                                    }
                                                    acc.push_str(seg);
                                                    match staging_mode {
                                                        StagingMode::Classic => {
                                                            if entry.has_staged() {
                                                                this.changes
                                                                    .collapsed_change_dirs
                                                                    .insert(
                                                                        change_dir_collapse_key(
                                                                            &acc,
                                                                            Some(true),
                                                                        ),
                                                                    );
                                                            }
                                                            if entry.has_unstaged()
                                                                || entry.is_untracked
                                                            {
                                                                this.changes
                                                                    .collapsed_change_dirs
                                                                    .insert(
                                                                        change_dir_collapse_key(
                                                                            &acc,
                                                                            Some(false),
                                                                        ),
                                                                    );
                                                            }
                                                        }
                                                        StagingMode::Unified => {
                                                            this.changes
                                                                .collapsed_change_dirs
                                                                .insert(change_dir_collapse_key(
                                                                    &acc, None,
                                                                ));
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        this.changes.bump_collapsed_dirs_rev();
                                        cx.notify();
                                    }),
                                )
                                .child(if any_collapsed {
                                    if locale == Locale::Tr {
                                        "Aç"
                                    } else {
                                        "Expand"
                                    }
                                } else if locale == Locale::Tr {
                                    "Daralt"
                                } else {
                                    "Collapse"
                                }),
                        )
                    })
                    .child(
                        div()
                            .id("changes-layout-toggle")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                    this.changes.changes_layout = match this.changes.changes_layout
                                    {
                                        ChangesListLayout::Tree => ChangesListLayout::Flat,
                                        ChangesListLayout::Flat => ChangesListLayout::Tree,
                                    };
                                    cx.notify();
                                }),
                            )
                            .child(match list_layout {
                                ChangesListLayout::Tree => {
                                    if locale == Locale::Tr {
                                        "Ağaç"
                                    } else {
                                        "Tree"
                                    }
                                }
                                ChangesListLayout::Flat => {
                                    if locale == Locale::Tr {
                                        "Düz"
                                    } else {
                                        "Flat"
                                    }
                                }
                            }),
                    ),
            );

        let filter_query = self.changes.filter_input.read(cx).text().trim().to_lowercase();
        let filter_bar = (!self.changes.working_files.is_empty()).then(|| {
            let has_filter = !filter_query.is_empty();
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .py(px(4.0))
                .border_b_1()
                .border_color(palette.border.gpui())
                .child(div().flex_1().min_w_0().child(self.changes.filter_input.clone()))
                .when(has_filter, |el| {
                    el.child(
                        div()
                            .id("changes-filter-clear")
                            .px(px(5.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                    this.changes
                                        .filter_input
                                        .update(cx, |f, cx| f.set_text(String::new(), cx));
                                    cx.notify();
                                }),
                            )
                            .child(render_ui_icon(UiIcon::Close, 10.0, palette.muted.gpui())),
                    )
                })
        });

        let files_area = if self.changes.working_files.is_empty() {
            div()
                .id("changes-files-scroll")
                .flex_1()
                .min_h_0()
                .p(px(10.0))
                .text_xs()
                .text_color(palette.subtle.gpui())
                .child(if locale == Locale::Tr {
                    "Çalışma ağacı temiz — bekleyen değişiklik yok."
                } else {
                    "Working tree clean — no local changes."
                })
        } else {
            let base_rows_arc = self.changes.rows_cache.rows(
                self.changes.status_rev,
                self.changes.selection_rev,
                self.changes.collapsed_dirs_rev,
                staging_mode,
                list_layout,
                self.changes.classic_staged_open,
                self.changes.classic_unstaged_open,
                &self.changes.status_entries,
                &self.changes.unified_selection,
                &self.changes.collapsed_change_dirs,
            );
            let rows_arc = if filter_query.is_empty() {
                base_rows_arc
            } else {
                let mut filtered = Vec::new();
                for row in base_rows_arc.iter() {
                    if let ChangesRow::File {
                        entry_idx,
                        classic_section_staged,
                        ..
                    } = row
                        && let Some(entry) = self.changes.status_entries.get(*entry_idx)
                        && entry.path.to_lowercase().contains(&filter_query)
                    {
                        filtered.push(ChangesRow::File {
                            entry_idx: *entry_idx,
                            depth: 0,
                            classic_section_staged: *classic_section_staged,
                        });
                    }
                }
                Arc::new(filtered)
            };
            let row_count = rows_arc.len();
            if row_count == 0 && !filter_query.is_empty() {
                div()
                    .id("changes-files-scroll")
                    .flex_1()
                    .min_h_0()
                    .p(px(10.0))
                    .text_xs()
                    .text_color(palette.subtle.gpui())
                    .child(if locale == Locale::Tr {
                        "Filtreyle eşleşen dosya yok."
                    } else {
                        "No files match the filter."
                    })
            } else {
                let changes_vlist = build_virtual_list(
                    "changes-files-vlist",
                    row_count,
                    &self.changes.files_list_state,
                    cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                        let mut items = Vec::with_capacity(range.len());
                        for row_idx in range {
                            let Some(row) = rows_arc.get(row_idx) else {
                                continue;
                            };
                            items.push(this.render_changes_row(
                                row_idx,
                                row,
                                is_dark,
                                staging_mode,
                                locale,
                                cx,
                            ));
                        }
                        items
                    }),
                );
                div()
                    .id("changes-files-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(self.wrap_virtual_list_scrollbar(
                        "changes-files-scrollbar",
                        &self.changes.files_list_state,
                        changes_vlist,
                        24.0,
                        cx,
                    ))
            }
        };

        // Resizable isolated `CommitComposerView` entity
        let commit_box_h = self.layout.commit_box_height;
        self.commit_composer
            .update(cx, |composer, cx| composer.sync_body_height(commit_box_h, cx));

        let composer_splitter = div()
            .id("commit-box-resize-handle")
            .w_full()
            .h(px(4.0))
            .mt(px(3.0))
            .bg(palette.sidebar_bg.gpui())
            .border_t_1()
            .border_color(palette.border.gpui())
            .hover(|s| s.bg(palette.active_border.gpui()))
            .cursor_row_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.active_drag = Some((DragTarget::CommitBoxHeight, ev.position));
                    cx.notify();
                }),
            );

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(mode_bar)
            .when_some(filter_bar, ParentElement::child)
            .child(files_area)
            .child(composer_splitter)
            .child(self.commit_composer.clone())
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn render_changes_row(
        &self,
        row_uid: usize,
        row: &ChangesRow,
        is_dark: bool,
        staging_mode: StagingMode,
        locale: Locale,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let palette = active_palette();
        match row {
            ChangesRow::ClassicHeader {
                staged,
                count,
                open,
            } => {
                let is_staged = *staged;
                let is_open = *open;
                let item_count = *count;
                div()
                    .w_full()
                    .h(px(24.0))
                    .pb(px(2.0))
                    .child(
                        div()
                            .id(if is_staged {
                                "classic-staged-hdr"
                            } else {
                                "classic-unstaged-hdr"
                            })
                            .w_full()
                            .h_full()
                            .px(px(5.0))
                            .rounded(px(4.0))
                            .bg(palette.chrome.gpui())
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                    if is_staged {
                                        this.changes.classic_staged_open =
                                            !this.changes.classic_staged_open;
                                    } else {
                                        this.changes.classic_unstaged_open =
                                            !this.changes.classic_unstaged_open;
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if is_staged {
                                        palette.success.gpui()
                                    } else {
                                        palette.warning.gpui()
                                    })
                                    .child(format!(
                                        "{} {} ({})",
                                        if is_open { "▾" } else { "▸" },
                                        if is_staged {
                                            if locale == Locale::Tr {
                                                "Hazırlananlar (Staged)"
                                            } else {
                                                "Staged Changes"
                                            }
                                        } else if locale == Locale::Tr {
                                            "Değiştirilenler (Unstaged)"
                                        } else {
                                            "Unstaged Changes"
                                        },
                                        item_count
                                    )),
                            )
                            .when(item_count > 0, |el| {
                                el.child(
                                    div()
                                        .id(if is_staged {
                                            "classic-unstage-all-btn"
                                        } else {
                                            "classic-stage-all-btn"
                                        })
                                        .px(px(5.0))
                                        .py(px(0.5))
                                        .rounded(px(3.0))
                                        .bg(palette.card.gpui())
                                        .border_1()
                                        .border_color(palette.border.gpui())
                                        .text_size(px(10.0))
                                        .text_color(if is_staged {
                                            palette.muted.gpui()
                                        } else {
                                            palette.primary.gpui()
                                        })
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                                let cmd = if is_staged {
                                                    CommandId::UnstageAllStaged
                                                } else {
                                                    CommandId::StageAllUnstaged
                                                };
                                                this.execute_command(cmd, window, cx);
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child(if is_staged {
                                            if locale == Locale::Tr {
                                                "− Tümünü Kaldır"
                                            } else {
                                                "− Unstage All"
                                            }
                                        } else if locale == Locale::Tr {
                                            "+ Tümünü Stage Et"
                                        } else {
                                            "+ Stage All"
                                        }),
                                )
                            }),
                    )
                    .into_any_element()
            }
            ChangesRow::Directory {
                name,
                full_path,
                collapse_key,
                depth,
                check_state,
                collapsed,
                classic_section_staged,
            } => {
                let dir_path = full_path.clone();
                let dir_collapse_key = collapse_key.clone();
                let is_collapsed = *collapsed;
                let section_staged = *classic_section_staged;
                div()
                    .w_full()
                    .h(px(24.0))
                    .pb(px(2.0))
                    .child(
                        div()
                            .id(("status-dir-node", row_uid))
                            .w_full()
                            .h_full()
                            .pl(px(4.0 + (*depth as f32) * 10.0))
                            .pr(px(6.0))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.changes.collapsed_change_dirs.remove(&dir_collapse_key)
                                    {
                                        this.changes
                                            .collapsed_change_dirs
                                            .insert(dir_collapse_key.clone());
                                    }
                                    this.changes.bump_collapsed_dirs_rev();
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .id(("status-dir-chk", row_uid))
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .rounded(px(3.0))
                                    .border_1()
                                    .border_color(palette.border_strong.gpui())
                                    .bg(if *check_state == TriCheckState::Unchecked {
                                        palette.panel.gpui()
                                    } else {
                                        palette.select_soft.gpui()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .text_color(palette.primary.gpui())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_directory_check(
                                                &dir_path,
                                                section_staged,
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child(check_state.symbol()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.muted.gpui())
                                    .truncate()
                                    .child(format!(
                                        "{} {name}/",
                                        if is_collapsed { "▸" } else { "▾" }
                                    )),
                            ),
                    )
                    .into_any_element()
            }
            ChangesRow::File {
                entry_idx,
                depth,
                classic_section_staged,
            } => div()
                .w_full()
                .h(px(24.0))
                .pb(px(2.0))
                .child(self.render_change_file_row_for_section(
                    *entry_idx,
                    *depth,
                    is_dark,
                    staging_mode,
                    *classic_section_staged,
                    row_uid,
                    cx,
                ))
                .into_any_element(),
        }
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn render_change_file_row_for_section(
        &self,
        idx: usize,
        depth: usize,
        is_dark: bool,
        staging_mode: StagingMode,
        classic_section_staged: Option<bool>,
        row_uid: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let Some(file) = self.changes.working_files.get(idx) else {
            return div().id(("sidebar-change-empty", row_uid));
        };
        let icon = icon_for_path(&file.path);
        let icon_color = ColorToken::rgb(icon.hex_for_theme(is_dark)).gpui();
        let status_color = file.status.status_color(palette);
        let check_state = match (staging_mode, classic_section_staged) {
            (StagingMode::Unified, _) => {
                if self.changes.unified_selection.is_selected(&file.path) {
                    TriCheckState::Checked
                } else {
                    TriCheckState::Unchecked
                }
            }
            (StagingMode::Classic, Some(true)) => TriCheckState::Checked,
            (StagingMode::Classic, Some(false)) => TriCheckState::Unchecked,
            (StagingMode::Classic, None) => match (file.staged, file.unstaged) {
                (true, false) => TriCheckState::Checked,
                (true, true) => TriCheckState::Partial,
                (false, _) => TriCheckState::Unchecked,
            },
        };
        let selected = self.changes.selected_change_idx == idx
            && classic_section_staged.is_none_or(|s| s == self.viewing_staged_diff);
        let path_for_toggle = file.path.clone();
        let path_for_menu = file.path.clone();
        let is_staged_now = classic_section_staged.unwrap_or(file.staged);
        let has_ext = std::path::Path::new(&file.path).extension().is_some();

        let label = if depth > 0 {
            file.path
                .rsplit('/')
                .next()
                .unwrap_or(&file.path)
                .to_string()
        } else {
            file.path.clone()
        };

        div()
            .id(("sidebar-change-item", row_uid))
            .w_full()
            .h_full()
            .pl(px(5.0 + (depth as f32) * 10.0))
            .pr(px(5.0))
            .rounded(px(4.0))
            .bg(if selected {
                palette.select_soft.gpui()
            } else {
                gpui::rgba(0x0000_0000)
            })
            .hover(|s| s.bg(palette.hover.gpui()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(5.0))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_working_change_side(idx, classic_section_staged, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    let x: f32 = ev.position.x.into();
                    let y: f32 = ev.position.y.into();
                    let loc = active_locale();
                    let is_tr = loc == Locale::Tr;
                    let mut items = vec![
                        ContextMenuItem::action(
                            if is_staged_now {
                                CommandId::UnstageFile(path_for_menu.clone())
                            } else {
                                CommandId::StageFile(path_for_menu.clone())
                            },
                            if is_staged_now {
                                if is_tr { "Unstage Et" } else { "Unstage File" }
                            } else if is_tr {
                                "Stage Et"
                            } else {
                                "Stage File"
                            },
                            None,
                            false,
                        ),
                        ContextMenuItem::action(
                            CommandId::CommitOnlyFile(path_for_menu.clone()),
                            if is_tr {
                                "Sadece Bu Dosyayı Commit Et"
                            } else {
                                "Commit Only This File"
                            },
                            None,
                            false,
                        ),
                        ContextMenuItem::action(
                            CommandId::DiscardFileConfirm(path_for_menu.clone()),
                            if is_tr {
                                "Değişiklikleri Geri Al (Discard)..."
                            } else {
                                "Discard Changes..."
                            },
                            None,
                            true,
                        ),
                        ContextMenuItem::Separator,
                        ContextMenuItem::action(
                            CommandId::AddFileToGitignore {
                                path: path_for_menu.clone(),
                                by_extension: false,
                            },
                            if is_tr {
                                ".gitignore'a Ekle (Dosya)"
                            } else {
                                "Add File to .gitignore"
                            },
                            None,
                            false,
                        ),
                    ];
                    if has_ext {
                        items.push(ContextMenuItem::action(
                            CommandId::AddFileToGitignore {
                                path: path_for_menu.clone(),
                                by_extension: true,
                            },
                            if is_tr {
                                ".gitignore'a Ekle (Uzantı *.ext)"
                            } else {
                                "Add Extension (*.ext) to .gitignore"
                            },
                            None,
                            false,
                        ));
                    }
                    items.extend([
                        ContextMenuItem::Separator,
                        ContextMenuItem::action(
                            CommandId::ViewFileHistory(path_for_menu.clone()),
                            if is_tr {
                                "Dosya Geçmişini Gör"
                            } else {
                                "View File History"
                            },
                            None,
                            false,
                        ),
                        ContextMenuItem::action(
                            CommandId::ViewFileBlame(path_for_menu.clone()),
                            "Git Blame",
                            None,
                            false,
                        ),
                        ContextMenuItem::action(
                            CommandId::OpenFileInEditor(path_for_menu.clone()),
                            if is_tr {
                                "Dosyayı Editörde Aç"
                            } else {
                                "Open in External Editor"
                            },
                            None,
                            false,
                        ),
                        ContextMenuItem::action(
                            CommandId::RevealFileInExplorer(path_for_menu.clone()),
                            if is_tr {
                                "Klasörde Göster"
                            } else {
                                "Reveal in File Manager"
                            },
                            None,
                            false,
                        ),
                        ContextMenuItem::action(
                            CommandId::CopyFilePath(path_for_menu.clone()),
                            if is_tr {
                                "Dosya Yolunu Kopyala"
                            } else {
                                "Copy File Path"
                            },
                            None,
                            false,
                        ),
                    ]);
                    this.open_context_menu(x, y, items, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .id(("change-chk", row_uid))
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(palette.border_strong.gpui())
                            .bg(if check_state == TriCheckState::Unchecked {
                                palette.panel.gpui()
                            } else {
                                palette.select_soft.gpui()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(palette.primary.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                    match classic_section_staged {
                                        Some(true) => this.execute_command(
                                            CommandId::UnstageFile(path_for_toggle.clone()),
                                            window,
                                            cx,
                                        ),
                                        Some(false) => this.execute_command(
                                            CommandId::StageFile(path_for_toggle.clone()),
                                            window,
                                            cx,
                                        ),
                                        None => this.toggle_file_check(&path_for_toggle, cx),
                                    }
                                    cx.stop_propagation();
                                }),
                            )
                            .child(check_state.symbol()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(crate::theme::active_code_font())
                            .text_color(icon_color)
                            .child(icon.badge),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .truncate()
                            .child(label),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .font_family(crate::theme::active_code_font())
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(status_color)
                    .child(file.status.badge()),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use gitrust_core::{FileStatusKind, Locale, StagingMode, StatusEntry, UnifiedSelection};

    use super::{
        BranchDrawerCache, BranchDrawerRow, ChangesRow, ChangesRowsCache, change_dir_collapse_key,
    };
    use crate::workspace::model::{BranchEntry, ChangesListLayout, RefKind};

    fn make_branch(name: &str, kind: RefKind, favorite: bool) -> BranchEntry {
        BranchEntry {
            name: name.to_string(),
            kind,
            favorite,
            ahead: 0,
            behind: 0,
            upstream: None,
            upstream_gone: false,
            worktree_path: None,
        }
    }

    fn make_status(
        path: &str,
        index_status: Option<FileStatusKind>,
        worktree_status: Option<FileStatusKind>,
        is_untracked: bool,
    ) -> StatusEntry {
        StatusEntry {
            path: path.to_string(),
            orig_path: None,
            index_status,
            worktree_status,
            is_untracked,
            is_conflicted: false,
        }
    }

    #[test]
    fn collapse_keys_separate_staged_unstaged_and_unified_sections() {
        let staged = change_dir_collapse_key("src/ui", Some(true));
        let unstaged = change_dir_collapse_key("src/ui", Some(false));
        let unified = change_dir_collapse_key("src/ui", None);
        assert_ne!(staged, unstaged);
        assert_ne!(staged, unified);
        assert_ne!(unstaged, unified);
    }

    #[test]
    fn branch_drawer_cache_reuses_rows_and_local_map_until_invalidated() {
        let branches = vec![
            make_branch("main", RefKind::Head, true),
            make_branch("feat/login", RefKind::Local, false),
            make_branch("origin/main", RefKind::Remote, false),
            make_branch("origin/feat/login", RefKind::Remote, false),
            make_branch("origin/only-remote", RefKind::Remote, false),
            make_branch("v1.0.0", RefKind::Tag, false),
        ];
        let collapsed = BTreeSet::new();
        let mut cache = BranchDrawerCache::default();

        let r1 = cache.rows(1, 0, &branches, "", false, true, true, &collapsed, Locale::En);
        let r2 = cache.rows(1, 0, &branches, "", false, true, true, &collapsed, Locale::En);
        assert!(Arc::ptr_eq(&r1, &r2));
        assert_eq!(cache.rebuild_count, 1);
        assert_eq!(cache.local_map_rebuild_count, 1);

        // O(1) remote -> local lookup distinguishes HEAD, Local, and unmatched remotes.
        assert_eq!(
            cache.lookup_local_for_remote("origin/main"),
            Some(("main".to_string(), true))
        );
        assert_eq!(
            cache.lookup_local_for_remote("origin/feat/login"),
            Some(("feat/login".to_string(), false))
        );
        assert_eq!(cache.lookup_local_for_remote("origin/only-remote"), None);
        assert_eq!(cache.lookup_local_for_remote("no-slash"), None);

        // Changing query rebuilds rows but reuses the local branch map!
        let r3 = cache.rows(
            1,
            0,
            &branches,
            "login",
            false,
            true,
            true,
            &collapsed,
            Locale::En,
        );
        assert!(!Arc::ptr_eq(&r1, &r3));
        assert_eq!(cache.rebuild_count, 2);
        assert_eq!(cache.local_map_rebuild_count, 1);

        // Bumping branches_rev rebuilds both rows and local map.
        let _r4 = cache.rows(
            2,
            0,
            &branches,
            "login",
            false,
            true,
            true,
            &collapsed,
            Locale::En,
        );
        assert_eq!(cache.rebuild_count, 3);
        assert_eq!(cache.local_map_rebuild_count, 2);
    }

    #[test]
    fn branch_drawer_cache_filters_turkish_and_respects_toggles_and_folder_collapse() {
        let branches = vec![
            make_branch("feat/işlem", RefKind::Local, true),
            make_branch("feat/other", RefKind::Local, false),
            make_branch("v0.5.0", RefKind::Tag, false),
        ];
        let mut collapsed = BTreeSet::new();
        let mut cache = BranchDrawerCache::default();

        // Turkish dotted 'İ' matches lowercase 'i' via PreparedQuery.
        let tr_rows = cache.rows(
            1,
            0,
            &branches,
            "İŞLEM",
            false,
            false,
            true,
            &collapsed,
            Locale::Tr,
        );
        assert!(tr_rows.iter().any(|r| matches!(
            r,
            BranchDrawerRow::Branch {
                branch_idx: 0,
                indented: true
            }
        )));
        assert!(!tr_rows.iter().any(|r| matches!(
            r,
            BranchDrawerRow::Branch { branch_idx: 2, .. }
        )));

        // Collapsing `feat` folder hides indented branch rows under that folder.
        collapsed.insert("feat".to_string());
        let collapsed_rows = cache.rows(
            1,
            1,
            &branches,
            "",
            false,
            false,
            true,
            &collapsed,
            Locale::En,
        );
        assert!(collapsed_rows.iter().any(|r| matches!(
            r,
            BranchDrawerRow::FolderHeader {
                folder,
                collapsed: true,
                ..
            } if folder == "feat"
        )));
        assert!(!collapsed_rows.iter().any(|r| matches!(
            r,
            BranchDrawerRow::Branch { indented: true, .. }
        )));
    }

    #[test]
    fn changes_rows_cache_reuses_and_invalidates_across_unified_classic_and_collapse() {
        let entries = vec![
            make_status(
                "src/ui/sidebar.rs",
                Some(FileStatusKind::Modified),
                Some(FileStatusKind::Modified),
                false,
            ),
            make_status("src/ui/diff.rs", None, None, true),
        ];
        let mut sel = UnifiedSelection::select_all_from(&entries);
        let mut collapsed = BTreeSet::new();
        let mut cache = ChangesRowsCache::default();

        let u1 = cache.rows(
            1,
            1,
            0,
            StagingMode::Unified,
            ChangesListLayout::Tree,
            true,
            true,
            &entries,
            &sel,
            &collapsed,
        );
        let u2 = cache.rows(
            1,
            1,
            0,
            StagingMode::Unified,
            ChangesListLayout::Tree,
            true,
            true,
            &entries,
            &sel,
            &collapsed,
        );
        assert!(Arc::ptr_eq(&u1, &u2));
        assert_eq!(cache.rebuild_count, 1);

        // Collapsing `src/ui` hides its child file rows.
        collapsed.insert(change_dir_collapse_key("src/ui", None));
        let u3 = cache.rows(
            1,
            1,
            1,
            StagingMode::Unified,
            ChangesListLayout::Tree,
            true,
            true,
            &entries,
            &sel,
            &collapsed,
        );
        assert_eq!(cache.rebuild_count, 2);
        assert!(u3.iter().all(|r| !matches!(r, ChangesRow::File { .. })));

        // Switching to Classic mode emits Staged + Unstaged headers independently of unified collapse key.
        sel.toggle_file("src/ui/diff.rs");
        let c1 = cache.rows(
            1,
            2,
            1,
            StagingMode::Classic,
            ChangesListLayout::Tree,
            true,
            true,
            &entries,
            &sel,
            &collapsed,
        );
        assert_eq!(cache.rebuild_count, 3);
        assert!(c1.iter().any(|r| matches!(
            r,
            ChangesRow::ClassicHeader {
                staged: true,
                count: 1,
                open: true
            }
        )));
        assert!(c1.iter().any(|r| matches!(
            r,
            ChangesRow::ClassicHeader {
                staged: false,
                count: 2,
                open: true
            }
        )));
    }
}
