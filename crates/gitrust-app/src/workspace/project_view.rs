#![cfg(feature = "gui")]

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gitrust_core::markdown::{Block, is_markdown_path, resolve_repo_link};
use gitrust_core::project_files::{ProjectEntryAction, change_project_entry};
use gitrust_core::{FileStatusKind, Locale, active_locale};
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use super::{CockpitWorkspace, operations::MarkdownMode};
use crate::components::markdown_preview::preview;
use crate::components::overlays::{
    ActiveOverlay, CommandId, ContextMenuItem, ContextMenuState, PendingDirtyAction,
};
use crate::components::ui_icons::{UiIcon, render_ui_icon};
use crate::components::virtual_list::build_virtual_list;
use crate::theme::active_palette;

impl CockpitWorkspace {
    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_project_files_editor_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if !self.project_dirs.contains_key("")
            && !self.project_loading.contains("")
            && self.active_real_repo_path().is_some()
        {
            self.reload_project_files(cx);
        }
        let palette = active_palette();
        let tr = active_locale() == Locale::Tr;
        let file = self.editor.file_path.clone();
        let markdown = self.editor.edit_mode && file.as_deref().is_some_and(is_markdown_path);
        let mode = if markdown {
            self.editor.markdown_mode
        } else {
            MarkdownMode::Source
        };
        let content = if file.is_none() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(palette.muted.gpui())
                .child(if tr {
                    "Düzenlemek için bir dosya açın."
                } else {
                    "Open a project file to start editing."
                })
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .overflow_hidden()
                .when(mode == MarkdownMode::Source, |el| {
                    el.child(self.render_code_source(cx))
                })
                .when(mode == MarkdownMode::Split, |el| {
                    el.child(
                        div()
                            .w(gpui::relative(self.editor.split_ratio))
                            .flex_shrink_0()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .child(self.render_code_source(cx)),
                    )
                    .child(
                        div()
                            .id("markdown-splitter")
                            .w(px(5.0))
                            .h_full()
                            .flex_shrink_0()
                            .cursor_col_resize()
                            .hover(|el| el.bg(palette.active_border.gpui()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|ws, event: &gpui::MouseDownEvent, _, cx| {
                                    ws.active_drag =
                                        Some((super::DragTarget::MarkdownSplit, event.position));
                                    cx.stop_propagation();
                                }),
                            ),
                    )
                })
                .when(mode != MarkdownMode::Source, |el| {
                    el.child(self.render_markdown_document(mode == MarkdownMode::Preview, cx))
                })
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .overflow_hidden()
            .child(self.render_project_tree(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                        let key = &event.keystroke;
                        if !key.modifiers.control && !key.modifiers.platform {
                            return;
                        }
                        match key.key.as_str() {
                            "f" => this
                                .editor
                                .find_input
                                .update(cx, |field, cx| field.select_all_and_focus(window, cx)),
                            "h" => {
                                this.editor.show_replace = true;
                                this.editor.replace_input.update(cx, |field, cx| {
                                    field.select_all_and_focus(window, cx);
                                });
                                cx.notify();
                            }
                            "g" => this
                                .editor
                                .goto_input
                                .update(cx, |field, cx| field.select_all_and_focus(window, cx)),
                            "s" => this.save_active_project_file(cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
                    .when(file.is_some(), |el| {
                        el.child(self.render_editor_tabs(cx))
                            .child(self.render_editor_toolbar(markdown, cx))
                    })
                    .child(content)
                    .when(file.is_some(), |el| el.child(self.render_editor_status(cx))),
            )
    }

    #[allow(clippy::too_many_lines)]
    fn render_project_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = active_palette();
        let tr = active_locale() == Locale::Tr;
        let searching = !self.project_search_input.read(cx).text().trim().is_empty();
        let entries = if searching {
            &self.project_search_results
        } else {
            &self.project_files
        };
        let count = entries.len();
        let list = build_virtual_list(
            "project-tree-list",
            count,
            &self.project_list_state,
            cx.processor(move |ws, range: Range<usize>, _, cx| {
                let entries = if searching {
                    &ws.project_search_results
                } else {
                    &ws.project_files
                };
                range
                    .filter_map(|index| entries.get(index))
                    .map(|entry| {
                        let rel = entry.rel_path.clone();
                        let menu_path = rel.clone();
                        let directory = entry.is_dir;
                        let expanded = ws.project_expanded.contains(&rel);
                        let selected = ws.editor.file_path.as_deref() == Some(rel.as_str());
                        let is_dark = palette.resolved.is_dark();
                        let icon_spec = if directory {
                            crate::icons::folder_icon(expanded)
                        } else {
                            crate::icons::icon_for_path(&rel)
                        };
                        let ui_icon = if directory {
                            UiIcon::for_folder(expanded)
                        } else {
                            UiIcon::for_file_path(&rel)
                        };
                        let status = ws.project_status.get(&rel).copied();
                        let color = match status {
                            Some(FileStatusKind::Added | FileStatusKind::Untracked) => {
                                palette.success.gpui()
                            }
                            Some(FileStatusKind::Deleted | FileStatusKind::Conflicted) => {
                                palette.danger.gpui()
                            }
                            Some(_) => palette.warning.gpui(),
                            None => palette.muted.gpui(),
                        };
                        div()
                            .id(gpui::SharedString::from(format!("project-entry:{rel}")))
                            .w_full()
                            .h(px(23.0))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .pl(px(5.0 + entry.depth.min(12) as f32 * 10.0))
                            .pr(px(5.0))
                            .cursor_pointer()
                            .when(selected, |el| el.bg(palette.select_soft.gpui()))
                            .hover(|el| el.bg(palette.hover.gpui()))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |ws, event: &gpui::MouseDownEvent, _, cx| {
                                    ws.project_entry_menu(
                                        &menu_path,
                                        directory,
                                        event.position,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                }),
                            )
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                if directory {
                                    ws.toggle_project_directory(&rel, cx);
                                } else {
                                    ws.open_project_file_in_viewer(&rel, cx);
                                }
                            }))
                            .child(div().w(px(12.0)).flex_shrink_0().when(directory, |el| {
                                el.child(render_ui_icon(
                                    if expanded {
                                        UiIcon::ChevronDown
                                    } else {
                                        UiIcon::ChevronRight
                                    },
                                    10.0,
                                    palette.muted.gpui(),
                                ))
                            }))
                            .child(render_ui_icon(
                                ui_icon,
                                14.0,
                                gpui::rgb(icon_spec.hex_for_theme(is_dark)),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(palette.text.gpui())
                                    .child(if searching {
                                        entry.rel_path.clone()
                                    } else {
                                        entry.name.clone()
                                    }),
                            )
                            .children(status.map(|kind| {
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_family(crate::theme::active_code_font())
                                    .text_color(color)
                                    .child(kind.badge())
                            }))
                    })
                    .collect::<Vec<_>>()
            }),
        );
        div()
            .w(px(235.0))
            .min_w(px(155.0))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(palette.sidebar_bg.gpui())
            .border_r_1()
            .border_color(palette.border.gpui())
            .child(
                div()
                    .px(px(7.0))
                    .py(px(5.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.text.gpui())
                            .child(if tr {
                                "Proje dosyaları"
                            } else {
                                "Project files"
                            }),
                    )
                    .child(
                        div()
                            .id("project-refresh")
                            .p(px(3.0))
                            .cursor_pointer()
                            .hover(|el| el.bg(palette.hover.gpui()))
                            .child(render_ui_icon(UiIcon::Refresh, 14.0, palette.muted.gpui()))
                            .on_click(cx.listener(|ws, _, _, cx| ws.reload_project_files(cx))),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|ws, event: &gpui::MouseDownEvent, _, cx| {
                            ws.project_entry_menu("", true, event.position, cx);
                        }),
                    ),
            )
            .child(
                div()
                    .px(px(7.0))
                    .pb(px(5.0))
                    .child(self.project_search_input.clone()),
            )
            .child(if count == 0 {
                let label = if !self.project_loading.is_empty() {
                    if tr { "Yükleniyor…" } else { "Loading…" }
                } else if searching {
                    if tr {
                        "Eşleşen dosya yok"
                    } else {
                        "No matching files"
                    }
                } else if tr {
                    "Gösterilecek dosya yok"
                } else {
                    "No files to show"
                };
                div()
                    .p(px(8.0))
                    .text_xs()
                    .text_color(palette.muted.gpui())
                    .child(label)
                    .into_any_element()
            } else {
                div().flex_1().min_h_0().child(list).into_any_element()
            })
            .into_any_element()
    }

    fn render_editor_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = active_palette();
        let is_dark = palette.resolved.is_dark();
        div()
            .id("open-project-tabs")
            .w_full()
            .h(px(29.0))
            .flex_shrink_0()
            .overflow_x_scroll()
            .bg(palette.sidebar_bg.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .flex()
            .children(self.editor.tabs.iter().enumerate().map(|(index, path)| {
                let selected = self.editor.file_path.as_ref() == Some(path);
                let file = path.clone();
                let close = path.clone();
                let title = path.rsplit('/').next().unwrap_or(path);
                let icon_spec = crate::icons::icon_for_path(path);
                div()
                    .id(("project-tab", index))
                    .h_full()
                    .flex_shrink_0()
                    .max_w(px(210.0))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .px(px(7.0))
                    .border_r_1()
                    .border_color(palette.border.gpui())
                    .when(selected, |el| el.bg(palette.panel.gpui()))
                    .hover(|el| el.bg(palette.hover.gpui()))
                    .cursor_pointer()
                    .on_click(
                        cx.listener(move |ws, _, _, cx| ws.open_project_file_in_viewer(&file, cx)),
                    )
                    .child(render_ui_icon(
                        UiIcon::for_file_path(path),
                        13.0,
                        gpui::rgb(icon_spec.hex_for_theme(is_dark)),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(palette.text.gpui())
                            .child(if selected && self.editor.dirty {
                                format!("● {title}")
                            } else {
                                title.to_owned()
                            }),
                    )
                    .child(
                        div()
                            .id(("close-project-tab", index))
                            .px(px(3.0))
                            .flex_shrink_0()
                            .hover(|el| el.bg(palette.select_soft.gpui()))
                            .child(render_ui_icon(UiIcon::Close, 10.0, palette.muted.gpui()))
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                cx.stop_propagation();
                                ws.close_editor_tab(&close, cx);
                            })),
                    )
            }))
    }

    pub(crate) fn close_editor_tab(&mut self, path: &str, cx: &mut Context<Self>) {
        let active = self.editor.file_path.as_deref() == Some(path);
        if active && self.guard_unsaved_editor(PendingDirtyAction::CloseFile(path.to_owned()), cx) {
            return;
        }
        let Some(index) = self.editor.tabs.iter().position(|tab| tab == path) else {
            return;
        };
        self.editor.tabs.remove(index);
        self.editor.tab_buffers.remove(path);
        if active {
            if let Some(next) = self
                .editor
                .tabs
                .get(index.min(self.editor.tabs.len().saturating_sub(1)))
                .cloned()
            {
                // Keep the editor surface mounted while `next` loads asynchronously so closing
                // a tab never blanks the screen for a frame before swapping in `next`.
                self.open_project_file_in_viewer_unchecked(&next, cx);
            } else {
                self.editor.file_path = None;
                self.editor.dirty = false;
                self.editor.viewer_seq = self.editor.viewer_seq.wrapping_add(1);
                self.editor.preview_task = None;
            }
        }
        cx.notify();
    }

    #[allow(clippy::too_many_lines)]
    fn render_editor_toolbar(
        &self,
        markdown: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let tr = active_locale() == Locale::Tr;
        let path = self.editor.file_path.clone().unwrap_or_default();
        let history = path.clone();
        let controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .when(self.editor.edit_mode, |el| {
                el.child(Self::action_chip(
                    "project-save",
                    if tr { "Kaydet" } else { "Save" },
                    self.editor.dirty,
                    false,
                    cx.listener(|ws, _, _, cx| ws.save_active_project_file(cx)),
                ))
                .child(Self::action_chip(
                    "project-history",
                    if tr { "Geçmiş" } else { "History" },
                    false,
                    false,
                    cx.listener(move |ws, _, _, cx| {
                        ws.open_file_history_or_blame(&history, false, cx);
                    }),
                ))
                .child(Self::action_chip(
                    "project-blame",
                    "Blame",
                    false,
                    false,
                    cx.listener(move |ws, _, _, cx| ws.open_file_history_or_blame(&path, true, cx)),
                ))
                .child(Self::action_chip(
                    "project-inline-blame",
                    if tr { "Satır blame" } else { "Inline blame" },
                    self.editor.inline_blame,
                    false,
                    cx.listener(|ws, _, _, cx| ws.toggle_inline_editor_blame(cx)),
                ))
            })
            .when(markdown, |el| {
                el.children(
                    [
                        (MarkdownMode::Source, if tr { "Kaynak" } else { "Source" }),
                        (MarkdownMode::Split, if tr { "Böl" } else { "Split" }),
                        (
                            MarkdownMode::Preview,
                            if tr { "Önizleme" } else { "Preview" },
                        ),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(index, (mode, title))| {
                        Self::action_chip(
                            ("markdown-mode", index),
                            title,
                            self.editor.markdown_mode == mode,
                            false,
                            cx.listener(move |ws, _, _, cx| {
                                ws.editor.markdown_mode = mode;
                                cx.notify();
                            }),
                        )
                    }),
                )
            });
        let count = self.editor.match_ranges.len();
        let find = div()
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .items_center()
            .child(div().w(px(127.0)).child(self.editor.find_input.clone()))
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted.gpui())
                    .child(count.to_string()),
            )
            .child(Self::action_chip(
                "find-case",
                "Aa",
                self.editor.find_case,
                false,
                cx.listener(|ws, _, _, cx| {
                    ws.editor.find_case = !ws.editor.find_case;
                    ws.refresh_editor_matches(cx);
                    cx.notify();
                }),
            ))
            .child(Self::action_chip(
                "find-prev",
                "↑",
                false,
                false,
                cx.listener(|ws, _, window, cx| ws.find_editor_match(true, window, cx)),
            ))
            .child(Self::action_chip(
                "find-next",
                "↓",
                false,
                false,
                cx.listener(|ws, _, window, cx| ws.find_editor_match(false, window, cx)),
            ))
            .child(Self::action_chip(
                "find-replace",
                if tr { "Değiştir" } else { "Replace" },
                self.editor.show_replace,
                false,
                cx.listener(|ws, _, window, cx| {
                    ws.editor.show_replace = !ws.editor.show_replace;
                    if ws.editor.show_replace {
                        ws.editor
                            .replace_input
                            .update(cx, |f, cx| f.select_all_and_focus(window, cx));
                    }
                    cx.notify();
                }),
            ))
            .child(div().w(px(53.0)).child(self.editor.goto_input.clone()))
            .child(Self::action_chip(
                "editor-go",
                if tr { "Git" } else { "Go" },
                false,
                false,
                cx.listener(|ws, _, window, cx| ws.go_editor_line(window, cx)),
            ))
            .when(self.editor.show_replace, |el| {
                el.child(div().w(px(120.0)).child(self.editor.replace_input.clone()))
                    .child(Self::action_chip(
                        "replace-all",
                        if tr {
                            "Tümünü değiştir"
                        } else {
                            "Replace all"
                        },
                        false,
                        false,
                        cx.listener(|ws, _, _, cx| ws.replace_all_editor_matches(cx)),
                    ))
            });
        div()
            .w_full()
            .px(px(7.0))
            .py(px(4.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(7.0))
            .bg(palette.chrome.gpui())
            .border_b_1()
            .border_color(palette.border.gpui())
            .child(controls)
            .child(find)
    }

    fn render_code_source(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = active_palette();
        let tr = active_locale() == Locale::Tr;
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|ws, event: &gpui::MouseDownEvent, _, cx| {
                    let Some(line) = ws
                        .editor
                        .buffer_input
                        .read(cx)
                        .code_gutter_line_at(event.position)
                    else {
                        return;
                    };
                    let Some(file) = &ws.editor.file_path else {
                        return;
                    };
                    let mut items = vec![ContextMenuItem::Action {
                        id: CommandId::CopyProjectLocation(format!("{file}:{line}")),
                        label: if active_locale() == Locale::Tr {
                            "Yol:satır kopyala"
                        } else {
                            "Copy path:line"
                        }
                        .to_owned(),
                        shortcut: None,
                        danger: false,
                        enabled: true,
                        subtitle: None,
                        checked: None,
                    }];
                    if let Some((_, index)) = ws.editor.gutter_diff.line_markers.get(&line) {
                        items.push(ContextMenuItem::Action {
                            id: CommandId::PreviewProjectHunk(*index),
                            label: if active_locale() == Locale::Tr {
                                "Git değişikliğini göster"
                            } else {
                                "Preview Git change"
                            }
                            .to_owned(),
                            shortcut: None,
                            danger: false,
                            enabled: true,
                            subtitle: None,
                            checked: None,
                        });
                    }
                    ws.open_context_menu(
                        event.position.x.into(),
                        event.position.y.into(),
                        items,
                        cx,
                    );
                    cx.stop_propagation();
                }),
            )
            .when(!self.editor.gutter_diff.hunks.is_empty(), |el| {
                el.child(
                    div()
                        .id("code-git-changes")
                        .w_full()
                        .overflow_x_scroll()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .px(px(6.0))
                        .py(px(3.0))
                        .border_b_1()
                        .border_color(palette.border.gpui())
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .child(if tr {
                            "Git değişiklikleri"
                        } else {
                            "Git changes"
                        })
                        .children(self.editor.gutter_diff.hunks.iter().map(|hunk| {
                            let index = hunk.hunk_index;
                            Self::action_chip(
                                ("editor-revert", index),
                                &format!(
                                    "L{} · −{} +{}",
                                    hunk.new_start, hunk.patch.old_count, hunk.new_count
                                ),
                                false,
                                false,
                                cx.listener(move |ws, _, _, cx| ws.preview_editor_hunk(index, cx)),
                            )
                        })),
                )
            })
            .child(self.editor.buffer_input.clone())
    }

    #[allow(clippy::too_many_lines)]
    fn render_markdown_document(
        &self,
        show_outline: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = active_palette();
        let tr = active_locale() == Locale::Tr;
        let weak = cx.entity().downgrade();
        let scroll_view = weak.clone();
        self.editor
            .markdown_list
            .set_scroll_handler(move |event, _, cx| {
                let index = event.visible_range.start;
                let _ = scroll_view.update(cx, |ws, cx| {
                    if ws.editor.markdown_scroll_index != index {
                        ws.editor.markdown_scroll_index = index;
                        cx.notify();
                    }
                });
            });
        let active_heading = self
            .editor
            .markdown
            .blocks
            .iter()
            .enumerate()
            .take(self.editor.markdown_scroll_index.saturating_add(1))
            .filter_map(|(index, block)| matches!(block, Block::Heading { .. }).then_some(index))
            .next_back();
        let body = preview(
            self.editor.markdown.clone(),
            self.editor.markdown_list.clone(),
            Rc::new(move |url, _, cx| {
                let _ = weak.update(cx, |ws, cx| ws.follow_markdown_link(url, cx));
            }),
        );
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .border_l_1()
            .border_color(palette.border.gpui())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(body)
                    .when(self.editor.markdown.truncated, |el| {
                        el.child(
                            div()
                                .p(px(5.0))
                                .text_xs()
                                .text_color(palette.warning.gpui())
                                .child(if tr {
                                    "Önizleme sınırına ulaşıldı."
                                } else {
                                    "Preview limit reached."
                                }),
                        )
                    }),
            )
            .when(
                show_outline
                    && self
                        .editor
                        .markdown
                        .blocks
                        .iter()
                        .any(|block| matches!(block, Block::Heading { .. })),
                |el| {
                    el.child(
                        div()
                            .id("markdown-outline")
                            .h_full()
                            .w(px(155.0))
                            .flex_shrink_0()
                            .overflow_y_scroll()
                            .border_l_1()
                            .border_color(palette.border.gpui())
                            .p(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(palette.muted.gpui())
                                    .child(if tr { "Bu belgede" } else { "On this page" }),
                            )
                            .children(self.editor.markdown.blocks.iter().enumerate().filter_map(
                                |(index, block)| {
                                    let Block::Heading { level, text, .. } = block else {
                                        return None;
                                    };
                                    let title = text
                                        .iter()
                                        .map(|span| span.text.as_str())
                                        .collect::<String>();
                                    Some(
                                        div()
                                            .id(("markdown-heading", index))
                                            .truncate()
                                            .text_xs()
                                            .py(px(2.0))
                                            .pl(px(f32::from(*level - 1) * 5.0))
                                            .cursor_pointer()
                                            .text_color(palette.primary.gpui())
                                            .when(active_heading == Some(index), |el| {
                                                el.bg(palette.select_soft.gpui())
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                            })
                                            .hover(|el| el.bg(palette.hover.gpui()))
                                            .on_click(cx.listener(move |ws, _, _, cx| {
                                                ws.editor.markdown_list.scroll_to(
                                                    gpui::ListOffset {
                                                        item_ix: index,
                                                        offset_in_item: px(0.0),
                                                    },
                                                );
                                                ws.editor.markdown_scroll_index = index;
                                                cx.notify();
                                            }))
                                            .child(title),
                                    )
                                },
                            )),
                    )
                },
            )
    }

    fn render_editor_status(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = active_palette();
        let field = self.editor.buffer_input.read(cx);
        let (line, column, selected) = field.caret_status();
        let path = self.editor.file_path.as_deref().unwrap_or_default();
        let syntax = gitrust_core::highlight::find_syntax_name_for_path(path);
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(9.0))
            .px(px(8.0))
            .py(px(2.0))
            .bg(palette.chrome.gpui())
            .border_t_1()
            .border_color(palette.border.gpui())
            .text_xs()
            .text_color(palette.muted.gpui())
            .child(format!("Ln {line}, Col {column}"))
            .children((selected > 0).then(|| format!("{selected} selected")))
            .child(if self.editor.crlf { "CRLF" } else { "LF" })
            .child("Spaces: 4")
            .child(syntax)
            .child(format!("{} B", field.text().len()))
            .child(Self::action_chip(
                "editor-wrap",
                "Wrap",
                field.code_wrap(),
                false,
                cx.listener(|ws, _, _, cx| {
                    ws.editor
                        .buffer_input
                        .update(cx, crate::text_field::TextField::toggle_code_wrap);
                    cx.notify();
                }),
            ))
            .child(Self::action_chip(
                "editor-whitespace",
                "Whitespace",
                field.code_whitespace(),
                false,
                cx.listener(|ws, _, _, cx| {
                    ws.editor
                        .buffer_input
                        .update(cx, crate::text_field::TextField::toggle_code_whitespace);
                    cx.notify();
                }),
            ))
    }

    fn toggle_inline_editor_blame(&mut self, cx: &mut Context<Self>) {
        self.editor.inline_blame = !self.editor.inline_blame;
        if !self.editor.inline_blame {
            self.editor
                .buffer_input
                .update(cx, |field, cx| field.set_code_blame(Vec::new(), cx));
            cx.notify();
            return;
        }
        let (Some(root), Some(path)) =
            (self.active_real_repo_path(), self.editor.file_path.clone())
        else {
            return;
        };
        let seq = self.editor.viewer_seq;
        cx.spawn(async move |this, cx| {
            let lines = cx
                .background_executor()
                .spawn(async move {
                    gitrust_core::load_file_blame(&root, &path, None).map(|lines| {
                        lines
                            .into_iter()
                            .map(|line| {
                                (line.line_no, format!("{} {}", line.short_sha, line.author))
                            })
                            .collect()
                    })
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if !ws.editor.inline_blame || ws.editor.viewer_seq != seq {
                    return;
                }
                match lines {
                    Ok(lines) => ws
                        .editor
                        .buffer_input
                        .update(cx, |field, cx| field.set_code_blame(lines, cx)),
                    Err(err) => {
                        ws.editor.inline_blame = false;
                        ws.push_warn_notice(err.to_string(), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn editor_matches(&self, cx: &gpui::App) -> Vec<Range<usize>> {
        let query = self.editor.find_input.read(cx).text();
        let text = self.editor.buffer_input.read(cx).text();
        if query.is_empty() {
            return Vec::new();
        }
        if self.editor.find_case {
            text.match_indices(query)
                .map(|(start, value)| start..start + value.len())
                .collect()
        } else {
            text.to_ascii_lowercase()
                .match_indices(&query.to_ascii_lowercase())
                .map(|(start, value)| start..start + value.len())
                .collect()
        }
    }

    pub(crate) fn refresh_editor_matches(&mut self, cx: &mut Context<Self>) {
        self.editor.match_ranges = self.editor_matches(cx);
    }

    pub(crate) fn find_editor_match(
        &mut self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matches = &self.editor.match_ranges;
        if self.editor.markdown_mode == MarkdownMode::Preview {
            self.editor.markdown_mode = MarkdownMode::Split;
        }
        self.editor.buffer_input.update(cx, |field, cx| {
            field.code_find(matches, reverse, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn go_editor_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((line, col)) = parse_goto_target(self.editor.goto_input.read(cx).text()) {
            if self.editor.markdown_mode == MarkdownMode::Preview {
                self.editor.markdown_mode = MarkdownMode::Split;
            }
            self.editor.buffer_input.update(cx, |field, cx| {
                field.go_to_code_position(line, col, window, cx);
            });
            cx.notify();
        }
    }

    fn replace_all_editor_matches(&mut self, cx: &mut Context<Self>) {
        if !self.editor.edit_mode {
            return;
        }
        let matches = &self.editor.match_ranges;
        if matches.is_empty() {
            return;
        }
        let replacement = self.editor.replace_input.read(cx).text().to_owned();
        let text = self.editor.buffer_input.read(cx).text();
        let mut replaced = String::with_capacity(text.len());
        let mut from = 0;
        for range in matches {
            replaced.push_str(&text[from..range.start]);
            replaced.push_str(&replacement);
            from = range.end;
        }
        replaced.push_str(&text[from..]);
        if self.editor.markdown_mode == MarkdownMode::Preview {
            self.editor.markdown_mode = MarkdownMode::Split;
        }
        self.editor
            .buffer_input
            .update(cx, |field, cx| field.set_text(replaced, cx));
    }

    fn follow_markdown_link(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Some(anchor) = url.strip_prefix('#') {
            let anchor = gitrust_core::markdown::decode_anchor(anchor);
            if let Some(index) = self.editor.markdown.blocks.iter().position(|block| matches!(block, Block::Heading { anchor: value, .. } if value.as_str() == anchor)) {
                self.editor.markdown_list.scroll_to(gpui::ListOffset { item_ix: index, offset_in_item: px(0.0) });
                cx.notify();
            }
        } else if url.starts_with("https://") || url.starts_with("http://") {
            cx.open_url(url);
        } else if let (Some(root), Some(path)) =
            (self.active_real_repo_path(), self.editor.file_path.clone())
        {
            let url = url.to_owned();
            let root_bg = root.clone();
            cx.spawn(async move |this, cx| {
                let resolved = cx
                    .background_executor()
                    .spawn(async move {
                        resolve_repo_link(&root_bg, &path, &url)
                            .map(|(rel, path)| (rel, path.is_dir()))
                    })
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.active_real_repo_path().as_ref() != Some(&root) {
                        return;
                    }
                    if let Some((rel, directory)) = resolved {
                        if directory {
                            ws.toggle_project_directory(&rel, cx);
                        } else {
                            ws.open_project_file_in_viewer(&rel, cx);
                        }
                    } else {
                        ws.push_warn_notice(
                            "This link does not resolve to a file in the project",
                            cx,
                        );
                    }
                });
            })
            .detach();
        }
    }

    pub(crate) fn preview_editor_hunk_for_line(&mut self, line: usize, cx: &mut Context<Self>) {
        if let Some((_, index)) = self.editor.gutter_diff.line_markers.get(&line).copied() {
            self.preview_editor_hunk(index, cx);
        }
    }

    pub(crate) fn preview_editor_hunk(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(hunk) = self
            .editor
            .gutter_diff
            .hunks
            .iter()
            .find(|hunk| hunk.hunk_index == index)
        else {
            return;
        };
        let tr = active_locale() == Locale::Tr;
        let patch: String = hunk
            .patch
            .lines
            .iter()
            .map(|line| String::from_utf8_lossy(&line.raw_bytes))
            .collect();
        self.overlay = Some(ActiveOverlay::ConfirmDialog(
            crate::components::overlays::ConfirmDialogSpec {
                title: hunk.header.clone(),
                message: patch.chars().take(2000).collect(),
                target_summary: None,
                safety_note: Some(
                    if tr {
                        "Editör tamponuna uygulanır. Dosyayı kapatana kadar Ctrl+Z ile geri alınabilir."
                    } else {
                        "Applies to the editor buffer. Undo (Ctrl+Z) is available until you close the file."
                    }
                    .to_string(),
                ),
                confirm_label: if tr {
                    "Editörde geri al"
                } else {
                    "Revert in editor"
                }
                .to_string(),
                severity: crate::components::overlays::ConfirmSeverity::Warning,
                on_confirm: CommandId::RevertProjectHunk(index),
            },
        ));
        cx.notify();
    }

    fn project_entry_menu(
        &mut self,
        path: &str,
        directory: bool,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let path = path.to_owned();
        let tr = active_locale() == Locale::Tr;
        let mut items = Vec::new();
        let mut add = |id, label: &str, danger| {
            items.push(ContextMenuItem::Action {
                id,
                label: label.to_owned(),
                shortcut: None,
                danger,
                enabled: true,
                subtitle: None,
                checked: None,
            });
        };
        if directory {
            add(
                CommandId::OpenProjectEntryDialog {
                    path: path.clone(),
                    action: ProjectEntryAction::CreateFile,
                },
                if tr { "Yeni dosya" } else { "New file" },
                false,
            );
            add(
                CommandId::OpenProjectEntryDialog {
                    path: path.clone(),
                    action: ProjectEntryAction::CreateDirectory,
                },
                if tr { "Yeni klasör" } else { "New folder" },
                false,
            );
        }
        if !path.is_empty() {
            add(
                CommandId::OpenProjectEntryDialog {
                    path: path.clone(),
                    action: ProjectEntryAction::Rename {
                        destination: String::new(),
                    },
                },
                if tr { "Yeniden adlandır" } else { "Rename" },
                false,
            );
            add(
                CommandId::OpenProjectEntryDialog {
                    path,
                    action: ProjectEntryAction::Delete,
                },
                if tr { "Sil" } else { "Delete" },
                true,
            );
        }
        self.overlay = Some(ActiveOverlay::ContextMenu(ContextMenuState {
            x: f32::from(position.x),
            y: f32::from(position.y),
            items,
            open_submenu_idx: None,
        }));
        cx.notify();
    }

    pub(crate) fn apply_project_entry_action(
        &mut self,
        path: String,
        action: ProjectEntryAction,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.active_real_repo_path() else {
            return;
        };
        if self.editor.dirty
            && self
                .editor
                .file_path
                .as_ref()
                .is_some_and(|file| Path::new(file).starts_with(&path))
        {
            self.push_warn_notice("Save or discard editor changes first", cx);
            return;
        }
        self.spawn_repo_write(
            format!("Updating {path}…"),
            move || change_project_entry(&root, &path, &action).map(|()| (path, action)),
            |ws, result, cx| match result {
                Ok((path, action)) => {
                    let changes_path = matches!(
                        action,
                        ProjectEntryAction::Rename { .. } | ProjectEntryAction::Delete
                    );
                    let active = ws
                        .editor
                        .file_path
                        .clone()
                        .filter(|file| changes_path && Path::new(file).starts_with(&path));
                    if changes_path {
                        ws.editor
                            .tabs
                            .retain(|file| !Path::new(file).starts_with(&path));
                    }
                    if let Some(active) = active {
                        ws.editor.file_path = None;
                        if let ProjectEntryAction::Rename { destination } = action {
                            let suffix = Path::new(&active)
                                .strip_prefix(&path)
                                .unwrap_or(Path::new(""));
                            let renamed = PathBuf::from(destination)
                                .join(suffix)
                                .to_string_lossy()
                                .replace('\\', "/");
                            ws.open_project_file_in_viewer_unchecked(&renamed, cx);
                        }
                    }
                    ws.reload_project_files(cx);
                    ws.refresh_active_repo(cx);
                }
                Err(err) => ws.push_error_notice(err.to_string(), cx),
            },
            cx,
        );
    }
}

/// Parses a `Go to Line` input such as `"42"`, `"42:10"`, `":42"`, or `"L42"`.
fn parse_goto_target(raw: &str) -> Option<(usize, Option<usize>)> {
    let trimmed = raw.trim().trim_start_matches([':', 'l', 'L']);
    if trimmed.is_empty() {
        return None;
    }
    let (line_str, col_str) = match trimmed.split_once(':') {
        Some((l, c)) => (l.trim(), Some(c.trim())),
        None => (trimmed, None),
    };
    let line = line_str.parse::<usize>().ok().filter(|&n| n > 0)?;
    let col = match col_str {
        Some(c) if !c.is_empty() => Some(c.parse::<usize>().ok().filter(|&n| n > 0)?),
        _ => None,
    };
    Some((line, col))
}

#[cfg(test)]
mod tests {
    use super::parse_goto_target;

    #[test]
    fn parses_line_and_optional_column_targets() {
        assert_eq!(parse_goto_target("42"), Some((42, None)));
        assert_eq!(parse_goto_target("  42:10 "), Some((42, Some(10))));
        assert_eq!(parse_goto_target("L128"), Some((128, None)));
        assert_eq!(parse_goto_target(":7:3"), Some((7, Some(3))));
        assert_eq!(parse_goto_target("0"), None);
        assert_eq!(parse_goto_target("12:0"), None);
        assert_eq!(parse_goto_target(""), None);
        assert_eq!(parse_goto_target("abc"), None);
    }
}
