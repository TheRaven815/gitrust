//! Overlay, quick-picker, modal focus-trap, keyboard handler, notice log, shortcuts, about, and
//! cascading context-menu rendering for `CockpitWorkspace`.

#[cfg(feature = "gui")]
use gpui::{
    App, Context, Entity, FocusHandle, Focusable as _, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use gitrust_core::{Locale, active_locale};

#[cfg(feature = "gui")]
use crate::components::overlays::{
    ActiveOverlay, BranchDialogMode, CommandId, ConfirmSeverity, ContextMenuBounds,
    ContextMenuItem, PickerRow, QuickPickerKind, build_branch_picker_rows_with_remotes,
    build_command_palette_items, build_repo_picker_rows, compute_context_menu_bounds,
    estimate_context_menu_item_offset_y,
};
#[cfg(feature = "gui")]
use crate::components::virtual_list::{
    SCROLLBAR_MIN_THUMB_PX, SCROLLBAR_TRACK_PAD_Y, scroll_top_for_thumb_drag,
    set_scroll_top_for_handle, vertical_scrollbar_metrics_for_handle,
};
#[cfg(feature = "gui")]
use crate::strings::UiStrings;
#[cfg(feature = "gui")]
use crate::text_field::TextField;
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::model::InspectorDock;
#[cfg(feature = "gui")]
use crate::workspace::{CockpitWorkspace, DragTarget};

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    pub(super) fn picker_rows_for(&self, kind: QuickPickerKind) -> Vec<PickerRow> {
        let locale = active_locale();
        match kind {
            QuickPickerKind::CommandPalette => {
                let mut items = build_command_palette_items(locale);
                if !self.can_publish_to_github() {
                    items.retain(|row| !matches!(row.id, CommandId::OpenPublishGitHubDialog));
                }
                items
            }
            QuickPickerKind::RepoPicker => {
                let recent = self.prefs_store.snapshot().recent_repos;
                build_repo_picker_rows(&self.repos, &recent, self.active_repo_idx)
            }
            QuickPickerKind::BranchPicker => {
                let remotes = self.configured_remote_names_longest_first();
                build_branch_picker_rows_with_remotes(&self.branches, &remotes, locale)
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn overlay_input_focus_handles(
        &self,
        overlay: &ActiveOverlay,
        cx: &App,
    ) -> Vec<FocusHandle> {
        let fh = |input: &Entity<TextField>| input.focus_handle(cx);
        match overlay {
            ActiveOverlay::QuickPicker { .. } => {
                vec![self.quick_picker.read(cx).input_focus_handle(cx)]
            }
            ActiveOverlay::ProjectEntryDialog { name_input, .. }
            | ActiveOverlay::GroupDialog { name_input, .. }
            | ActiveOverlay::ShelveFilesDialog { name_input, .. } => vec![fh(name_input)],
            ActiveOverlay::RepoDialog {
                primary_input,
                secondary_input,
                ..
            } => {
                vec![fh(primary_input), fh(secondary_input)]
            }
            ActiveOverlay::BranchDialog {
                mode,
                primary_input,
                secondary_input,
            } => match mode {
                BranchDialogMode::DirtyCheckout { .. } => Vec::new(),
                BranchDialogMode::CreateTag { .. } => vec![fh(primary_input), fh(secondary_input)],
                BranchDialogMode::CreateBranch { .. } | BranchDialogMode::RenameBranch { .. } => {
                    vec![fh(primary_input)]
                }
            },
            ActiveOverlay::GitHubAuthDialog {
                host_input,
                label_input,
                token_input,
                ..
            } => {
                vec![fh(host_input), fh(label_input), fh(token_input)]
            }
            ActiveOverlay::CloneFromGitHubDialog {
                destination_input, ..
            } => {
                vec![fh(&self.github_repo_search_input), fh(destination_input)]
            }
            ActiveOverlay::PublishGitHubDialog {
                name_input,
                description_input,
                remote_input,
                ..
            } => vec![fh(name_input), fh(description_input), fh(remote_input)],
            ActiveOverlay::CreatePrDialog {
                title_input,
                base_input,
                head_input,
                body_input,
                ..
            } => vec![
                fh(title_input),
                fh(base_input),
                fh(head_input),
                fh(body_input),
            ],
            ActiveOverlay::CreateWorktreeDialog {
                path_input,
                branch_input,
                base_input,
                ..
            } => vec![fh(path_input), fh(branch_input), fh(base_input)],
            ActiveOverlay::MergeDialog { message_input, .. }
            | ActiveOverlay::SaveStashDialog { message_input, .. }
            | ActiveOverlay::ExtractCommitFileDialog { message_input, .. } => {
                vec![fh(message_input)]
            }
            ActiveOverlay::InteractiveRebaseDialog {
                editing_msg_idx,
                message_input,
                ..
            } => {
                if editing_msg_idx.is_some() {
                    vec![fh(message_input)]
                } else {
                    Vec::new()
                }
            }
            ActiveOverlay::StashBranchDialog { branch_input, .. } => vec![fh(branch_input)],
            ActiveOverlay::RemoteDialog {
                name_input,
                fetch_url_input,
                push_url_input,
                ..
            } => vec![fh(name_input), fh(fetch_url_input), fh(push_url_input)],
            ActiveOverlay::RemoveWorktreeDialog { .. }
            | ActiveOverlay::ContainerImportDialog { .. }
            | ActiveOverlay::ContextMenu(_)
            | ActiveOverlay::ConfirmDialog(_)
            | ActiveOverlay::DiscardChangesDialog { .. }
            | ActiveOverlay::PullStrategyDialog { .. }
            | ActiveOverlay::SmartPushDialog { .. }
            | ActiveOverlay::PushTagDialog { .. }
            | ActiveOverlay::CiChecksDialog { .. }
            | ActiveOverlay::ForkSyncConflictDialog { .. }
            | ActiveOverlay::NestedReposConfirmDialog { .. }
            | ActiveOverlay::BatchFetchDialog { .. }
            | ActiveOverlay::WorktreeSyncDialog { .. }
            | ActiveOverlay::RebaseDialog { .. }
            | ActiveOverlay::CherryPickDialog { .. }
            | ActiveOverlay::ResetDialog { .. }
            | ActiveOverlay::UnsavedChangesDialog { .. }
            | ActiveOverlay::CommitReviewDialog { .. }
            | ActiveOverlay::ShortcutsDialog
            | ActiveOverlay::AboutDialog
            | ActiveOverlay::AppUpdateDialog
            | ActiveOverlay::NoticeLogDialog { .. } => Vec::new(),
        }
    }

    pub(super) fn sync_modal_focus_trap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(overlay) = self.overlay.as_ref() {
            let input_handles = self.overlay_input_focus_handles(overlay, cx);
            let inside_modal = self.modal_focus_handle.is_focused(window)
                || input_handles.iter().any(|h| h.is_focused(window));
            if !inside_modal {
                self.modal_focus_handle.focus(window, cx);
            }
            if self.focus_order.ring_visible {
                self.focus_order.clear_ring();
            }
            self.modal_focus_trapped = true;
        } else if self.modal_focus_trapped {
            self.modal_focus_trapped = false;
            self.focus_handle.focus(window, cx);
        }
    }

    pub(super) fn confirm_discard_changes_dialog(
        &mut self,
        entries: Vec<gitrust_core::StatusEntry>,
        include_untracked: bool,
        cx: &mut Context<Self>,
    ) {
        let is_tr = active_locale() == Locale::Tr;
        if let Some(repo) = self.active_real_repo_path() {
            let to_discard: Vec<_> = entries
                .into_iter()
                .filter(|e| !e.is_untracked || include_untracked)
                .collect();
            let count = to_discard.len();
            if count == 0 {
                return;
            }
            let msg = if is_tr {
                format!("{count} dosyadaki değişiklikler geri alındı")
            } else {
                format!("Discarded changes in {count} file(s)")
            };
            self.spawn_repo_write(
                "Discarding changes...",
                move || gitrust_core::discard_paths(&repo, &to_discard, include_untracked),
                move |ws, res, cx| {
                    ws.report_core_result(res, Some(msg), cx);
                    ws.refresh_active_repo(cx);
                },
                cx,
            );
        }
    }

    pub(super) fn handle_modal_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(overlay) = self.overlay.as_ref() else {
            return;
        };

        match event.keystroke.key.as_str() {
            "escape" => {
                self.clear_overlay();
                self.focus_handle.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
            }
            "tab" => {
                let handles = self.overlay_input_focus_handles(overlay, cx);
                if handles.len() > 1 {
                    let cur = handles.iter().position(|h| h.is_focused(window));
                    let next = if event.keystroke.modifiers.shift {
                        match cur {
                            Some(idx) => (idx + handles.len() - 1) % handles.len(),
                            None => handles.len() - 1,
                        }
                    } else {
                        match cur {
                            Some(idx) => (idx + 1) % handles.len(),
                            None => 0,
                        }
                    };
                    handles[next].focus(window, cx);
                }
                cx.stop_propagation();
            }
            "f2" => {
                cx.stop_propagation();
            }
            "enter" if self.modal_focus_handle.is_focused(window) => {
                match self.overlay.clone() {
                    Some(ActiveOverlay::ConfirmDialog(spec)) => {
                        self.clear_overlay();
                        self.focus_handle.focus(window, cx);
                        self.execute_command(spec.on_confirm, window, cx);
                        cx.notify();
                    }
                    Some(ActiveOverlay::DiscardChangesDialog {
                        entries,
                        include_untracked,
                        ..
                    }) => {
                        let has_effective =
                            entries.iter().any(|e| !e.is_untracked || include_untracked);
                        if has_effective {
                            self.clear_overlay();
                            self.focus_handle.focus(window, cx);
                            self.confirm_discard_changes_dialog(entries, include_untracked, cx);
                            cx.notify();
                        }
                    }
                    Some(
                        ActiveOverlay::AboutDialog
                        | ActiveOverlay::ShortcutsDialog
                        | ActiveOverlay::NoticeLogDialog { .. }
                        | ActiveOverlay::CiChecksDialog { .. },
                    ) => {
                        self.clear_overlay();
                        self.focus_handle.focus(window, cx);
                        cx.notify();
                    }
                    _ => {}
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    pub(super) fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((target, last_pos)) = self.active_drag else {
            return;
        };
        let dx: f32 = (event.position.x - last_pos.x).into();
        let dy: f32 = (event.position.y - last_pos.y).into();

        match target {
            DragTarget::SidebarWidth => {
                self.layout
                    .set_sidebar_width(self.layout.sidebar_width + dx);
            }
            DragTarget::BranchesDrawerHeight => {
                self.layout
                    .set_branches_drawer_height(self.layout.branches_drawer_height - dy);
            }
            DragTarget::InspectorSize => match self.layout.inspector_dock {
                InspectorDock::Right => {
                    self.layout
                        .set_inspector_width(self.layout.inspector_width - dx);
                }
                InspectorDock::Bottom => {
                    self.layout
                        .set_inspector_height(self.layout.inspector_height - dy);
                }
                InspectorDock::Hidden => {}
            },
            DragTarget::CommitBoxHeight => {
                self.layout
                    .set_commit_box_height(self.layout.commit_box_height - dy);
            }
            DragTarget::ProjectTreeWidth => {
                self.project_tree_width = (self.project_tree_width + dx).clamp(155.0, 520.0);
            }
            DragTarget::MarkdownSplit => {
                let width = (f32::from(window.viewport_size().width)
                    - self.project_tree_width
                    - self.layout.sidebar_width)
                    .max(300.0);
                self.editor.split_ratio = (self.editor.split_ratio + dx / width).clamp(0.2, 0.8);
            }
            DragTarget::VirtualScrollbar => {
                if event.pressed_button != Some(MouseButton::Left) {
                    self.active_drag = None;
                    self.active_scrollbar_drag = None;
                    cx.notify();
                    return;
                }
                if let Some(ref drag) = self.active_scrollbar_drag
                    && let Some((track_top, thumb)) = vertical_scrollbar_metrics_for_handle(
                        &drag.scroll_handle,
                        SCROLLBAR_TRACK_PAD_Y,
                        SCROLLBAR_MIN_THUMB_PX,
                    )
                {
                    let next_top = scroll_top_for_thumb_drag(
                        f32::from(event.position.y),
                        track_top,
                        drag.grab_offset,
                        thumb,
                    );
                    set_scroll_top_for_handle(&drag.scroll_handle, next_top);
                }
            }
            DragTarget::DiffOverviewRuler => {
                if event.pressed_button != Some(MouseButton::Left) {
                    self.active_drag = None;
                    cx.notify();
                    return;
                }
                if let Some((track_top, thumb)) = self.diff_list_state.vertical_scrollbar_metrics(
                    crate::workspace::diff_view::RULER_TRACK_PAD_Y,
                    crate::workspace::diff_view::RULER_MIN_THUMB_PX,
                ) {
                    let next_top = crate::components::virtual_list::scroll_top_for_thumb_drag(
                        f32::from(event.position.y),
                        track_top,
                        self.diff_ruler_grab_offset,
                        thumb,
                    );
                    self.diff_list_state.set_scroll_top(next_top);
                }
            }
        }
        self.active_drag = Some((target, event.position));
        cx.notify();
    }

    pub(super) fn handle_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((target, _)) = self.active_drag.take() {
            if target == DragTarget::VirtualScrollbar {
                self.active_scrollbar_drag = None;
            }
            if !matches!(
                target,
                DragTarget::ProjectTreeWidth
                    | DragTarget::MarkdownSplit
                    | DragTarget::VirtualScrollbar
                    | DragTarget::DiffOverviewRuler
            ) {
                self.persist_layout_preferences();
            }
            cx.notify();
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn render_active_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let overlay = self.overlay.as_ref()?;
        let palette = active_palette();
        let strings = UiStrings::for_locale(active_locale());

        match overlay {
            ActiveOverlay::QuickPicker { .. } => Some(self.quick_picker.clone().into_any_element()),
            ActiveOverlay::ContextMenu(menu) => {
                let viewport_w: f32 = window.bounds().size.width.into();
                let viewport_h: f32 = window.bounds().size.height.into();
                let bounds = compute_context_menu_bounds(
                    menu.x,
                    menu.y,
                    viewport_w,
                    viewport_h,
                    &menu.items,
                );
                let mut panels = Vec::new();
                Self::render_context_menu_layers(
                    &menu.items,
                    bounds,
                    0,
                    &menu.open_submenu_path,
                    viewport_w,
                    viewport_h,
                    &mut panels,
                    cx,
                );

                let mut backdrop = div()
                    .id("context-menu-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.close_overlay(cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, _, cx| {
                            this.close_overlay(cx);
                        }),
                    );
                for panel in panels {
                    backdrop = backdrop.child(panel);
                }
                Some(backdrop.into_any_element())
            }
            ActiveOverlay::ConfirmDialog(spec) => {
                let accent = match spec.severity {
                    ConfirmSeverity::Info => palette.primary.gpui(),
                    ConfirmSeverity::Warning => palette.warning.gpui(),
                    ConfirmSeverity::Danger => palette.danger.gpui(),
                };
                Some(
                    div()
                        .id("confirm-dialog-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(gpui::rgba(0x00_00_00_78))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.close_overlay(cx);
                            }),
                        )
                        .child(
                            div()
                                .id("confirm-dialog-card")
                                .w(px(400.0))
                                .p(px(12.0))
                                .rounded(px(8.0))
                                .bg(palette.popup.gpui())
                                .border_1()
                                .border_color(accent)
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(accent)
                                        .child(spec.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .child(spec.message.clone()),
                                )
                                .when_some(spec.target_summary.as_ref(), |el, target| {
                                    el.child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(5.0))
                                            .rounded(px(6.0))
                                            .bg(palette.chrome.gpui())
                                            .border_1()
                                            .border_color(palette.border.gpui())
                                            .font_family(crate::theme::active_code_font())
                                            .text_xs()
                                            .text_color(palette.muted.gpui())
                                            .child(target.clone()),
                                    )
                                })
                                .when_some(spec.safety_note.as_ref(), |el, note| {
                                    el.child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.subtle.gpui())
                                            .child(note.clone()),
                                    )
                                })
                                .child(
                                    div()
                                        .pt(px(4.0))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id("confirm-cancel-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.close_overlay(cx);
                                                }))
                                                .child(strings.confirm_cancel),
                                        )
                                        .child(
                                            div()
                                                .id("confirm-proceed-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(accent)
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_click({
                                                    let on_confirm = spec.on_confirm.clone();
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.clear_overlay();
                                                        this.execute_command(
                                                            on_confirm.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                        cx.notify();
                                                    })
                                                })
                                                .child(spec.confirm_label.clone()),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::DiscardChangesDialog {
                entries,
                include_untracked,
                scope_is_selected,
            } => {
                let include_untracked = *include_untracked;
                let scope_is_selected = *scope_is_selected;
                let is_tr = active_locale() == Locale::Tr;
                let tracked_count = entries.iter().filter(|e| !e.is_untracked).count();
                let untracked_count = entries.iter().filter(|e| e.is_untracked).count();
                let effective_count = tracked_count
                    + if include_untracked {
                        untracked_count
                    } else {
                        0
                    };
                let can_confirm = effective_count > 0;
                let accent = palette.danger.gpui();

                let title = if is_tr {
                    if scope_is_selected {
                        format!("Seçili Değişiklikleri Geri Al ({effective_count} dosya)")
                    } else {
                        format!(
                            "Tüm Çalışma Ağacı Değişikliklerini Geri Al ({effective_count} dosya)"
                        )
                    }
                } else if scope_is_selected {
                    format!("Discard Selected Changes ({effective_count} file(s))")
                } else {
                    format!("Discard All Unstaged Changes ({effective_count} file(s))")
                };

                let message = if is_tr {
                    if scope_is_selected {
                        format!(
                            "Yalnızca seçili dosyalar işlenecektir ({tracked_count} takipli, {untracked_count} takip edilmeyen). Takipli dosyalardaki kaydedilmemiş değişiklikler kalıcı olarak silinir."
                        )
                    } else {
                        format!(
                            "Stage edilmemiş tüm çalışma ağacı değişiklikleri geri alınacaktır ({tracked_count} takipli, {untracked_count} takip edilmeyen). Bu işlem geri alınamaz."
                        )
                    }
                } else if scope_is_selected {
                    format!(
                        "Only the selected files will be affected ({tracked_count} tracked, {untracked_count} untracked). Uncommitted edits in tracked files will be permanently discarded."
                    )
                } else {
                    format!(
                        "All unstaged working tree changes will be discarded ({tracked_count} tracked, {untracked_count} untracked). This cannot be undone."
                    )
                };

                let preview_lines: Vec<(String, bool)> = entries
                    .iter()
                    .take(6)
                    .map(|e| (e.path.clone(), e.is_untracked))
                    .collect();
                let overflow_count = entries.len().saturating_sub(preview_lines.len());

                Some(
                    div()
                        .id("discard-dialog-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(gpui::rgba(0x00_00_00_78))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.close_overlay(cx);
                            }),
                        )
                        .child(
                            div()
                                .id("discard-dialog-card")
                                .w(px(440.0))
                                .p(px(12.0))
                                .rounded(px(8.0))
                                .bg(palette.popup.gpui())
                                .border_1()
                                .border_color(accent)
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(accent)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .child(message),
                                )
                                .child(
                                    div()
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .rounded(px(6.0))
                                        .bg(palette.chrome.gpui())
                                        .border_1()
                                        .border_color(palette.border.gpui())
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .children(preview_lines.into_iter().map(|(p, untracked)| {
                                            let label = if untracked {
                                                if include_untracked {
                                                    format!("{p}  [untracked — delete]")
                                                } else {
                                                    format!("{p}  [untracked — kept]")
                                                }
                                            } else {
                                                p
                                            };
                                            div()
                                                .font_family(crate::theme::active_code_font())
                                                .text_xs()
                                                .text_color(if untracked && !include_untracked {
                                                    palette.subtle.gpui()
                                                } else if untracked {
                                                    palette.danger.gpui()
                                                } else {
                                                    palette.muted.gpui()
                                                })
                                                .truncate()
                                                .child(label)
                                        }))
                                        .when(overflow_count > 0, |el| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(palette.subtle.gpui())
                                                    .child(if is_tr {
                                                        format!("+{overflow_count} dosya daha...")
                                                    } else {
                                                        format!("+{overflow_count} more file(s)...")
                                                    }),
                                            )
                                        }),
                                )
                                .when(untracked_count > 0, |el| {
                                    el.child(
                                        div()
                                            .id("discard-include-untracked-toggle")
                                            .px(px(8.0))
                                            .py(px(6.0))
                                            .rounded(px(6.0))
                                            .bg(if include_untracked {
                                                palette.select_soft.gpui()
                                            } else {
                                                palette.card.gpui()
                                            })
                                            .border_1()
                                            .border_color(if include_untracked {
                                                palette.danger.gpui()
                                            } else {
                                                palette.border.gpui()
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(
                                                        ActiveOverlay::DiscardChangesDialog {
                                                            include_untracked: flag,
                                                            ..
                                                        },
                                                    ) = &mut this.overlay
                                                    {
                                                        *flag = !*flag;
                                                        cx.notify();
                                                    }
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::BOLD)
                                                    .text_color(if include_untracked {
                                                        palette.danger.gpui()
                                                    } else {
                                                        palette.muted.gpui()
                                                    })
                                                    .child(if include_untracked { "[x]" } else { "[ ]" }),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(if include_untracked {
                                                        palette.danger.gpui()
                                                    } else {
                                                        palette.text.gpui()
                                                    })
                                                    .child(if is_tr {
                                                        format!(
                                                            "Takip edilmeyen (untracked) {untracked_count} dosyayı da diskten kalıcı olarak sil"
                                                        )
                                                    } else {
                                                        format!(
                                                            "Also permanently delete {untracked_count} untracked file(s) from disk"
                                                        )
                                                    }),
                                            ),
                                    )
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.subtle.gpui())
                                        .child(if is_tr {
                                            "İpucu: Geri dönebilmek için öncesinde Stash alabilirsiniz."
                                        } else {
                                            "Tip: Create a Stash first if you may need these edits later."
                                        }),
                                )
                                .child(
                                    div()
                                        .pt(px(4.0))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id("discard-cancel-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                        this.close_overlay(cx);
                                                    }),
                                                )
                                                .child(strings.confirm_cancel),
                                        )
                                        .child(
                                            div()
                                                .id("discard-proceed-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(if can_confirm {
                                                    accent
                                                } else {
                                                    palette.card.gpui()
                                                })
                                                .border_1()
                                                .border_color(if can_confirm {
                                                    accent
                                                } else {
                                                    palette.border.gpui()
                                                })
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(if can_confirm {
                                                    palette.primary_text.gpui()
                                                } else {
                                                    palette.subtle.gpui()
                                                })
                                                .when(can_confirm, |el| {
                                                    el.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                                                            if let Some(
                                                                ActiveOverlay::DiscardChangesDialog {
                                                                    entries,
                                                                    include_untracked,
                                                                    ..
                                                                },
                                                            ) = this.take_overlay()
                                                            {
                                                                this.confirm_discard_changes_dialog(
                                                                    entries,
                                                                    include_untracked,
                                                                    cx,
                                                                );
                                                            }
                                                            cx.notify();
                                                        }),
                                                    )
                                                })
                                                .child(if is_tr {
                                                    format!("Değişiklikleri Sil ({effective_count})")
                                                } else {
                                                    format!("Discard ({effective_count})")
                                                }),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::UnsavedChangesDialog { file_path, pending } => {
                let is_tr = active_locale() == Locale::Tr;
                let pending_save = pending.clone();
                let pending_discard = pending.clone();
                Some(
                    div()
                        .id("unsaved-changes-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(gpui::rgba(0x00_00_00_78))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.close_overlay(cx);
                            }),
                        )
                        .child(
                            div()
                                .id("unsaved-changes-card")
                                .w(px(430.0))
                                .p(px(14.0))
                                .rounded(px(8.0))
                                .bg(palette.popup.gpui())
                                .border_1()
                                .border_color(palette.warning.gpui())
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(palette.warning.gpui())
                                        .child(if is_tr {
                                            "Kaydedilmemiş Değişiklikler"
                                        } else {
                                            "Unsaved Changes"
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text.gpui())
                                        .child(if is_tr {
                                            format!(
                                                "'{file_path}' dosyasında kaydedilmemiş değişiklikler var. Devam etmeden önce kaydetmek ister misiniz?"
                                            )
                                        } else {
                                            format!(
                                                "'{file_path}' has unsaved changes. Save before continuing?"
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .pt(px(6.0))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id("unsaved-cancel-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(palette.card.gpui())
                                                .border_1()
                                                .border_color(palette.border.gpui())
                                                .text_xs()
                                                .text_color(palette.text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                        this.close_overlay(cx);
                                                    }),
                                                )
                                                .child(if is_tr { "İptal" } else { "Cancel" }),
                                        )
                                        .child(
                                            div()
                                                .id("unsaved-discard-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(palette.danger.gpui())
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                        this.clear_overlay();
                                                        this.execute_pending_dirty_action(
                                                            pending_discard.clone(),
                                                            Some(window),
                                                            cx,
                                                        );
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(if is_tr {
                                                    "Kaydetmeden Geç"
                                                } else {
                                                    "Discard"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("unsaved-save-btn")
                                                .px(px(10.0))
                                                .py(px(4.0))
                                                .rounded(px(5.0))
                                                .bg(palette.primary.gpui())
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(palette.primary_text.gpui())
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.clear_overlay();
                                                        this.save_active_project_file_then(
                                                            Some(pending_save.clone()),
                                                            cx,
                                                        );
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(if is_tr {
                                                    "Kaydet ve Devam Et"
                                                } else {
                                                    "Save & Continue"
                                                }),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::ShortcutsDialog => Some(Self::render_shortcuts_dialog(cx)),
            ActiveOverlay::AboutDialog => Some(Self::render_about_dialog(cx)),
            ActiveOverlay::AppUpdateDialog => Some(self.render_app_update_dialog(window, cx)),
            ActiveOverlay::NoticeLogDialog { .. } => {
                Some(self.notice_log_dialog.clone().into_any_element())
            }
            other => self
                .render_git_modal(other, cx)
                .or_else(|| self.render_github_modal(other, cx))
                .or_else(|| self.render_advanced_modal(other, cx)),
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn render_shortcuts_dialog(cx: &mut Context<Self>) -> gpui::AnyElement {
        let palette = active_palette();
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;

        let mut grouped: std::collections::BTreeMap<
            &'static str,
            Vec<&crate::keymap::ShortcutSpec>,
        > = std::collections::BTreeMap::new();
        for spec in crate::keymap::COCKPIT_SHORTCUTS {
            grouped.entry(spec.category(locale)).or_default().push(spec);
        }

        let mut list = div()
            .id("shortcuts-dialog-list")
            .max_h(px(420.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.0));

        for (category, specs) in grouped {
            let mut section = div().flex().flex_col().gap(px(3.0)).child(
                div()
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(palette.primary.gpui())
                    .child(category),
            );
            for spec in specs {
                section = section.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .px(px(8.0))
                        .py(px(3.5))
                        .rounded(px(5.0))
                        .bg(palette.card.gpui())
                        .border_1()
                        .border_color(palette.border.gpui())
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text.gpui())
                                .child(spec.label(locale)),
                        )
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(palette.chrome.gpui())
                                .border_1()
                                .border_color(palette.border_strong.gpui())
                                .font_family(crate::theme::active_code_font())
                                .text_size(px(10.5))
                                .text_color(palette.muted.gpui())
                                .child(spec.display_badge()),
                        ),
                );
            }
            list = list.child(section);
        }

        div()
            .id("shortcuts-dialog-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::rgba(0x00_00_00_88))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_overlay(cx);
                }),
            )
            .child(
                div()
                    .w(px(540.0))
                    .p(px(16.0))
                    .rounded(px(10.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(palette.text.gpui())
                                    .child(if is_tr {
                                        "Klavye Kısayolları Kılavuzu"
                                    } else {
                                        "Keyboard Shortcuts Guide"
                                    }),
                            )
                            .child(
                                div()
                                    .id("shortcuts-dlg-close")
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(palette.card.gpui())
                                    .border_1()
                                    .border_color(palette.border.gpui())
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_overlay(cx);
                                    }))
                                    .child(if is_tr { "Kapat" } else { "Close" }),
                            ),
                    )
                    .child(list),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn render_about_dialog(cx: &mut Context<Self>) -> gpui::AnyElement {
        let palette = active_palette();
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;
        let version = gitrust_core::CURRENT_APP_VERSION;
        let os_arch = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);

        div()
            .id("about-dialog-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::rgba(0x00_00_00_88))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_overlay(cx);
                }),
            )
            .child(
                div()
                    .w(px(430.0))
                    .p(px(18.0))
                    .rounded(px(10.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(palette.text.gpui())
                                    .child("GitRust"),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(palette.select_soft.gpui())
                                    .border_1()
                                    .border_color(palette.active_border.gpui())
                                    .font_family(crate::theme::active_code_font())
                                    .text_xs()
                                    .text_color(palette.primary.gpui())
                                    .child(format!("v{version}")),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(if is_tr {
                                "GPU hızlandırmalı, %100 güvenli Rust (unsafe_code = \"forbid\") + GPUI masaüstü Git istemcisi."
                            } else {
                                "GPU-accelerated native Rust (unsafe_code = \"forbid\") + GPUI desktop Git client."
                            }),
                    )
                    .child(
                        div()
                            .p(px(10.0))
                            .rounded(px(6.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(format!("Platform: {os_arch}"))
                            .child(format!(
                                "{}: MIT",
                                if is_tr { "Lisans" } else { "License" }
                            ))
                            .child(if is_tr {
                                "Özellikler: 3-Way Conflict Resolver, Interactive Rebase, Patch Shelf, GitHub PR/CI, LFS & Submodules"
                            } else {
                                "Features: 3-Way Conflict Resolver, Interactive Rebase, Patch Shelf, GitHub PR/CI, LFS & Submodules"
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("about-dlg-updates")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(palette.card.gpui())
                                    .border_1()
                                    .border_color(palette.border.gpui())
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_update_dialog(cx);
                                        }),
                                    )
                                    .child(if is_tr {
                                        "Güncellemeleri Denetle"
                                    } else {
                                        "Check for Updates"
                                    }),
                            )
                            .child(
                                div()
                                    .id("about-dlg-close")
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(palette.primary.gpui())
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.primary_text.gpui())
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_overlay(cx);
                                        }),
                                    )
                                    .child(if is_tr { "Tamam" } else { "OK" }),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Recursively renders a context menu card and any open nested submenu cards using the exact
    /// same item renderer (`Header`, `Separator`, `Action` with shortcut/subtitle/check, `Submenu`)
    /// and accurate Y offset calculation.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(super) fn render_context_menu_layers(
        items: &[ContextMenuItem],
        bounds: ContextMenuBounds,
        depth: usize,
        open_path: &[usize],
        viewport_w: f32,
        viewport_h: f32,
        out_panels: &mut Vec<gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) {
        const MAX_SUBMENU_DEPTH: usize = 6;
        let palette = active_palette();
        let open_idx_at_depth = open_path.get(depth).copied();

        let mut col = div()
            .id(("context-menu-card", depth))
            .absolute()
            .left(px(bounds.x))
            .top(px(bounds.y))
            .w(px(bounds.width))
            .max_h(px(bounds.max_height))
            .overflow_y_scroll()
            .p(px(5.0))
            .rounded(px(8.0))
            .bg(palette.popup.gpui())
            .border_1()
            .border_color(palette.border_strong.gpui())
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(1.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        let mut next_submenu: Option<(usize, &[ContextMenuItem])> = None;

        for (idx, item) in items.iter().enumerate() {
            let item_key = depth.saturating_mul(10_000).saturating_add(idx);
            match item {
                ContextMenuItem::Header(title) => {
                    col = col.child(
                        div()
                            .w_full()
                            .px(px(8.0))
                            .pt(px(4.0))
                            .pb(px(1.5))
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.subtle.gpui())
                            .truncate()
                            .child(title.clone()),
                    );
                }
                ContextMenuItem::Separator => {
                    col = col.child(
                        div()
                            .w_full()
                            .h(px(1.0))
                            .my(px(2.5))
                            .bg(palette.border.gpui()),
                    );
                }
                ContextMenuItem::Action {
                    id,
                    label,
                    shortcut,
                    danger,
                    enabled,
                    subtitle,
                    checked,
                } => {
                    let danger = *danger;
                    let enabled = *enabled;
                    let checked = *checked;
                    let id_click = id.clone();
                    let text_color = if !enabled {
                        palette.subtle.gpui()
                    } else if danger {
                        palette.danger.gpui()
                    } else {
                        palette.text.gpui()
                    };
                    col = col.child(
                        div()
                            .id(("ctx-menu-item", item_key))
                            .w_full()
                            .min_w_0()
                            .px(px(8.0))
                            .py(px(3.5))
                            .rounded(px(4.0))
                            .when(enabled, |el| {
                                el.hover(|s| s.bg(palette.hover.gpui()))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.execute_command(id_click.clone(), window, cx);
                                    }))
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .text_xs()
                            .text_color(text_color)
                            .when_some(checked, |el, is_checked| {
                                el.child(
                                    div()
                                        .w(px(12.0))
                                        .flex_shrink_0()
                                        .text_size(px(10.0))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(if is_checked {
                                            palette.primary.gpui()
                                        } else {
                                            palette.subtle.gpui()
                                        })
                                        .child(if is_checked { "✓" } else { "" }),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().child(label.clone()))
                                    .when_some(subtitle.as_ref(), |el, sub| {
                                        el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(palette.subtle.gpui())
                                                .truncate()
                                                .child(sub.clone()),
                                        )
                                    }),
                            )
                            .when_some(shortcut.as_ref(), |el, sc| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(4.5))
                                        .py(px(0.5))
                                        .rounded(px(3.0))
                                        .bg(palette.chrome.gpui())
                                        .border_1()
                                        .border_color(palette.border.gpui())
                                        .font_family(crate::theme::active_code_font())
                                        .text_size(px(10.0))
                                        .text_color(palette.muted.gpui())
                                        .child(sc.clone()),
                                )
                            }),
                    );
                }
                ContextMenuItem::Submenu { label, items: sub } => {
                    let is_open = open_idx_at_depth == Some(idx);
                    col = col.child(
                        div()
                            .id(("ctx-menu-sub", item_key))
                            .w_full()
                            .min_w_0()
                            .px(px(8.0))
                            .py(px(3.5))
                            .rounded(px(4.0))
                            .when(is_open, |s| s.bg(palette.hover.gpui()))
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ActiveOverlay::ContextMenu(ref mut st)) = this.overlay {
                                    let was_open = st.open_submenu_path.get(depth) == Some(&idx);
                                    st.open_submenu_path.truncate(depth);
                                    if !was_open {
                                        st.open_submenu_path.push(idx);
                                    }
                                    cx.notify();
                                }
                            }))
                            .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(10.0))
                                    .text_color(palette.muted.gpui())
                                    .child("▸"),
                            ),
                    );
                    if is_open && depth < MAX_SUBMENU_DEPTH {
                        next_submenu = Some((idx, sub.as_slice()));
                    }
                }
            }
        }

        out_panels.push(col.into_any_element());

        if let Some((sub_idx, sub_items)) = next_submenu {
            let item_offset_y = estimate_context_menu_item_offset_y(items, sub_idx)
                .min((bounds.max_height - 28.0).max(0.0));
            let sub_anchor_y = bounds.y + item_offset_y;
            let tentative =
                compute_context_menu_bounds(0.0, sub_anchor_y, viewport_w, viewport_h, sub_items);
            let sub_anchor_x =
                if bounds.x + bounds.width + 4.0 + tentative.width <= viewport_w - 10.0 {
                    bounds.x + bounds.width + 4.0
                } else {
                    (bounds.x - tentative.width - 4.0).max(10.0)
                };
            let sub_bounds = compute_context_menu_bounds(
                sub_anchor_x,
                sub_anchor_y,
                viewport_w,
                viewport_h,
                sub_items,
            );
            Self::render_context_menu_layers(
                sub_items,
                sub_bounds,
                depth + 1,
                open_path,
                viewport_w,
                viewport_h,
                out_panels,
                cx,
            );
        }
    }
}
