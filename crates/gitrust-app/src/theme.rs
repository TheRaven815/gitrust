//! Lock-free atomic theme manager, 5-level semantic color tokens, 3-tone Diff palette,
//! 8-color commit graph palette, deterministic author avatars, and UI scale/typography settings.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use gitrust_core::{AppPreferences, PreferencesStore, ThemeMode};

/// Packed `0xRRGGBBAA` color token that works both headlessly (in unit tests) and directly with
/// GPUI's `rgba(...)` / `Hsla` rendering primitives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ColorToken(pub u32);

impl ColorToken {
    /// Constructs an opaque `ColorToken` from a `0xRRGGBB` hex literal.
    pub const fn rgb(hex: u32) -> Self {
        Self((hex << 8) | 0xFF)
    }

    /// Constructs a translucent `ColorToken` from a `0xRRGGBB` hex literal and `0..=255` alpha.
    pub const fn rgba(hex: u32, alpha: u8) -> Self {
        Self((hex << 8) | (alpha as u32))
    }

    /// Returns `(r, g, b, a)` channels as `u8`.
    pub const fn components(self) -> (u8, u8, u8, u8) {
        (
            ((self.0 >> 24) & 0xFF) as u8,
            ((self.0 >> 16) & 0xFF) as u8,
            ((self.0 >> 8) & 0xFF) as u8,
            (self.0 & 0xFF) as u8,
        )
    }

    /// Relative luminance approximation (`0.0..=1.0`) for automated contrast checks in tests.
    pub fn relative_luminance(self) -> f32 {
        let (r, g, b, _) = self.components();
        let lin = |c: u8| {
            let s = f32::from(c) / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    /// WCAG 2.1 contrast ratio between two opaque colors (`1.0..=21.0`).
    pub fn contrast_ratio(self, other: Self) -> f32 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// Converts into GPUI's `Rgba` color type.
    #[cfg(feature = "gui")]
    pub fn gpui(self) -> gpui::Rgba {
        gpui::rgba(self.0)
    }

    /// Converts into GPUI's `Hsla` color type.
    #[cfg(feature = "gui")]
    pub fn hsla(self) -> gpui::Hsla {
        gpui::rgba(self.0).into()
    }
}

/// Concrete resolved polarity after applying `ThemeMode` against the OS appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolvedTheme {
    Dark,
    Light,
}

impl ResolvedTheme {
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }
}

/// 3-tone Diff color palette (modified blue, added green, deleted rose/red + gutter, hunk header,
/// and overview ruler).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffPalette {
    pub mod_line_bg: ColorToken,
    pub mod_word_bg: ColorToken,
    pub mod_gutter: ColorToken,
    pub mod_ruler: ColorToken,

    pub add_line_bg: ColorToken,
    pub add_word_bg: ColorToken,
    pub add_gutter: ColorToken,
    pub add_ruler: ColorToken,

    pub del_line_bg: ColorToken,
    pub del_word_bg: ColorToken,
    pub del_gutter: ColorToken,
    pub del_ruler: ColorToken,

    pub gutter_bg: ColorToken,
    pub gutter_text: ColorToken,
    pub hunk_bg: ColorToken,
    pub hunk_text: ColorToken,
    pub ruler_bg: ColorToken,
}

/// Full semantic color token set for `GitRust`'s 5-level surface architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub resolved: ResolvedTheme,

    // 5-level surface hierarchy
    pub chrome: ColorToken,
    pub rail_bg: ColorToken,
    pub sidebar_bg: ColorToken,
    pub panel: ColorToken,
    pub card: ColorToken,
    pub popup: ColorToken,
    pub border: ColorToken,
    pub border_strong: ColorToken,

    // Text & interaction states
    pub text: ColorToken,
    pub muted: ColorToken,
    pub subtle: ColorToken,
    pub hover: ColorToken,
    pub select_soft: ColorToken,
    pub active: ColorToken,
    pub active_border: ColorToken,
    /// High-visibility keyboard focus ring token (`Tab` / `Shift+Tab` accessibility).
    pub focus_ring: ColorToken,

    // Semantic accents
    pub primary: ColorToken,
    pub primary_text: ColorToken,
    pub success: ColorToken,
    pub warning: ColorToken,
    pub danger: ColorToken,
    pub remote: ColorToken,

    // Specialized domain palettes
    pub diff: DiffPalette,
    pub graph_lanes: [ColorToken; 8],
    pub avatar_colors: [ColorToken; 10],
}

