//! Lock-free atomic theme manager, 5-level semantic color tokens, 3-tone Diff palette,
//! 8-color commit graph palette, deterministic author avatars, and UI scale/typography settings.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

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

/// Dark theme: precision neutral carbon/graphite 5-level depth + forged rust-copper brand accents.
pub const DARK_PALETTE: ThemePalette = ThemePalette {
    resolved: ResolvedTheme::Dark,

    rail_bg: ColorToken::rgb(0x0B_0B_0D),
    chrome: ColorToken::rgb(0x0F_10_12),
    sidebar_bg: ColorToken::rgb(0x13_14_17),
    panel: ColorToken::rgb(0x17_18_1C),
    card: ColorToken::rgb(0x1D_1E_23),
    popup: ColorToken::rgb(0x23_25_2B),
    border: ColorToken::rgb(0x2A_2C_33),
    border_strong: ColorToken::rgb(0x3D_40_49),

    text: ColorToken::rgb(0xEC_EE_F2),
    muted: ColorToken::rgb(0x9A_9E_A8),
    subtle: ColorToken::rgb(0x6B_6F_7A),
    hover: ColorToken::rgba(0xFF_FF_FF, 0x10),
    select_soft: ColorToken::rgba(0xE0_78_43, 0x1E),
    active: ColorToken::rgba(0xE0_78_43, 0x2E),
    active_border: ColorToken::rgb(0xE0_78_43),
    focus_ring: ColorToken::rgb(0xE8_90_5E),

    primary: ColorToken::rgb(0xE0_78_43),
    primary_text: ColorToken::rgb(0x14_0B_06),
    success: ColorToken::rgb(0x3F_B9_6B),
    warning: ColorToken::rgb(0xE5_A9_3B),
    danger: ColorToken::rgb(0xE5_53_65),
    remote: ColorToken::rgb(0x6B_A6_E5),

    diff: DiffPalette {
        mod_line_bg: ColorToken::rgba(0x6B_A6_E5, 0x1A),
        mod_word_bg: ColorToken::rgba(0x6B_A6_E5, 0x42),
        mod_gutter: ColorToken::rgb(0x6B_A6_E5),
        mod_ruler: ColorToken::rgba(0x6B_A6_E5, 0xB8),

        add_line_bg: ColorToken::rgba(0x2E_A0_43, 0x20),
        add_word_bg: ColorToken::rgba(0x2E_A0_43, 0x52),
        add_gutter: ColorToken::rgb(0x3F_B9_6B),
        add_ruler: ColorToken::rgba(0x3F_B9_6B, 0xB8),

        del_line_bg: ColorToken::rgba(0xE5_53_65, 0x22),
        del_word_bg: ColorToken::rgba(0xE5_53_65, 0x54),
        del_gutter: ColorToken::rgb(0xF0_6A_7A),
        del_ruler: ColorToken::rgba(0xF0_6A_7A, 0xB8),

        gutter_bg: ColorToken::rgb(0x13_14_17),
        gutter_text: ColorToken::rgb(0x63_67_73),
        hunk_bg: ColorToken::rgb(0x1C_1E_24),
        hunk_text: ColorToken::rgb(0xA4_AA_B8),
        ruler_bg: ColorToken::rgb(0x10_11_14),
    },

    // 8 balanced commit graph lane colors
    graph_lanes: [
        ColorToken::rgb(0xE0_78_43), // Forged rust (primary / main)
        ColorToken::rgb(0x5B_A4_E6), // Steel blue
        ColorToken::rgb(0x3F_B9_6B), // Forest emerald
        ColorToken::rgb(0xA7_8B_FA), // Soft lavender
        ColorToken::rgb(0xE5_A9_3B), // Warm amber
        ColorToken::rgb(0xE5_6B_7F), // Dusty rose
        ColorToken::rgb(0x38_B2_AC), // Muted teal
        ColorToken::rgb(0x9C_A3_AF), // Warm silver
    ],

    // 10 deterministic author avatar hues
    avatar_colors: [
        ColorToken::rgb(0xC8_5A_25),
        ColorToken::rgb(0x2B_6C_B0),
        ColorToken::rgb(0x2F_85_5A),
        ColorToken::rgb(0x6B_46_C1),
        ColorToken::rgb(0xB7_79_1F),
        ColorToken::rgb(0xC5_30_30),
        ColorToken::rgb(0x28_5E_61),
        ColorToken::rgb(0x4C_51_BF),
        ColorToken::rgb(0x97_26_6D),
        ColorToken::rgb(0x52_52_5B),
    ],
};

