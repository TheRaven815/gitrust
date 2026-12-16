//! Domain-grouped modal dialog renderers (`worktree`, `rebase`, `git`).

mod git;
mod rebase;
mod worktree;

#[cfg(feature = "gui")]
use gpui::{AnyElement, Context};

#[cfg(feature = "gui")]
use gitrust_core::{Locale, active_locale};

#[cfg(feature = "gui")]
use crate::components::overlays::ActiveOverlay;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    /// Renders advanced Git operation modal overlays by delegating to domain-specific modules.
    pub(crate) fn render_advanced_modal(
        &self,
        overlay: &ActiveOverlay,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let is_tr = active_locale() == Locale::Tr;
        Self::render_worktree_and_repo_modal(overlay, is_tr, cx)
            .or_else(|| Self::render_rebase_and_merge_modal(overlay, is_tr, cx))
            .or_else(|| self.render_git_op_modal(overlay, is_tr, cx))
    }
}