/// Dark theme: cool slate/charcoal 5-level depth + emerald/teal accents.
pub const DARK_PALETTE: ThemePalette = ThemePalette {
    resolved: ResolvedTheme::Dark,

    chrome: ColorToken::rgb(0x0D_11_17),
    rail_bg: ColorToken::rgb(0x0A_0E_14),
    sidebar_bg: ColorToken::rgb(0x11_16_1F),
    panel: ColorToken::rgb(0x15_1B_26),
    card: ColorToken::rgb(0x1B_23_31),
    popup: ColorToken::rgb(0x20_29_3A),
    border: ColorToken::rgb(0x26_31_44),
    border_strong: ColorToken::rgb(0x37_46_5F),

    text: ColorToken::rgb(0xE6_ED_F3),
    muted: ColorToken::rgb(0x94_A3_B8),
    subtle: ColorToken::rgb(0x64_74_8B),
    hover: ColorToken::rgba(0x94_A3_B8, 0x1A),
    select_soft: ColorToken::rgba(0x10_B9_81, 0x22),
    active: ColorToken::rgba(0x10_B9_81, 0x33),
    active_border: ColorToken::rgb(0x10_B9_81),
    focus_ring: ColorToken::rgb(0x38_BD_F8),

    primary: ColorToken::rgb(0x10_B9_81),
    primary_text: ColorToken::rgb(0x04_1E_15),
    success: ColorToken::rgb(0x34_D3_99),
    warning: ColorToken::rgb(0xFB_BF_24),
    danger: ColorToken::rgb(0xFB_71_85),
    remote: ColorToken::rgb(0x38_BD_F8),

    diff: DiffPalette {
        mod_line_bg: ColorToken::rgba(0x38_BD_F8, 0x1C),
        mod_word_bg: ColorToken::rgba(0x38_BD_F8, 0x42),
        mod_gutter: ColorToken::rgb(0x38_BD_F8),
        mod_ruler: ColorToken::rgb(0x38_BD_F8),

        add_line_bg: ColorToken::rgba(0x10_B9_81, 0x1F),
        add_word_bg: ColorToken::rgba(0x10_B9_81, 0x4A),
        add_gutter: ColorToken::rgb(0x34_D3_99),
        add_ruler: ColorToken::rgb(0x10_B9_81),

        del_line_bg: ColorToken::rgba(0xF4_3F_5E, 0x22),
        del_word_bg: ColorToken::rgba(0xF4_3F_5E, 0x4E),
        del_gutter: ColorToken::rgb(0xFB_71_85),
        del_ruler: ColorToken::rgb(0xF4_3F_5E),

        gutter_bg: ColorToken::rgb(0x11_16_1F),
        gutter_text: ColorToken::rgb(0x64_74_8B),
        hunk_bg: ColorToken::rgb(0x19_23_34),
        hunk_text: ColorToken::rgb(0x7D_D3_FC),
        ruler_bg: ColorToken::rgb(0x0E_13_1B),
    },

    // 8 high-contrast commit graph lane colors
    graph_lanes: [
        ColorToken::rgb(0x10_B9_81), // Emerald (primary / main)
        ColorToken::rgb(0x38_BD_F8), // Sky cyan
        ColorToken::rgb(0xF5_9E_0B), // Amber
        ColorToken::rgb(0xC0_84_FC), // Violet
        ColorToken::rgb(0xFB_71_85), // Rose
        ColorToken::rgb(0x2D_D4_BF), // Teal
        ColorToken::rgb(0x81_8C_F8), // Indigo
        ColorToken::rgb(0xFB_92_3C), // Orange
    ],

    // 10 deterministic author avatar hues
    avatar_colors: [
        ColorToken::rgb(0x05_96_69),
        ColorToken::rgb(0x02_84_C7),
        ColorToken::rgb(0x7C_3A_ED),
        ColorToken::rgb(0xD9_77_06),
        ColorToken::rgb(0xE1_1D_48),
        ColorToken::rgb(0x0D_94_88),
        ColorToken::rgb(0x4F_46_E5),
        ColorToken::rgb(0xC0_26_D3),
        ColorToken::rgb(0xEA_58_0C),
        ColorToken::rgb(0x25_63_EB),
    ],
};