/// Light theme: clean neutral alabaster/paper 5-level hierarchy + deep rust-terracotta accents.
pub const LIGHT_PALETTE: ThemePalette = ThemePalette {
    resolved: ResolvedTheme::Light,

    chrome: ColorToken::rgb(0xEC_EC_EF),
    rail_bg: ColorToken::rgb(0xE5_E6_EA),
    sidebar_bg: ColorToken::rgb(0xF4_F4_F6),
    panel: ColorToken::rgb(0xFF_FF_FF),
    card: ColorToken::rgb(0xFA_FA_FB),
    popup: ColorToken::rgb(0xFF_FF_FF),
    border: ColorToken::rgb(0xDF_DF_E4),
    border_strong: ColorToken::rgb(0xC4_C5_CE),

    text: ColorToken::rgb(0x16_17_1A),
    muted: ColorToken::rgb(0x55_58_63),
    subtle: ColorToken::rgb(0x76_7A_86),
    hover: ColorToken::rgba(0x16_17_1A, 0x0C),
    select_soft: ColorToken::rgba(0xC8_5A_25, 0x16),
    active: ColorToken::rgba(0xC8_5A_25, 0x24),
    active_border: ColorToken::rgb(0xC8_5A_25),
    focus_ring: ColorToken::rgb(0xC8_5A_25),

    primary: ColorToken::rgb(0xC8_5A_25),
    primary_text: ColorToken::rgb(0xFF_FF_FF),
    success: ColorToken::rgb(0x1E_82_4C),
    warning: ColorToken::rgb(0xB0_72_19),
    danger: ColorToken::rgb(0xC9_32_46),
    remote: ColorToken::rgb(0x2B_6C_B0),

    diff: DiffPalette {
        mod_line_bg: ColorToken::rgba(0x2B_6C_B0, 0x14),
        mod_word_bg: ColorToken::rgba(0x2B_6C_B0, 0x32),
        mod_gutter: ColorToken::rgb(0x2B_6C_B0),
        mod_ruler: ColorToken::rgba(0x2B_6C_B0, 0xB8),

        add_line_bg: ColorToken::rgba(0x1E_82_4C, 0x18),
        add_word_bg: ColorToken::rgba(0x1E_82_4C, 0x3A),
        add_gutter: ColorToken::rgb(0x1E_82_4C),
        add_ruler: ColorToken::rgba(0x1E_82_4C, 0xB8),

        del_line_bg: ColorToken::rgba(0xC9_32_46, 0x16),
        del_word_bg: ColorToken::rgba(0xC9_32_46, 0x38),
        del_gutter: ColorToken::rgb(0xC9_32_46),
        del_ruler: ColorToken::rgba(0xC9_32_46, 0xB8),

        gutter_bg: ColorToken::rgb(0xF7_F7_F9),
        gutter_text: ColorToken::rgb(0x76_7A_86),
        hunk_bg: ColorToken::rgb(0xF1_F2_F5),
        hunk_text: ColorToken::rgb(0x4B_55_63),
        ruler_bg: ColorToken::rgb(0xEF_EF_F2),
    },

    graph_lanes: [
        ColorToken::rgb(0xC8_5A_25), // Deep terracotta
        ColorToken::rgb(0x2B_6C_B0), // Steel blue
        ColorToken::rgb(0x1E_82_4C), // Forest green
        ColorToken::rgb(0x6B_46_C1), // Royal violet
        ColorToken::rgb(0xB0_72_19), // Deep amber
        ColorToken::rgb(0xC9_32_46), // Crimson rose
        ColorToken::rgb(0x1F_7A_7A), // Deep teal
        ColorToken::rgb(0x52_52_5B), // Slate charcoal
    ],

    avatar_colors: [
        ColorToken::rgb(0xB8_4D_1C),
        ColorToken::rgb(0x2B_6C_B0),
        ColorToken::rgb(0x1E_82_4C),
        ColorToken::rgb(0x6B_46_C1),
        ColorToken::rgb(0xA1_62_07),
        ColorToken::rgb(0xBE_12_3C),
        ColorToken::rgb(0x1F_7A_7A),
        ColorToken::rgb(0x43_38_CA),
        ColorToken::rgb(0x9D_17_4D),
        ColorToken::rgb(0x3F_3F_46),
    ],
};

