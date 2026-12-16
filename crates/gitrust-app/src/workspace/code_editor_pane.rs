//! Isolated `CodeEditorPane` GPUI entity for the built-in Project Explorer code editor,
//! find/replace bar, go-to-line input, and split/preview Markdown surface.
//!
//! Editing code, typing in Find/Go-To-Line inputs, or receiving debounced Markdown preview updates
//! notifies ONLY `CodeEditorPane` so the top bar, activity rail, sidebar, project tree, and
//! inspector do not repaint on every keystroke.

#[cfg(feature = "gui")]
use gpui::{
    Context, Entity, IntoElement, Render, Subscription, WeakEntity, Window, div,
};

#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;
#[cfg(feature = "gui")]
use crate::workspace::model::CenterTab;

/// Dedicated GPUI view entity for the Project Explorer code editor & Markdown preview pane.
#[cfg(feature = "gui")]
pub(crate) struct CodeEditorPane {
    workspace: WeakEntity<CockpitWorkspace>,
    _ws_sub: Subscription,
}

#[cfg(feature = "gui")]
impl CodeEditorPane {
    pub(crate) fn new(workspace: &Entity<CockpitWorkspace>, cx: &mut Context<Self>) -> Self {
        let ws_sub = cx.observe(workspace, |_, ws, cx| {
            if ws.read(cx).center_tab == CenterTab::FileViewer {
                cx.notify();
            }
        });
        Self {
            workspace: workspace.downgrade(),
            _ws_sub: ws_sub,
        }
    }
}

#[cfg(feature = "gui")]
impl Render for CodeEditorPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(ws) = self.workspace.upgrade() else {
            return div().into_any_element();
        };
        ws.update(cx, |ws, cx| {
            ws.render_code_editor_pane_body(cx).into_any_element()
        })
    }
}