/// Light theme: crisp cool white/slate 5-level hierarchy + deep emerald accents.
pub const LIGHT_PALETTE: ThemePalette = ThemePalette {
    resolved: ResolvedTheme::Light,

    chrome: ColorToken::rgb(0xE8_EE_F5),
    rail_bg: ColorToken::rgb(0xE2_E8_F0),
    sidebar_bg: ColorToken::rgb(0xF3_F6_FA),
    panel: ColorToken::rgb(0xFF_FF_FF),
    card: ColorToken::rgb(0xF8_FA_FC),
    popup: ColorToken::rgb(0xFF_FF_FF),
    border: ColorToken::rgb(0xD7_E0_EA),
    border_strong: ColorToken::rgb(0xB6_C4_D6),

    text: ColorToken::rgb(0x0F_17_2A),
    muted: ColorToken::rgb(0x47_55_69),
    subtle: ColorToken::rgb(0x64_74_8B),
    hover: ColorToken::rgba(0x0F_17_2A, 0x0F),
    select_soft: ColorToken::rgba(0x05_96_69, 0x1A),
    active: ColorToken::rgba(0x05_96_69, 0x26),
    active_border: ColorToken::rgb(0x05_96_69),
    focus_ring: ColorToken::rgb(0x02_84_C7),

    primary: ColorToken::rgb(0x05_96_69),
    primary_text: ColorToken::rgb(0xFF_FF_FF),
    success: ColorToken::rgb(0x04_78_57),
    warning: ColorToken::rgb(0xB4_53_09),
    danger: ColorToken::rgb(0xBE_12_3C),
    remote: ColorToken::rgb(0x02_84_C7),

    diff: DiffPalette {
        mod_line_bg: ColorToken::rgba(0x02_84_C7, 0x16),
        mod_word_bg: ColorToken::rgba(0x02_84_C7, 0x33),
        mod_gutter: ColorToken::rgb(0x02_84_C7),
        mod_ruler: ColorToken::rgb(0x02_84_C7),

        add_line_bg: ColorToken::rgba(0x05_96_69, 0x18),
        add_word_bg: ColorToken::rgba(0x05_96_69, 0x38),
        add_gutter: ColorToken::rgb(0x05_96_69),
        add_ruler: ColorToken::rgb(0x05_96_69),

        del_line_bg: ColorToken::rgba(0xE1_1D_48, 0x16),
        del_word_bg: ColorToken::rgba(0xE1_1D_48, 0x36),
        del_gutter: ColorToken::rgb(0xE1_1D_48),
        del_ruler: ColorToken::rgb(0xE1_1D_48),

        gutter_bg: ColorToken::rgb(0xF8_FA_FC),
        gutter_text: ColorToken::rgb(0x64_74_8B),
        hunk_bg: ColorToken::rgb(0xEC_F4_FC),
        hunk_text: ColorToken::rgb(0x03_69_A1),
        ruler_bg: ColorToken::rgb(0xF1_F5_F9),
    },

    graph_lanes: [
        ColorToken::rgb(0x05_96_69), // Deep emerald
        ColorToken::rgb(0x02_84_C7), // Ocean blue
        ColorToken::rgb(0xD9_77_06), // Deep amber
        ColorToken::rgb(0x7C_3A_ED), // Royal violet
        ColorToken::rgb(0xE1_1D_48), // Crimson rose
        ColorToken::rgb(0x0D_94_88), // Deep teal
        ColorToken::rgb(0x4F_46_E5), // Indigo
        ColorToken::rgb(0xEA_58_0C), // Burnt orange
    ],

    avatar_colors: [
        ColorToken::rgb(0x04_78_57),
        ColorToken::rgb(0x03_69_A1),
        ColorToken::rgb(0x6D_28_D9),
        ColorToken::rgb(0xB4_53_09),
        ColorToken::rgb(0xBE_12_3C),
        ColorToken::rgb(0x0F_76_6E),
        ColorToken::rgb(0x43_38_CA),
        ColorToken::rgb(0xA2_1C_AF),
        ColorToken::rgb(0xC2_41_0C),
        ColorToken::rgb(0x1D_4E_D8),
    ],
};

