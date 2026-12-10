//! Reusable UI component library for `GitRust`:
//! - Virtualized `uniform_list` helpers (`virtual_list`)
//! - Isolated `HoveredHintBar` bottom status bar (`status_bar`)
//! - Command Palette, Repo/Branch Quick-Switch Popovers, Context Menu & Confirmation Dialogs
//!   (`overlays`)

#[cfg(feature = "gui")]
pub(crate) mod markdown_preview;
pub mod overlays;
pub mod status_bar;
pub mod ui_icons;
pub mod virtual_list;