/// High-Contrast Dark palette (WCAG AAA >= 7:1 text, >= 4.5:1 borders, bright yellow focus ring).
pub const HIGH_CONTRAST_DARK_PALETTE: ThemePalette = ThemePalette {
    resolved: ResolvedTheme::Dark,

    chrome: ColorToken::rgb(0x00_00_00),
    rail_bg: ColorToken::rgb(0x00_00_00),
    sidebar_bg: ColorToken::rgb(0x08_08_0A),
    panel: ColorToken::rgb(0x00_00_00),
    card: ColorToken::rgb(0x10_10_13),
    popup: ColorToken::rgb(0x14_14_18),
    border: ColorToken::rgb(0x88_8B_94),
    border_strong: ColorToken::rgb(0xD4_D6_DC),

    text: ColorToken::rgb(0xFF_FF_FF),
    muted: ColorToken::rgb(0xDC_DE_E4),
    subtle: ColorToken::rgb(0xB8_BC_C6),
    hover: ColorToken::rgba(0xFF_FF_FF, 0x22),
    select_soft: ColorToken::rgba(0xF5_91_56, 0x2B),
    active: ColorToken::rgba(0xF5_91_56, 0x42),
    active_border: ColorToken::rgb(0xF5_91_56),
    focus_ring: ColorToken::rgb(0xFF_E6_00),

    primary: ColorToken::rgb(0xF5_91_56),
    primary_text: ColorToken::rgb(0x00_00_00),
    success: ColorToken::rgb(0x4A_DE_80),
    warning: ColorToken::rgb(0xFD_E0_47),
    danger: ColorToken::rgb(0xFF_7A_93),
    remote: ColorToken::rgb(0x7D_C4_FF),

    diff: DiffPalette {
        mod_line_bg: ColorToken::rgba(0x7D_C4_FF, 0x20),
        mod_word_bg: ColorToken::rgba(0x7D_C4_FF, 0x46),
        mod_gutter: ColorToken::rgb(0x7D_C4_FF),
        mod_ruler: ColorToken::rgba(0x7D_C4_FF, 0xE6),

        add_line_bg: ColorToken::rgba(0x4A_DE_80, 0x20),
        add_word_bg: ColorToken::rgba(0x4A_DE_80, 0x46),
        add_gutter: ColorToken::rgb(0x4A_DE_80),
        add_ruler: ColorToken::rgba(0x4A_DE_80, 0xE6),

        del_line_bg: ColorToken::rgba(0xFF_7A_93, 0x24),
        del_word_bg: ColorToken::rgba(0xFF_7A_93, 0x4C),
        del_gutter: ColorToken::rgb(0xFF_7A_93),
        del_ruler: ColorToken::rgba(0xFF_7A_93, 0xE6),

        gutter_bg: ColorToken::rgb(0x0A_0A_0D),
        gutter_text: ColorToken::rgb(0xD0_D4_DC),
        hunk_bg: ColorToken::rgb(0x16_18_22),
        hunk_text: ColorToken::rgb(0xE6_E9_F0),
        ruler_bg: ColorToken::rgb(0x0C_0C_10),
    },
    graph_lanes: DARK_PALETTE.graph_lanes,
    avatar_colors: DARK_PALETTE.avatar_colors,
};