/// High-Contrast Dark palette (WCAG AAA >= 7:1 text, >= 4.5:1 borders, bright yellow focus ring).
pub const HIGH_CONTRAST_DARK_PALETTE: ThemePalette = ThemePalette {
    resolved: ResolvedTheme::Dark,

    chrome: ColorToken::rgb(0x00_00_00),
    rail_bg: ColorToken::rgb(0x00_00_00),
    sidebar_bg: ColorToken::rgb(0x05_07_0A),
    panel: ColorToken::rgb(0x00_00_00),
    card: ColorToken::rgb(0x000B_0F16),
    popup: ColorToken::rgb(0x000B_0F16),
    border: ColorToken::rgb(0x7A_8A_A3),
    border_strong: ColorToken::rgb(0xC8_D4_E6),

    text: ColorToken::rgb(0xFF_FF_FF),
    muted: ColorToken::rgb(0xD8_E2_F0),
    subtle: ColorToken::rgb(0xB8_C7_DC),
    hover: ColorToken::rgba(0xFF_FF_FF, 0x24),
    select_soft: ColorToken::rgba(0x22_E5_9C, 0x2B),
    active: ColorToken::rgba(0x22_E5_9C, 0x42),
    active_border: ColorToken::rgb(0x34_F5_B2),
    focus_ring: ColorToken::rgb(0xFF_E6_00),

    primary: ColorToken::rgb(0x34_F5_B2),
    primary_text: ColorToken::rgb(0x00_00_00),
    success: ColorToken::rgb(0x4A_DE_80),
    warning: ColorToken::rgb(0xFD_E0_47),
    danger: ColorToken::rgb(0xFF_7A_93),
    remote: ColorToken::rgb(0x67_E8_F9),

    diff: DARK_PALETTE.diff,
    graph_lanes: DARK_PALETTE.graph_lanes,
    avatar_colors: DARK_PALETTE.avatar_colors,
};

/// High-Contrast Light palette (WCAG AAA >= 7:1 text, crisp dark borders, deep cobalt focus ring).
pub const HIGH_CONTRAST_LIGHT_PALETTE: ThemePalette = ThemePalette {
    resolved: ResolvedTheme::Light,

    chrome: ColorToken::rgb(0xF0_F4_F8),
    rail_bg: ColorToken::rgb(0xE8_EE_F5),
    sidebar_bg: ColorToken::rgb(0xF8_FA_FC),
    panel: ColorToken::rgb(0xFF_FF_FF),
    card: ColorToken::rgb(0xFF_FF_FF),
    popup: ColorToken::rgb(0xFF_FF_FF),
    border: ColorToken::rgb(0x33_41_55),
    border_strong: ColorToken::rgb(0x0F_17_2A),

    text: ColorToken::rgb(0x00_00_00),
    muted: ColorToken::rgb(0x1E_29_3B),
    subtle: ColorToken::rgb(0x33_41_55),
    hover: ColorToken::rgba(0x00_00_00, 0x14),
    select_soft: ColorToken::rgba(0x04_78_57, 0x1E),
    active: ColorToken::rgba(0x04_78_57, 0x30),
    active_border: ColorToken::rgb(0x04_78_57),
    focus_ring: ColorToken::rgb(0x00_44_CC),

    primary: ColorToken::rgb(0x04_6C_4E),
    primary_text: ColorToken::rgb(0xFF_FF_FF),
    success: ColorToken::rgb(0x06_5F_46),
    warning: ColorToken::rgb(0x92_40_0E),
    danger: ColorToken::rgb(0x9F_12_39),
    remote: ColorToken::rgb(0x03_69_A1),

    diff: LIGHT_PALETTE.diff,
    graph_lanes: LIGHT_PALETTE.graph_lanes,
    avatar_colors: LIGHT_PALETTE.avatar_colors,
};

