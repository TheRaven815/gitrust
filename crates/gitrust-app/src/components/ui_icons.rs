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
    FolderOpen,
    File,
    FileCode,
    FileRust,
    FileScript,
    FilePython,
    FileMarkup,
    FileStyle,
    FileJson,
    FileConfig,
    FileDocker,
    FileDatabase,
    FileMarkdown,
    FileDocument,
    FileTerminal,
    FileImage,
    FileArchive,
    FileLock,
    FileGit,
    FileBinary,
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
            Self::FolderOpen => "icons/folder-open.svg",
            Self::File => "icons/file.svg",
            Self::FileCode => "icons/file-code.svg",
            Self::FileRust => "icons/file-rust.svg",
            Self::FileScript => "icons/file-script.svg",
            Self::FilePython => "icons/file-python.svg",
            Self::FileMarkup => "icons/file-markup.svg",
            Self::FileStyle => "icons/file-style.svg",
            Self::FileJson => "icons/file-json.svg",
            Self::FileConfig => "icons/file-config.svg",
            Self::FileDocker => "icons/file-docker.svg",
            Self::FileDatabase => "icons/file-database.svg",
            Self::FileMarkdown => "icons/file-markdown.svg",
            Self::FileDocument => "icons/file-document.svg",
            Self::FileTerminal => "icons/file-terminal.svg",
            Self::FileImage => "icons/file-image.svg",
            Self::FileArchive => "icons/file-archive.svg",
            Self::FileLock => "icons/file-lock.svg",
            Self::FileGit => "icons/file-git.svg",
            Self::FileBinary => "icons/file-binary.svg",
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

    /// Resolves the open or closed folder icon variant.
    pub const fn for_folder(expanded: bool) -> Self {
        if expanded {
            Self::FolderOpen
        } else {
            Self::Folder
        }
    }

    /// Resolves the semantic file-type SVG icon for a repository path.
    pub fn for_file_path(path: &str) -> Self {
        let p = std::path::Path::new(path);
        let file_name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(path)
            .to_ascii_lowercase();

        match file_name.as_str() {
            "cargo.toml" => return Self::FileRust,
            "cargo.lock" => return Self::FileLock,
            "dockerfile"
            | "containerfile"
            | "docker-compose.yml"
            | "docker-compose.yaml"
            | "compose.yml"
            | "compose.yaml" => return Self::FileDocker,
            "readme.md" | "readme" | "changelog.md" | "roadmap.md" => return Self::FileMarkdown,
            _ => {}
        }

        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();

        match ext.as_str() {
            "rs" => return Self::FileRust,
            "ts" | "mts" | "cts" | "tsx" | "js" | "mjs" | "cjs" | "jsx" => {
                return Self::FileScript;
            }
            "py" | "pyi" | "pyw" => return Self::FilePython,
            "css" | "scss" | "sass" | "less" => return Self::FileStyle,
            "json" | "jsonc" | "json5" => return Self::FileJson,
            "md" | "mdx" | "markdown" => return Self::FileMarkdown,
            _ => {}
        }

        let spec = crate::icons::icon_for_path(path);
        match spec.shape {
            crate::icons::IconShape::Code => Self::FileCode,
            crate::icons::IconShape::Config => Self::FileConfig,
            crate::icons::IconShape::Markup => Self::FileMarkup,
            crate::icons::IconShape::Data => Self::FileDatabase,
            crate::icons::IconShape::Image => Self::FileImage,
            crate::icons::IconShape::Archive => Self::FileArchive,
            crate::icons::IconShape::Document if spec.badge == "FL" => Self::File,
            crate::icons::IconShape::Document => Self::FileDocument,
            crate::icons::IconShape::Terminal => Self::FileTerminal,
            crate::icons::IconShape::Lock => Self::FileLock,
            crate::icons::IconShape::Git => Self::FileGit,
            crate::icons::IconShape::FolderClosed => Self::Folder,
            crate::icons::IconShape::FolderOpen => Self::FolderOpen,
            crate::icons::IconShape::Binary => Self::FileBinary,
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
        "icons/folder-open.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/></svg>"##
        }
        "icons/file.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M4 1.5h5l3 3V14H4zM9 1.5v3h3"/></svg>"##
        }
        "icons/file-code.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><path d="M3 1.5h6l4 4V14H3zM9 1.5v4h4M6.5 8 5 9.5 6.5 11m3-3 1.5 1.5L9.5 11"/></svg>"##
        }
        "icons/file-rust.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="3.6"/><circle cx="8" cy="8" r="1.3"/><path d="M8 1.8v1.6M8 12.6v1.6M1.8 8h1.6M12.6 8h1.6M3.6 3.6l1.1 1.1M11.3 11.3l1.1 1.1M12.4 3.6l-1.1 1.1M4.7 11.3l-1.1 1.1"/></svg>"##
        }
        "icons/file-script.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2" width="12" height="12" rx="2"/><path d="M5.2 6.2h2.6M6.5 6.2v4.6M10.8 6.4c-.9-.4-2 .1-2 1.1 0 1.4 2.2 1.1 2.2 2.4 0 1-.9 1.3-2.1 1"/></svg>"##
        }
        "icons/file-python.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><path d="M5 4.2A2.2 2.2 0 0 1 7.2 2h1.6A2.2 2.2 0 0 1 11 4.2V6a1.5 1.5 0 0 1-1.5 1.5H5.5A1.5 1.5 0 0 0 4 9v1.2A1.8 1.8 0 0 0 5.8 12H8"/><path d="M11 11.8A2.2 2.2 0 0 1 8.8 14H7.2A2.2 2.2 0 0 1 5 11.8V10a1.5 1.5 0 0 1 1.5-1.5h4A1.5 1.5 0 0 0 12 7V5.8A1.8 1.8 0 0 0 10.2 4H8"/></svg>"##
        }
        "icons/file-markup.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><path d="M5 4.5 1.8 8 5 11.5M11 4.5 14.2 8 11 11.5M9.2 3.2 6.8 12.8"/></svg>"##
        }
        "icons/file-style.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M6.2 2.5 4.8 13.5M11.2 2.5 9.8 13.5M2.8 6h10.8M2.4 10h10.8"/></svg>"##
        }
        "icons/file-json.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 2.5c-1.2 0-1.6.7-1.6 1.7v2.1c0 .9-.6 1.5-1.4 1.7.8.2 1.4.8 1.4 1.7v2.1c0 1 .4 1.7 1.6 1.7"/><path d="M10.5 2.5c1.2 0 1.6.7 1.6 1.7v2.1c0 .9.6 1.5 1.4 1.7-.8.2-1.4.8-1.4 1.7v2.1c0 1-.4 1.7-1.6 1.7"/></svg>"##
        }
        "icons/file-config.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 4.5h3.5M10 4.5h3.5M2.5 8h7.5M13.5 8h0M2.5 11.5h2M8.5 11.5h5"/><circle cx="8" cy="4.5" r="1.5"/><circle cx="11.5" cy="8" r="1.5"/><circle cx="6.5" cy="11.5" r="1.5"/></svg>"##
        }
        "icons/file-docker.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="6.2" width="2.5" height="2.2"/><rect x="6.2" y="6.2" width="2.5" height="2.2"/><rect x="9.4" y="6.2" width="2.5" height="2.2"/><rect x="6.2" y="3.3" width="2.5" height="2.2"/><path d="M1.8 9.2h12.4c-.3 2.5-2.3 4.1-5.6 4.1H6.5c-2.8 0-4.4-1.5-4.7-4.1Z"/></svg>"##
        }
        "icons/file-database.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="8" cy="3.8" rx="5" ry="2"/><path d="M3 3.8v8.4c0 1.1 2.2 2 5 2s5-.9 5-2V3.8"/><path d="M3 8c0 1.1 2.2 2 5 2s5-.9 5-2"/></svg>"##
        }
        "icons/file-markdown.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><rect x="1.8" y="3" width="12.4" height="10" rx="1.6"/><path d="M4 10.5v-5l2 2.5 2-2.5v5M11.2 5.5v5m0 0-1.4-1.5m1.4 1.5 1.4-1.5"/></svg>"##
        }
        "icons/file-document.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 1.5h5.5l3.5 3.5V14h-9zM9 1.5V5h3.5M5.5 7.8h5M5.5 10.3h5M5.5 12.2h3"/></svg>"##
        }
        "icons/file-terminal.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><rect x="1.8" y="2.5" width="12.4" height="11" rx="1.8"/><path d="m4.5 6.2 2.2 2-2.2 2M8.2 10.2h3.2"/></svg>"##
        }
        "icons/file-image.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="12" height="11" rx="1.6"/><circle cx="5.7" cy="6" r="1.1"/><path d="m2.5 11.8 3.2-3.1 2.4 2.3 1.9-1.9 3.5 3.4"/></svg>"##
        }
        "icons/file-archive.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="12" height="3" rx="0.8"/><path d="M3 5.5v7.5a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1V5.5"/><path d="M8 5.5v4.5M6.7 8.5h2.6"/></svg>"##
        }
        "icons/file-lock.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><rect x="3.2" y="7.2" width="9.6" height="6.8" rx="1.4"/><path d="M5.5 7.2V5.3a2.5 2.5 0 0 1 5 0v1.9"/><circle cx="8" cy="10.6" r="0.8"/></svg>"##
        }
        "icons/file-git.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2 14 8l-6 6-6-6 6-6Z"/><circle cx="8" cy="6.2" r="1"/><circle cx="8" cy="10.4" r="1"/><circle cx="10.6" cy="8.2" r="1"/><path d="M8 7.2v2.2M8.8 6.8l1.1.8"/></svg>"##
        }
        "icons/file-binary.svg" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000000" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="8" height="8" rx="1.2"/><path d="M6.2 1.8V4M9.8 1.8V4M6.2 12v2.2M9.8 12v2.2M1.8 6.2H4M1.8 9.8H4M12 6.2h2.2M12 9.8h2.2M6.8 6.8h2.4v2.4H6.8z"/></svg>"##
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_diverse_paths_to_distinct_file_icons() {
        assert_eq!(UiIcon::for_folder(false), UiIcon::Folder);
        assert_eq!(UiIcon::for_folder(true), UiIcon::FolderOpen);
        assert_eq!(UiIcon::for_file_path("src/main.rs"), UiIcon::FileRust);
        assert_eq!(UiIcon::for_file_path("Cargo.toml"), UiIcon::FileRust);
        assert_eq!(UiIcon::for_file_path("Cargo.lock"), UiIcon::FileLock);
        assert_eq!(UiIcon::for_file_path("web/App.tsx"), UiIcon::FileScript);
        assert_eq!(UiIcon::for_file_path("scripts/run.py"), UiIcon::FilePython);
        assert_eq!(UiIcon::for_file_path("index.html"), UiIcon::FileMarkup);
        assert_eq!(UiIcon::for_file_path("styles/app.scss"), UiIcon::FileStyle);
        assert_eq!(UiIcon::for_file_path("data/schema.json"), UiIcon::FileJson);
        assert_eq!(UiIcon::for_file_path("config.toml"), UiIcon::FileConfig);
        assert_eq!(UiIcon::for_file_path("Dockerfile"), UiIcon::FileDocker);
        assert_eq!(UiIcon::for_file_path("db/init.sql"), UiIcon::FileDatabase);
        assert_eq!(UiIcon::for_file_path("README.md"), UiIcon::FileMarkdown);
        assert_eq!(UiIcon::for_file_path("LICENSE"), UiIcon::FileDocument);
        assert_eq!(UiIcon::for_file_path("build.ps1"), UiIcon::FileTerminal);
        assert_eq!(UiIcon::for_file_path("docs/logo.png"), UiIcon::FileImage);
        assert_eq!(UiIcon::for_file_path("dist/app.zip"), UiIcon::FileArchive);
        assert_eq!(UiIcon::for_file_path(".gitignore"), UiIcon::FileGit);
        assert_eq!(UiIcon::for_file_path("out/mod.wasm"), UiIcon::FileBinary);
        assert_eq!(UiIcon::for_file_path("unknown.zzz"), UiIcon::File);
    }

    #[cfg(feature = "gui")]
    #[test]
    fn every_file_and_folder_icon_has_embedded_svg_markup() {
        for icon in [
            UiIcon::Folder,
            UiIcon::FolderOpen,
            UiIcon::File,
            UiIcon::FileCode,
            UiIcon::FileRust,
            UiIcon::FileScript,
            UiIcon::FilePython,
            UiIcon::FileMarkup,
            UiIcon::FileStyle,
            UiIcon::FileJson,
            UiIcon::FileConfig,
            UiIcon::FileDocker,
            UiIcon::FileDatabase,
            UiIcon::FileMarkdown,
            UiIcon::FileDocument,
            UiIcon::FileTerminal,
            UiIcon::FileImage,
            UiIcon::FileArchive,
            UiIcon::FileLock,
            UiIcon::FileGit,
            UiIcon::FileBinary,
        ] {
            let bytes = svg_bytes_for_path(icon.asset_path())
                .unwrap_or_else(|| panic!("missing embedded svg for {icon:?}"));
            let text = std::str::from_utf8(bytes).expect("utf-8 svg");
            assert!(text.starts_with("<svg ") && text.ends_with("</svg>"));
        }
    }
}
