//! Reusable UI component library for `GitRust`:
//! - Virtualized `uniform_list` helpers (`virtual_list`)
//! - Isolated `HoveredHintBar` bottom status bar (`status_bar`)
//! - Command Palette, Repo/Branch Quick-Switch Popovers, Context Menu & Confirmation Dialogs
//!   (`overlays`)

#[cfg(feature = "gui")]
pub(crate) mod commit_composer;
#[cfg(feature = "gui")]
pub(crate) mod markdown_preview;
#[cfg(feature = "gui")]
pub(crate) mod modal;
#[cfg(feature = "gui")]
pub(crate) mod notice_log_dialog;
pub mod overlays;
#[cfg(feature = "gui")]
pub(crate) mod quick_picker;
pub mod status_bar;
pub mod ui_icons;
pub mod virtual_list;
