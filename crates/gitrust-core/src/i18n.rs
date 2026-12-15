//! Internationalization (`tr` + `en`) primitives with OS locale detection and live switching.

use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

/// Primary environment variable that overrides both OS detection and saved `preferences.toml`
/// locale at startup (e.g. `GITRUST_LANG=tr` or `GITRUST_LANG=en`).
pub const LOCALE_OVERRIDE_ENV: &str = "GITRUST_LANG";

/// Supported UI & diagnostic languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    En,
    Tr,
}

impl Locale {
    /// ISO 639-1 two-letter language code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Tr => "tr",
        }
    }

    /// Native display name of the language.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Tr => "Türkçe",
        }
    }

    /// Parses a locale identifier like `"tr"`, `"tr-TR"`, `"tr_TR.UTF-8"`, or `"en-US"`.
    pub fn from_tag(tag: &str) -> Option<Self> {
        let normalized = tag.trim().to_ascii_lowercase();
        let primary = normalized.split(['-', '_', '.']).next().unwrap_or_default();
        match primary {
            "tr" | "tur" | "turkish" => Some(Self::Tr),
            "en" | "eng" | "english" => Some(Self::En),
            _ => None,
        }
    }

    const fn to_u8(self) -> u8 {
        match self {
            Self::En => 0,
            Self::Tr => 1,
        }
    }

    const fn from_u8(val: u8) -> Self {
        match val {
            1 => Self::Tr,
            _ => Self::En,
        }
    }
}

impl fmt::Display for Locale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// User preference for language selection.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalePreference {
    /// Automatically follow the operating system language (falls back to English).
    #[default]
    Auto,
    En,
    Tr,
}

impl LocalePreference {
    /// Resolves this preference into a concrete [`Locale`].
    pub fn resolve(self) -> Locale {
        match self {
            Self::Auto => detect_system_locale(),
            Self::En => Locale::En,
            Self::Tr => Locale::Tr,
        }
    }

    /// Resolves this preference while letting [`LOCALE_OVERRIDE_ENV`] (`GITRUST_LANG`) override
    /// even an explicit saved preference at startup.
    pub fn resolve_with_env_override(self) -> Locale {
        env_locale_override().unwrap_or_else(|| self.resolve())
    }
}

/// Checks explicit `GitRust` language override environment variables (`GITRUST_LANG`,
/// `GITRUST_LOCALE`).
pub fn env_locale_override() -> Option<Locale> {
    for key in [LOCALE_OVERRIDE_ENV, "GITRUST_LOCALE"] {
        if let Ok(val) = std::env::var(key)
            && let Some(locale) = Locale::from_tag(&val)
        {
            return Some(locale);
        }
    }
    None
}

/// Pair of localized static strings (`en` and `tr`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalizedText {
    pub en: &'static str,
    pub tr: &'static str,
}

impl LocalizedText {
    pub const fn new(en: &'static str, tr: &'static str) -> Self {
        Self { en, tr }
    }

    pub const fn for_locale(self, locale: Locale) -> &'static str {
        match locale {
            Locale::En => self.en,
            Locale::Tr => self.tr,
        }
    }
}

/// Global lock-free active locale (defaults to `Auto`-resolved at first init).
static ACTIVE_LOCALE: AtomicU8 = AtomicU8::new(u8::MAX);

