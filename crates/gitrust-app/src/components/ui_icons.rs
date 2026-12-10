//! Crisp, GPU-atlas-cached vector SVG icons for `GitRust`.
//!
//! Uses GPUI's native `svg()` element backed by [`EmbeddedSvgAssets`]. Each SVG is rasterized
//! once via `resvg` into GPUI's monochrome GPU sprite atlas and drawn as a single textured quad
//! (< 1µs/icon, zero per-frame CPU path tessellation), keeping window dragging and scrolling at
//! native 120Hz+ frame rates.

#[cfg(feature = "gui")]
use std::borrow::Cow;

#[cfg(feature = "gui")]
use gpui::{AssetSource, Hsla, IntoElement, Result, SharedString, Styled, img, px, svg};

/// Virtual asset path for the embedded full-color `GitRust` application logo PNG.
pub const APP_LOGO_ASSET_PATH: &str = "brand/gitrust-logo.png";

#[cfg(feature = "gui")]
const APP_LOGO_PNG_BYTES: &[u8] = include_bytes!("../../assets/gitrust-logo.png");

/// Semantic vector SVG icon set for `GitRust`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiIcon {
    GitBranch,
    Folder,
    File,
    FileCode,
    PullRequest,
    Settings,
    Repo,
    Changes,
    Worktree,
    Stash,
    Refresh,
    ArrowDown,
    ArrowUp,
    ArrowLeft,
    ArrowRight,
    Copy,
    Search,
    SidebarToggle,
    DetachRight,
    AttachLeft,
    ChevronDown,
    ChevronRight,
    Star,
    StarFilled,
    Info,
    Warning,
    Close,
    Check,
    ExternalLink,
    MoreDots,
    Download,
    Undo,
    SyncArrows,
    WindowMinimize,
    WindowMaximize,
    WindowRestore,
    WindowClose,
}

impl UiIcon {
    /// Static virtual asset path resolved by [`EmbeddedSvgAssets`].
    pub const fn asset_path(self) -> &'static str {
        match self {
            Self::GitBranch => "icons/git-branch.svg",
            Self::Folder => "icons/folder.svg",
            Self::File => "icons/file.svg",
            Self::FileCode => "icons/file-code.svg",
            Self::PullRequest => "icons/pull-request.svg",
            Self::Settings => "icons/settings.svg",
            Self::Repo => "icons/repo.svg",
            Self::Changes => "icons/changes.svg",
            Self::Worktree => "icons/worktree.svg",
            Self::Stash => "icons/stash.svg",
            Self::Refresh => "icons/refresh.svg",
            Self::ArrowDown => "icons/arrow-down.svg",
            Self::ArrowUp => "icons/arrow-up.svg",
            Self::ArrowLeft => "icons/arrow-left.svg",
            Self::ArrowRight => "icons/arrow-right.svg",
            Self::Copy => "icons/copy.svg",
            Self::Search => "icons/search.svg",
            Self::SidebarToggle => "icons/sidebar-toggle.svg",
            Self::DetachRight => "icons/detach-right.svg",
            Self::AttachLeft => "icons/attach-left.svg",
            Self::ChevronDown => "icons/chevron-down.svg",
            Self::ChevronRight => "icons/chevron-right.svg",
            Self::Star => "icons/star.svg",
            Self::StarFilled => "icons/star-filled.svg",
            Self::Info => "icons/info.svg",
            Self::Warning => "icons/warning.svg",
            Self::Close => "icons/close.svg",
            Self::Check => "icons/check.svg",
            Self::ExternalLink => "icons/external-link.svg",
            Self::MoreDots => "icons/more-dots.svg",
            Self::Download => "icons/download.svg",
            Self::Undo => "icons/undo.svg",
            Self::SyncArrows => "icons/sync-arrows.svg",
            Self::WindowMinimize => "icons/window-minimize.svg",
            Self::WindowMaximize => "icons/window-maximize.svg",
            Self::WindowRestore => "icons/window-restore.svg",
            Self::WindowClose => "icons/window-close.svg",
        }
    }
}

/// Zero-allocation static SVG asset provider registered on `gpui::Application::with_assets`.
#[derive(Debug, Default, Clone, Copy)]
pub struct EmbeddedSvgAssets;