// Lock-free atomic theme mode (`0 = System`, `1 = Dark`, `2 = Light`), OS polarity cache, and
// high-contrast accessibility flag.
static THEME_MODE: AtomicU8 = AtomicU8::new(0);
static SYSTEM_IS_DARK: AtomicBool = AtomicBool::new(true);
static HIGH_CONTRAST: AtomicBool = AtomicBool::new(false);

const fn encode_mode(mode: ThemeMode) -> u8 {
    match mode {
        ThemeMode::System => 0,
        ThemeMode::Dark => 1,
        ThemeMode::Light => 2,
    }
}

const fn decode_mode(raw: u8) -> ThemeMode {
    match raw {
        1 => ThemeMode::Dark,
        2 => ThemeMode::Light,
        _ => ThemeMode::System,
    }
}

/// Lock-free read of the currently configured [`ThemeMode`].
pub fn theme_mode() -> ThemeMode {
    decode_mode(THEME_MODE.load(Ordering::Acquire))
}

/// Lock-free write of the configured [`ThemeMode`].
pub fn set_theme_mode(mode: ThemeMode) {
    THEME_MODE.store(encode_mode(mode), Ordering::Release);
}

/// Updates the lock-free cached OS appearance polarity (invoked on startup and from GPUI's
/// `window.observe_window_appearance` live listener).
pub fn set_system_is_dark(is_dark: bool) {
    SYSTEM_IS_DARK.store(is_dark, Ordering::Release);
}

/// Returns whether the OS is currently reporting a dark appearance.
pub fn system_is_dark() -> bool {
    SYSTEM_IS_DARK.load(Ordering::Acquire)
}

/// Resolves GPUI's `WindowAppearance` into our lock-free OS polarity cache.
#[cfg(feature = "gui")]
pub fn sync_gpui_appearance(appearance: gpui::WindowAppearance) -> ResolvedTheme {
    let is_dark = matches!(
        appearance,
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
    );
    set_system_is_dark(is_dark);
    resolved_theme()
}

/// Lock-free read of the concrete active [`ResolvedTheme`].
pub fn resolved_theme() -> ResolvedTheme {
    match theme_mode() {
        ThemeMode::Dark => ResolvedTheme::Dark,
        ThemeMode::Light => ResolvedTheme::Light,
        ThemeMode::System => {
            if system_is_dark() {
                ResolvedTheme::Dark
            } else {
                ResolvedTheme::Light
            }
        }
    }
}

/// Lock-free read of high-contrast accessibility mode.
pub fn high_contrast_enabled() -> bool {
    HIGH_CONTRAST.load(Ordering::Acquire)
}

/// Lock-free write of high-contrast accessibility mode.
pub fn set_high_contrast(enabled: bool) {
    HIGH_CONTRAST.store(enabled, Ordering::Release);
}

/// Returns the active [`ThemePalette`] without acquiring any mutex.
pub fn active_palette() -> &'static ThemePalette {
    let hc = high_contrast_enabled();
    match (resolved_theme(), hc) {
        (ResolvedTheme::Dark, false) => &DARK_PALETTE,
        (ResolvedTheme::Light, false) => &LIGHT_PALETTE,
        (ResolvedTheme::Dark, true) => &HIGH_CONTRAST_DARK_PALETTE,
        (ResolvedTheme::Light, true) => &HIGH_CONTRAST_LIGHT_PALETTE,
    }
}

/// Picks a deterministic high-contrast avatar background color for an author name or email.
pub fn author_avatar_color(palette: &ThemePalette, author: &str) -> ColorToken {
    let mut hash: u32 = 2_166_136_261;
    for byte in author.trim().to_ascii_lowercase().bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    let idx = (hash as usize) % palette.avatar_colors.len();
    palette.avatar_colors[idx]
}

