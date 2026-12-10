//! `gitrust-app` — GPU-accelerated native Rust desktop Git client UI library powered by GPUI.
//!
//! Exposes the design token/theme system, reusable component library (`TextField`,
//! `HoveredHintBar`, virtualized lists, Command Palette, popovers, dialogs, vector file icons),
//! platform keymap, and the 3-column cockpit workspace.

#![cfg_attr(test, allow(unknown_lints, clippy::assert_is_empty))]

pub mod a11y;
pub mod app_menu;
pub mod components;
pub mod fuzzy;
pub mod icons;
pub mod keymap;
pub mod strings;
pub mod text_buffer;
pub mod text_field;
pub mod theme;
pub mod workspace;