/// High-Contrast Light palette (WCAG AAA >= 7:1 text, crisp dark borders, deep cobalt focus ring).
pub const HIGH_CONTRAST_LIGHT_PALETTE: ThemePalette = ThemePalette {
    resolved: ResolvedTheme::Light,

    chrome: ColorToken::rgb(0xF2_F2_F4),
    rail_bg: ColorToken::rgb(0xEA_EA_EE),
    sidebar_bg: ColorToken::rgb(0xF8_F8_FA),
    panel: ColorToken::rgb(0xFF_FF_FF),
    card: ColorToken::rgb(0xFF_FF_FF),
    popup: ColorToken::rgb(0xFF_FF_FF),
    border: ColorToken::rgb(0x3F_41_4A),
    border_strong: ColorToken::rgb(0x11_12_15),

    text: ColorToken::rgb(0x00_00_00),
    muted: ColorToken::rgb(0x22_24_2A),
    subtle: ColorToken::rgb(0x3F_41_4A),
    hover: ColorToken::rgba(0x00_00_00, 0x12),
    select_soft: ColorToken::rgba(0xA8_43_14, 0x1C),
    active: ColorToken::rgba(0xA8_43_14, 0x2E),
    active_border: ColorToken::rgb(0xA8_43_14),
    focus_ring: ColorToken::rgb(0x00_44_CC),

    primary: ColorToken::rgb(0xA8_43_14),
    primary_text: ColorToken::rgb(0xFF_FF_FF),
    success: ColorToken::rgb(0x06_5F_46),
    warning: ColorToken::rgb(0x92_40_0E),
    danger: ColorToken::rgb(0x9F_12_39),
    remote: ColorToken::rgb(0x1D_4E_D8),

    diff: DiffPalette {
        mod_line_bg: ColorToken::rgba(0x1D_4E_D8, 0x1A),
        mod_word_bg: ColorToken::rgba(0x1D_4E_D8, 0x3C),
        mod_gutter: ColorToken::rgb(0x1D_4E_D8),
        mod_ruler: ColorToken::rgba(0x1D_4E_D8, 0xE0),

        add_line_bg: ColorToken::rgba(0x06_5F_46, 0x1A),
        add_word_bg: ColorToken::rgba(0x06_5F_46, 0x3E),
        add_gutter: ColorToken::rgb(0x06_5F_46),
        add_ruler: ColorToken::rgba(0x06_5F_46, 0xE0),

        del_line_bg: ColorToken::rgba(0x9F_12_39, 0x1A),
        del_word_bg: ColorToken::rgba(0x9F_12_39, 0x3E),
        del_gutter: ColorToken::rgb(0x9F_12_39),
        del_ruler: ColorToken::rgba(0x9F_12_39, 0xE0),

        gutter_bg: ColorToken::rgb(0xF4_F5_F8),
        gutter_text: ColorToken::rgb(0x2B_2E_36),
        hunk_bg: ColorToken::rgb(0xE6_E8_F0),
        hunk_text: ColorToken::rgb(0x11_13_18),
        ruler_bg: ColorToken::rgb(0xE8_E9_EE),
    },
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
/// Ordered list of crisp monospace fonts probed against the OS font catalog so code & diff
/// surfaces never silently fall back to a proportional UI font such as Segoe UI.
pub const CODE_FONT_FALLBACK_CHAIN: &[&str] = &[
    "JetBrains Mono",
    "Cascadia Mono",
    "Cascadia Code",
    "Consolas",
    "Fira Code",
    "SF Mono",
    "Menlo",
    "Ubuntu Mono",
    "DejaVu Sans Mono",
    "Courier New",
];

#[cfg(target_os = "windows")]
const DEFAULT_SAFE_CODE_FONT: &str = "Consolas";
#[cfg(not(target_os = "windows"))]
const DEFAULT_SAFE_CODE_FONT: &str = "monospace";

#[cfg(feature = "gui")]
static ACTIVE_CODE_FONT: OnceLock<RwLock<gpui::SharedString>> = OnceLock::new();
#[cfg(not(feature = "gui"))]
static ACTIVE_CODE_FONT_NAME: OnceLock<RwLock<String>> = OnceLock::new();

/// Process-global monotonic revision counter bumped whenever code typography metrics change
/// (font family, code font size, line height, tab width, or UI scale) so wrap-height and shaping
/// caches invalidate without resetting on unrelated color/theme changes.
static ACTIVE_STYLE_REV: AtomicU64 = AtomicU64::new(1);

/// Reads the current code-typography style revision.
pub fn active_style_rev() -> u64 {
    ACTIVE_STYLE_REV.load(Ordering::Acquire)
}

/// Increments and returns the new code-typography style revision.
pub fn bump_style_rev() -> u64 {
    ACTIVE_STYLE_REV.fetch_add(1, Ordering::AcqRel) + 1
}

/// Keywords that reliably identify monospace / coding font families in OS font catalogs.
const MONOSPACE_NAME_HINTS: &[&str] = &[
    "mono",
    "code",
    "consolas",
    "courier",
    "menlo",
    "hack",
    "inconsolata",
    "iosevka",
    "meslo",
    "monaco",
    "anonymous pro",
    "fixedsys",
    "terminal",
    "lucida console",
    "source code",
    "ubuntu mono",
    "dejavu sans mono",
    "liberation mono",
    "jetbrains",
    "cascadia",
    "fira code",
    "victor mono",
    "monaspace",
    "geist mono",
    "commit mono",
    "berkeley mono",
    "maple mono",
    "fantasque",
    "agave",
    "hermit",
    "hack nerd",
    "camingo",
    "pragmata",
    "input mono",
];

/// Filters an OS font catalog down to deduplicated monospace / coding font families,
/// placing known curated fonts from [`CODE_FONT_FALLBACK_CHAIN`] first in priority order
/// followed by remaining matched families sorted alphabetically.
pub fn filter_monospace_fonts(available_fonts: &[String]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    let mut seen_lower: std::collections::HashSet<String> = std::collections::HashSet::new();

    // 1. Prioritize curated fallback fonts if installed.
    for preferred in CODE_FONT_FALLBACK_CHAIN {
        if let Some(found) = available_fonts
            .iter()
            .find(|name| name.eq_ignore_ascii_case(preferred))
        {
            let key = found.to_ascii_lowercase();
            if seen_lower.insert(key) {
                result.push(found.clone());
            }
        }
    }

    // 2. Append remaining system monospace fonts in deterministic alphabetical order.
    let mut extras: Vec<String> = Vec::new();
    for raw in available_fonts {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('.') || trimmed.starts_with('@') {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if seen_lower.contains(&lower) {
            continue;
        }
        let looks_mono = MONOSPACE_NAME_HINTS.iter().any(|hint| lower.contains(hint));
        if looks_mono && seen_lower.insert(lower) {
            extras.push(trimmed.to_string());
        }
    }
    extras.sort_by_key(|name| name.to_ascii_lowercase());
    result.extend(extras);
    result
}

/// Selects the best installed monospace font from `available_fonts`, honoring `preferred` first.
pub fn resolve_available_code_font(preferred: &str, available_fonts: &[String]) -> String {
    let find_match = |candidate: &str| -> Option<String> {
        let needle = candidate.trim();
        if needle.is_empty() {
            return None;
        }
        available_fonts
            .iter()
            .find(|name| name.eq_ignore_ascii_case(needle))
            .cloned()
    };

    if let Some(found) = find_match(preferred) {
        return found;
    }
    for candidate in CODE_FONT_FALLBACK_CHAIN {
        if let Some(found) = find_match(candidate) {
            return found;
        }
    }
    DEFAULT_SAFE_CODE_FONT.to_string()
}

/// Updates the process-global monospace font used by code, diff, SHA, and badge views.
pub fn set_active_code_font(family: impl Into<String>) {
    let resolved = family.into();
    let final_name = if resolved.trim().is_empty() {
        DEFAULT_SAFE_CODE_FONT.to_string()
    } else {
        resolved
    };

    #[cfg(feature = "gui")]
    {
        let lock = ACTIVE_CODE_FONT
            .get_or_init(|| RwLock::new(gpui::SharedString::from(DEFAULT_SAFE_CODE_FONT)));
        if let Ok(mut guard) = lock.write() {
            *guard = gpui::SharedString::from(final_name);
        }
    }
    #[cfg(not(feature = "gui"))]
    {
        let lock =
            ACTIVE_CODE_FONT_NAME.get_or_init(|| RwLock::new(DEFAULT_SAFE_CODE_FONT.to_string()));
        if let Ok(mut guard) = lock.write() {
            *guard = final_name;
        }
    }
}

/// Returns the active resolved monospace font family as a cheap refcounted GPUI `SharedString`.
#[cfg(feature = "gui")]
pub fn active_code_font() -> gpui::SharedString {
    let lock = ACTIVE_CODE_FONT
        .get_or_init(|| RwLock::new(gpui::SharedString::from(DEFAULT_SAFE_CODE_FONT)));
    lock.read().map_or_else(
        |_| gpui::SharedString::from(DEFAULT_SAFE_CODE_FONT),
        |g| g.clone(),
    )
}

/// Returns the active resolved monospace font family name.
pub fn active_code_font_name() -> String {
    #[cfg(feature = "gui")]
    {
        active_code_font().to_string()
    }
    #[cfg(not(feature = "gui"))]
    {
        let lock =
            ACTIVE_CODE_FONT_NAME.get_or_init(|| RwLock::new(DEFAULT_SAFE_CODE_FONT.to_string()));
        lock.read()
            .map_or_else(|_| DEFAULT_SAFE_CODE_FONT.to_string(), |g| g.clone())
    }
}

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

/// Synchronizes GPUI's native OS window appearance (Windows DWM dark mode, macOS `NSAppearance`)
/// with the selected [`ThemeMode`].
#[cfg(feature = "gui")]
pub fn apply_native_window_appearance(mode: ThemeMode, cx: &gpui::App) {
    let appearance = match mode {
        ThemeMode::System => None,
        ThemeMode::Dark => Some(gpui::WindowAppearance::Dark),
        ThemeMode::Light => Some(gpui::WindowAppearance::Light),
    };
    cx.set_window_appearance(appearance);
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

    #[test]
    fn resolves_installed_monospace_font_from_fallback_chain() {
        let win_fonts = vec![
            "Segoe UI".to_string(),
            "Cascadia Mono".to_string(),
            "Consolas".to_string(),
        ];
        assert_eq!(
            resolve_available_code_font("JetBrains Mono", &win_fonts),
            "Cascadia Mono"
        );
        assert_eq!(
            resolve_available_code_font("consolas", &win_fonts),
            "Consolas"
        );

        let basic_win = vec!["Segoe UI".to_string(), "Consolas".to_string()];
        assert_eq!(
            resolve_available_code_font("JetBrains Mono", &basic_win),
            "Consolas"
        );

        let with_jb = vec!["JetBrains Mono".to_string(), "Cascadia Mono".to_string()];
        assert_eq!(
            resolve_available_code_font("JetBrains Mono", &with_jb),
            "JetBrains Mono"
        );
    }

    #[test]
    fn filters_system_monospace_fonts_and_bumps_style_rev() {
        let catalog = vec![
            "Segoe UI".to_string(),
            "Arial".to_string(),
            "Consolas".to_string(),
            "Iosevka Term".to_string(),
            "JetBrains Mono".to_string(),
            "jetbrains mono".to_string(),
            "Hack".to_string(),
            ".SF NS".to_string(),
            "Times New Roman".to_string(),
        ];
        let mono = filter_monospace_fonts(&catalog);
        assert_eq!(
            mono,
            vec![
                "JetBrains Mono".to_string(),
                "Consolas".to_string(),
                "Hack".to_string(),
                "Iosevka Term".to_string(),
            ]
        );

        let rev_before = active_style_rev();
        let rev_after = bump_style_rev();
        assert!(rev_after > rev_before);
        assert_eq!(active_style_rev(), rev_after);
    }

    #[test]
    fn line_height_density_tiers_and_typography_clamping_work_cleanly() {
        use gitrust_core::LineHeightDensity;

        assert_eq!(
            LineHeightDensity::from_line_height(LineHeightDensity::Compact.as_multiplier()),
            LineHeightDensity::Compact
        );
        assert_eq!(
            LineHeightDensity::from_line_height(LineHeightDensity::Default.as_multiplier()),
            LineHeightDensity::Default
        );
        assert_eq!(
            LineHeightDensity::from_line_height(LineHeightDensity::Relaxed.as_multiplier()),
            LineHeightDensity::Relaxed
        );

        let extreme = AppPreferences {
            ui_scale: 9.0,
            font_size: 99.0,
            line_height: 0.2,
            tab_width: 99,
            font_family: "   ".to_string(),
            ..AppPreferences::default()
        };
        let m = TypographyMetrics::from_preferences(&extreme);
        assert_eq!(m.zoom_percent(), 130);
        assert_eq!(m.tab_width, 8);
        assert_eq!(m.code_font_family, "JetBrains Mono");
        assert!((m.code_font_size_px - 24.0 * 1.3).abs() < 0.01);
    }

    #[test]
    fn color_token_components_and_contrast_symmetry() {
        let a = ColorToken::rgb(0xFF_88_00);
        let b = ColorToken::rgb(0x11_22_33);
        assert_eq!(a.components(), (0xFF, 0x88, 0x00, 0xFF));
        assert!((a.contrast_ratio(b) - b.contrast_ratio(a)).abs() < 0.0001);
        assert!((a.contrast_ratio(a) - 1.0).abs() < 0.0001);
    }

    #[test]
    fn high_contrast_diff_gutter_meets_wcag_aa() {
        let dark_gutter = HIGH_CONTRAST_DARK_PALETTE
            .diff
            .gutter_text
            .contrast_ratio(HIGH_CONTRAST_DARK_PALETTE.diff.gutter_bg);
        let dark_hunk = HIGH_CONTRAST_DARK_PALETTE
            .diff
            .hunk_text
            .contrast_ratio(HIGH_CONTRAST_DARK_PALETTE.diff.hunk_bg);
        let light_gutter = HIGH_CONTRAST_LIGHT_PALETTE
            .diff
            .gutter_text
            .contrast_ratio(HIGH_CONTRAST_LIGHT_PALETTE.diff.gutter_bg);
        let light_hunk = HIGH_CONTRAST_LIGHT_PALETTE
            .diff
            .hunk_text
            .contrast_ratio(HIGH_CONTRAST_LIGHT_PALETTE.diff.hunk_bg);

        assert!(
            dark_gutter >= 7.0,
            "HC dark gutter contrast too low: {dark_gutter:.2}"
        );
        assert!(
            dark_hunk >= 7.0,
            "HC dark hunk contrast too low: {dark_hunk:.2}"
        );
        assert!(
            light_gutter >= 7.0,
            "HC light gutter contrast too low: {light_gutter:.2}"
        );
        assert!(
            light_hunk >= 7.0,
            "HC light hunk contrast too low: {light_hunk:.2}"
        );
    }
}