/// Extracts 1–2 uppercase initials for an author avatar badge.
pub fn author_initials(author: &str) -> String {
    let words: Vec<&str> = author
        .split(|c: char| c.is_whitespace() || matches!(c, '.' | '_' | '-'))
        .filter(|w| !w.is_empty())
        .collect();
    match words.as_slice() {
        [] => "?".to_string(),
        [single] => single
            .chars()
            .take(2)
            .flat_map(char::to_uppercase)
            .collect(),
        [first, .., last] => {
            let mut out = String::with_capacity(4);
            if let Some(c) = first.chars().next() {
                out.extend(c.to_uppercase());
            }
            if let Some(c) = last.chars().next() {
                out.extend(c.to_uppercase());
            }
            out
        }
    }
}

/// Minimum supported UI scale factor (`90%`).
pub const UI_SCALE_MIN: f32 = 0.9;
/// Maximum supported UI scale factor (`130%`).
pub const UI_SCALE_MAX: f32 = 1.3;
/// Step increment for `Ctrl+=` / `Ctrl+-` zoom shortcuts (`5%`).
pub const UI_SCALE_STEP: f32 = 0.05;
/// Base root rem size in logical pixels at `100%` scale.
pub const BASE_REM_PX: f32 = 16.0;

/// Adaptive UI scaling and monospace code typography metrics derived from [`AppPreferences`].
#[derive(Debug, Clone, PartialEq)]
pub struct TypographyMetrics {
    pub ui_scale: f32,
    pub rem_size_px: f32,
    pub code_font_family: String,
    pub code_font_size_px: f32,
    pub code_line_height_px: f32,
    pub tab_width: u8,
}

impl TypographyMetrics {
    /// Builds clamped typography and zoom metrics from user preferences.
    pub fn from_preferences(prefs: &AppPreferences) -> Self {
        let ui_scale = clamp_ui_scale(prefs.ui_scale);
        let code_font_size_px = prefs.font_size.clamp(10.0, 24.0) * ui_scale;
        let line_height_mult = prefs.line_height.clamp(1.1, 2.2);
        Self {
            ui_scale,
            rem_size_px: BASE_REM_PX * ui_scale,
            code_font_family: if prefs.font_family.trim().is_empty() {
                "JetBrains Mono".to_string()
            } else {
                prefs.font_family.clone()
            },
            code_font_size_px,
            code_line_height_px: (code_font_size_px * line_height_mult).round(),
            tab_width: prefs.tab_width.clamp(2, 8),
        }
    }

    /// Formats the zoom percentage cleanly (e.g., `"105%"`).
    pub fn zoom_percent(&self) -> u16 {
        (self.ui_scale * 100.0).round() as u16
    }

    /// Expands tab characters in a code line according to `tab_width`.
    pub fn expand_tabs(&self, line: &str) -> String {
        if !line.contains('\t') {
            return line.to_string();
        }
        let tab = usize::from(self.tab_width.max(1));
        let mut out = String::with_capacity(line.len() + 8);
        let mut col = 0_usize;
        for ch in line.chars() {
            if ch == '\t' {
                let spaces = tab - (col % tab);
                for _ in 0..spaces {
                    out.push(' ');
                }
                col += spaces;
            } else {
                out.push(ch);
                col += 1;
            }
        }
        out
    }
}

/// Clamps and snaps UI scale to `0.90..=1.30` in clean 1% increments.
pub fn clamp_ui_scale(scale: f32) -> f32 {
    let clamped = scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
    (clamped * 100.0).round() / 100.0
}

/// Applies a zoom delta (`+UI_SCALE_STEP`, `-UI_SCALE_STEP`, or reset to `1.0`) and persists it
/// asynchronously through [`PreferencesStore`].
pub fn adjust_ui_scale(store: &PreferencesStore, delta: Option<f32>) -> AppPreferences {
    store.update(|prefs| {
        prefs.ui_scale = match delta {
            Some(d) => clamp_ui_scale(prefs.ui_scale + d),
            None => 1.0,
        };
    })
}

/// Persists a theme mode change and updates the lock-free global atomic immediately.
pub fn update_theme_preference(store: &PreferencesStore, mode: ThemeMode) -> AppPreferences {
    set_theme_mode(mode);
    store.update(|prefs| {
        prefs.theme = mode;
    })
}