#[cfg(feature = "gui")]
impl AssetSource for EmbeddedSvgAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == APP_LOGO_ASSET_PATH {
            return Ok(Some(Cow::Borrowed(APP_LOGO_PNG_BYTES)));
        }
        Ok(svg_bytes_for_path(path).map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// Renders the embedded full-color `GitRust` application logo at `size_px × size_px`.
#[cfg(feature = "gui")]
pub fn render_app_logo(size_px: f32) -> impl IntoElement {
    img(APP_LOGO_ASSET_PATH)
        .size(px(size_px))
        .rounded(px((size_px * 0.22).round()))
        .flex_shrink_0()
}

/// Renders a crisp GPU-atlas-cached `size_px × size_px` SVG icon tinted with `color`.
#[cfg(feature = "gui")]
pub fn render_ui_icon(icon: UiIcon, size_px: f32, color: impl Into<Hsla>) -> impl IntoElement {
    svg()
        .path(icon.asset_path())
        .size(px(size_px))
        .text_color(color.into())
        .flex_shrink_0()
}

/// Returns static UTF-8 SVG markup bytes for an embedded icon path.
///
/// Note: GPUI's `SvgRenderer` rasterizes monochrome SVGs via `resvg` into an alpha sprite atlas
/// and tints them with `.text_color(...)`, so every path uses explicit `#000000` stroke/fill.
#[cfg(feature = "gui")]
#[allow(clippy::too_many_lines)]
fn svg_bytes_for_path(path: &str) -> Option<&'static [u8]> {
    let markup: &'static str = match path {
        "icons/git-branch.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="6" y1="3" x2="6" y2="15"/><circle cx="18" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M18 9a9 9 0 0 1-9 9"/></svg>"##
        }
        "icons/folder.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 20h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.93a2 2 0 0 1-1.66-.9l-.82-1.2A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13c0 1.1.9 2 2 2Z"/></svg>"##
        }
        "icons/file.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M4 1.5h5l3 3V14H4zM9 1.5v3h3M6 8h4m-4 2.5h4"/></svg>"##
        }
        "icons/file-code.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 1.5h6l4 4V14H3zM9 1.5v4h4M6.5 8 5 9.5 6.5 11m3-3 1.5 1.5L9.5 11"/></svg>"##
        }
        "icons/pull-request.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="18" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><path d="M13 6h3a2 2 0 0 1 2 2v7"/><line x1="6" y1="9" x2="6" y2="21"/></svg>"##
        }
        "icons/settings.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="21" x2="4" y2="14"/><line x1="4" y1="10" x2="4" y2="3"/><line x1="12" y1="21" x2="12" y2="12"/><line x1="12" y1="8" x2="12" y2="3"/><line x1="20" y1="21" x2="20" y2="16"/><line x1="20" y1="12" x2="20" y2="3"/><line x1="2" y1="14" x2="6" y2="14"/><line x1="10" y1="8" x2="14" y2="8"/><line x1="18" y1="16" x2="22" y2="16"/></svg>"##
        }
        "icons/repo.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 19.5v-15A2.5 2.5 0 0 1 6.5 2H19a1 1 0 0 1 1 1v18a1 1 0 0 1-1 1H6.5a1 1 0 0 1 0-5H20"/></svg>"##
        }
        "icons/changes.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v14"/><path d="M5 10h14"/><path d="M5 21h14"/></svg>"##
        }
        "icons/worktree.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="16" y="16" width="6" height="6" rx="1"/><rect x="2" y="16" width="6" height="6" rx="1"/><rect x="9" y="2" width="6" height="6" rx="1"/><path d="M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3"/><path d="M12 12V8"/></svg>"##
        }
        "icons/stash.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="20" height="5" x="2" y="3" rx="1"/><path d="M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8"/><path d="M10 12h4"/></svg>"##
        }
        "icons/refresh.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16"/><path d="M16 16h5v5"/></svg>"##
        }
        "icons/arrow-down.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14"/><path d="m19 12-7 7-7-7"/></svg>"##
        }
        "icons/arrow-up.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 12 7-7 7 7"/><path d="M12 19V5"/></svg>"##
        }
        "icons/arrow-left.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m12 19-7-7 7-7"/><path d="M19 12H5"/></svg>"##
        }
        "icons/arrow-right.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/><path d="m12 5 7 7-7 7"/></svg>"##
        }
        "icons/copy.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></svg>"##
        }
        "icons/search.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/></svg>"##
        }
        "icons/sidebar-toggle.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/></svg>"##
        }
        "icons/detach-right.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17 12H3"/><path d="m11 18 6-6-6-6"/><path d="M21 5v14"/></svg>"##
        }
        "icons/attach-left.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7 12h14"/><path d="m13 18-6-6 6-6"/><path d="M3 5v14"/></svg>"##
        }
        "icons/chevron-down.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"##
        }
        "icons/chevron-right.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="m9 18 6-6-6-6"/></svg>"##
        }
        "icons/star.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>"##
        }
        "icons/star-filled.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000000" stroke="#000000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>"##
        }
        "icons/info.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 16v-4"/><path d="M12 8h.01"/></svg>"##
        }
        "icons/warning.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z"/><path d="M12 9v4"/><path d="M12 17h.01"/></svg>"##
        }
        "icons/close.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>"##
        }
        "icons/check.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M20 6 9 17l-5-5"/></svg>"##
        }
        "icons/external-link.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/></svg>"##
        }
        "icons/more-dots.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#000000"><circle cx="5" cy="12" r="2"/><circle cx="12" cy="12" r="2"/><circle cx="19" cy="12" r="2"/></svg>"##
        }
        "icons/download.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>"##
        }
        "icons/undo.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7v6h6"/><path d="M21 17a9 9 0 0 0-9-9 9 9 0 0 0-6 2.3L3 13"/></svg>"##
        }
        "icons/sync-arrows.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m17 2 4 4-4 4"/><path d="M3 6h18"/><path d="m7 22-4-4 4-4"/><path d="M21 18H3"/></svg>"##
        }
        "icons/window-minimize.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.35" stroke-linecap="round"><line x1="3" y1="8.5" x2="13" y2="8.5"/></svg>"##
        }
        "icons/window-maximize.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.3" stroke-linejoin="round"><rect x="3.5" y="3.5" width="9" height="9" rx="1"/></svg>"##
        }
        "icons/window-restore.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.3" stroke-linejoin="round"><rect x="3" y="5" width="8" height="8" rx="1"/><path d="M5.5 5V3.5a1 1 0 0 1 1-1H12a1 1 0 0 1 1 1V9a1 1 0 0 1-1 1h-1"/></svg>"##
        }
        "icons/window-close.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.35" stroke-linecap="round"><line x1="4" y1="4" x2="12" y2="12"/><line x1="12" y1="4" x2="4" y2="12"/></svg>"##
        }
        _ => return None,
    };
    Some(markup.as_bytes())
}