/// Returns the currently active locale, auto-detecting the OS locale on first access.
pub fn active_locale() -> Locale {
    let raw = ACTIVE_LOCALE.load(Ordering::Acquire);
    if raw == u8::MAX {
        let detected = detect_system_locale();
        let _ = ACTIVE_LOCALE.compare_exchange(
            u8::MAX,
            detected.to_u8(),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        Locale::from_u8(ACTIVE_LOCALE.load(Ordering::Acquire))
    } else {
        Locale::from_u8(raw)
    }
}

/// Live-switches the active locale without restarting the application.
pub fn set_active_locale(locale: Locale) {
    ACTIVE_LOCALE.store(locale.to_u8(), Ordering::Release);
}

/// Applies a [`LocalePreference`] and returns the resolved active [`Locale`].
pub fn apply_locale_preference(pref: LocalePreference) -> Locale {
    let resolved = pref.resolve();
    set_active_locale(resolved);
    resolved
}

/// Process-wide cached OS locale so repeated `LocalePreference::Auto` resolutions never spawn
/// external OS queries (such as `reg.exe` on Windows or `defaults` on macOS) on the UI thread.
static CACHED_OS_LOCALE: OnceLock<Locale> = OnceLock::new();

/// Best-effort OS locale detection without pulling heavy external crates.
///
/// Checks explicit override variables (`GITRUST_LANG`, `GITRUST_LOCALE`) first, then returns a
/// process-wide cached probe of standard locale environment variables (`LC_ALL`, `LC_MESSAGES`,
/// `LANG`, `LANGUAGE`) and platform user locale settings (Windows Registry / macOS `defaults`),
/// falling back to English.
pub fn detect_system_locale() -> Locale {
    if let Some(overridden) = env_locale_override() {
        return overridden;
    }
    *CACHED_OS_LOCALE.get_or_init(detect_os_locale_uncached)
}

fn detect_os_locale_uncached() -> Locale {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
        if let Ok(val) = std::env::var(key) {
            for candidate in val.split(':') {
                if let Some(locale) = Locale::from_tag(candidate) {
                    return locale;
                }
            }
        }
    }

    #[cfg(windows)]
    {
        if let Some(locale) = detect_windows_user_locale() {
            return locale;
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(locale) = detect_macos_user_locale() {
            return locale;
        }
    }

    Locale::En
}

#[cfg(any(windows, test))]
fn parse_windows_reg_locale(stdout: &str) -> Option<Locale> {
    for line in stdout.lines() {
        if line.contains("LocaleName")
            && let Some(tag) = line.split_whitespace().last()
            && let Some(locale) = Locale::from_tag(tag)
        {
            return Some(locale);
        }
    }
    None
}

#[cfg(windows)]
fn detect_windows_user_locale() -> Option<Locale> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // Query HKCU\Control Panel\International\LocaleName via `reg.exe` without a console flash.
    let output = Command::new("reg.exe")
        .args([
            "query",
            r"HKCU\Control Panel\International",
            "/v",
            "LocaleName",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_windows_reg_locale(&stdout)
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_defaults_locale(stdout: &str) -> Option<Locale> {
    for raw_line in stdout.lines() {
        let token = raw_line
            .trim()
            .trim_matches(|c| matches!(c, '(' | ')' | ',' | '"' | '\''))
            .trim();
        if token.is_empty() {
            continue;
        }
        if let Some(locale) = Locale::from_tag(token) {
            return Some(locale);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn detect_macos_user_locale() -> Option<Locale> {
    use std::process::{Command, Stdio};

    // macOS GUI apps launched from Finder/Spotlight do not inherit shell `LANG`/`LC_ALL`.
    for key in ["AppleLanguages", "AppleLocale"] {
        let Ok(output) = Command::new("defaults")
            .args(["read", "-g", key])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some(locale) = parse_macos_defaults_locale(&stdout) {
            return Some(locale);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_locale_tags() {
        assert_eq!(Locale::from_tag("tr"), Some(Locale::Tr));
        assert_eq!(Locale::from_tag("tr-TR"), Some(Locale::Tr));
        assert_eq!(Locale::from_tag("tr_TR.UTF-8"), Some(Locale::Tr));
        assert_eq!(Locale::from_tag("en-US"), Some(Locale::En));
        assert_eq!(Locale::from_tag("EN"), Some(Locale::En));
        assert_eq!(Locale::from_tag("fr-FR"), None);
    }

    #[test]
    fn live_locale_switch_works() {
        let original = active_locale();
        set_active_locale(Locale::Tr);
        assert_eq!(active_locale(), Locale::Tr);
        set_active_locale(Locale::En);
        assert_eq!(active_locale(), Locale::En);
        set_active_locale(original);
    }

    #[test]
    fn localized_text_selects_language() {
        let text = LocalizedText::new("Hello", "Merhaba");
        assert_eq!(text.for_locale(Locale::En), "Hello");
        assert_eq!(text.for_locale(Locale::Tr), "Merhaba");
    }

    #[test]
    fn parses_windows_and_macos_os_locale_outputs() {
        let win_reg = "\nHKEY_CURRENT_USER\\Control Panel\\International\n    LocaleName    REG_SZ    tr-TR\n";
        assert_eq!(parse_windows_reg_locale(win_reg), Some(Locale::Tr));
        let win_en = "    LocaleName    REG_SZ    en-US\n";
        assert_eq!(parse_windows_reg_locale(win_en), Some(Locale::En));
        assert_eq!(
            parse_windows_reg_locale("    LocaleName    REG_SZ    de-DE\n"),
            None
        );

        let mac_langs = "(\n    \"fr-FR\",\n    \"tr-TR\",\n    \"en-US\"\n)\n";
        assert_eq!(parse_macos_defaults_locale(mac_langs), Some(Locale::Tr));
        assert_eq!(parse_macos_defaults_locale("en_US\n"), Some(Locale::En));
        assert_eq!(parse_macos_defaults_locale("(\n    \"ja-JP\"\n)\n"), None);
    }

    #[test]
    fn detect_system_locale_uses_process_cache() {
        // Warm cache once, then assert repeated lookups stay fast without spawning subprocesses.
        let first = detect_system_locale();
        let started = std::time::Instant::now();
        for _ in 0..200 {
            assert_eq!(detect_system_locale(), first);
        }
        assert!(
            started.elapsed() < std::time::Duration::from_millis(250),
            "cached detect_system_locale should not spawn OS queries per call"
        );
    }
}