/// Persists high-contrast accessibility mode and updates the lock-free global atomic immediately.
pub fn update_high_contrast_preference(store: &PreferencesStore, enabled: bool) -> AppPreferences {
    set_high_contrast(enabled);
    store.update(|prefs| {
        prefs.high_contrast = enabled;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_theme_mode_follows_system_polarity_lock_free() {
        let orig_mode = theme_mode();
        let orig_sys = system_is_dark();

        set_theme_mode(ThemeMode::System);
        set_system_is_dark(true);
        assert_eq!(resolved_theme(), ResolvedTheme::Dark);
        assert_eq!(active_palette().resolved, ResolvedTheme::Dark);

        set_system_is_dark(false);
        assert_eq!(resolved_theme(), ResolvedTheme::Light);
        assert_eq!(active_palette().resolved, ResolvedTheme::Light);

        set_theme_mode(ThemeMode::Dark);
        assert_eq!(resolved_theme(), ResolvedTheme::Dark);

        set_theme_mode(ThemeMode::Light);
        assert_eq!(resolved_theme(), ResolvedTheme::Light);

        set_theme_mode(orig_mode);
        set_system_is_dark(orig_sys);
    }

    #[test]
    fn palettes_meet_wcag_aa_contrast_for_primary_text() {
        for palette in [&DARK_PALETTE, &LIGHT_PALETTE] {
            let text_on_panel = palette.text.contrast_ratio(palette.panel);
            let text_on_sidebar = palette.text.contrast_ratio(palette.sidebar_bg);
            let muted_on_panel = palette.muted.contrast_ratio(palette.panel);
            let ring_on_panel = palette.focus_ring.contrast_ratio(palette.panel);
            assert!(
                text_on_panel >= 7.0,
                "expected high contrast on panel, got {text_on_panel:.2}"
            );
            assert!(
                text_on_sidebar >= 7.0,
                "expected high contrast on sidebar, got {text_on_sidebar:.2}"
            );
            assert!(
                muted_on_panel >= 4.5,
                "expected AA contrast for muted text, got {muted_on_panel:.2}"
            );
            assert!(
                ring_on_panel >= 3.0,
                "expected WCAG 2.1 non-text focus ring contrast >= 3.0, got {ring_on_panel:.2}"
            );
        }

        // High-contrast palettes must exceed WCAG AAA (>= 10:1 text, >= 7:1 muted, >= 7:1 focus ring)
        for palette in [&HIGH_CONTRAST_DARK_PALETTE, &HIGH_CONTRAST_LIGHT_PALETTE] {
            assert!(palette.text.contrast_ratio(palette.panel) >= 12.0);
            assert!(palette.muted.contrast_ratio(palette.panel) >= 7.0);
            assert!(palette.focus_ring.contrast_ratio(palette.panel) >= 7.0);
            assert!(palette.border.contrast_ratio(palette.panel) >= 4.5);
        }
    }

    #[test]
    fn deterministic_author_avatar_and_initials() {
        let c1 = author_avatar_color(&DARK_PALETTE, "Alex Rivera");
        let c2 = author_avatar_color(&DARK_PALETTE, "  alex rivera ");
        assert_eq!(c1, c2);
        assert_eq!(author_initials("Alex Rivera"), "AR");
        assert_eq!(author_initials("alice"), "AL");
        assert_eq!(author_initials("dev-ops_bot"), "DB");
    }

    #[test]
    fn ui_scale_clamps_and_expands_tabs() {
        assert!((clamp_ui_scale(0.5) - 0.9).abs() < 0.001);
        assert!((clamp_ui_scale(2.0) - 1.3).abs() < 0.001);

        let prefs = AppPreferences {
            ui_scale: 1.15,
            font_size: 14.0,
            line_height: 1.5,
            tab_width: 4,
            ..AppPreferences::default()
        };
        let metrics = TypographyMetrics::from_preferences(&prefs);
        assert_eq!(metrics.zoom_percent(), 115);
        assert_eq!(metrics.expand_tabs("a\tb"), "a   b");
        assert_eq!(metrics.expand_tabs("\tx"), "    x");
    }
}
