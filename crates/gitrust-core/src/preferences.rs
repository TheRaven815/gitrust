//! Persistent user preferences (`preferences.toml`) backed by a non-blocking, write-coalescing
//! background serializer thread so UI interactions never block on disk I/O.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::git_env::{set_global_git_executable, set_repo_git_overrides};
use crate::github_auth::GitHubAccount;
use crate::i18n::{
    LocalePreference, apply_locale_preference, env_locale_override, set_active_locale,
};
use crate::platform::{TerminalKind, strip_verbatim_prefix};
use crate::watcher::AutoFetchScope;

/// User theme selection (live-switched in the UI shell).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

/// Configurable background auto-fetch cadence.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoFetchInterval {
    #[default]
    Off,
    Every5Min,
    Every15Min,
    Every30Min,
}

impl AutoFetchInterval {
    pub const fn as_duration(self) -> Option<Duration> {
        match self {
            Self::Off => None,
            Self::Every5Min => Some(Duration::from_mins(5)),
            Self::Every15Min => Some(Duration::from_mins(15)),
            Self::Every30Min => Some(Duration::from_mins(30)),
        }
    }
}

/// Persisted dock placement for the Commit Inspector panel.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InspectorDockPref {
    #[default]
    Right,
    Bottom,
    Hidden,
}

/// Preset line-height density tiers for code and diff surfaces.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineHeightDensity {
    Compact,
    #[default]
    Default,
    Relaxed,
}

impl LineHeightDensity {
    /// Returns the numeric line-height multiplier for this density tier.
    pub const fn as_multiplier(self) -> f32 {
        match self {
            Self::Compact => 1.25,
            Self::Default => 1.45,
            Self::Relaxed => 1.70,
        }
    }

    /// Maps an arbitrary stored `line_height` multiplier to the closest preset tier.
    pub fn from_line_height(line_height: f32) -> Self {
        if line_height <= 1.34 {
            Self::Compact
        } else if line_height >= 1.58 {
            Self::Relaxed
        } else {
            Self::Default
        }
    }
}

/// Complete serializable application preferences stored in `preferences.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)]
pub struct AppPreferences {
    pub theme: ThemeMode,
    /// High-contrast accessibility mode (WCAG AAA text & focus ring contrast).
    pub high_contrast: bool,
    pub locale: LocalePreference,
    /// Global UI zoom factor clamped to `0.9..=1.3`.
    pub ui_scale: f32,
    /// Monospace font family for code diffs, commit messages, and SHA badges.
    pub font_family: String,
    /// Monospace code font size in points (`10.0..=24.0`).
    pub font_size: f32,
    /// Line height multiplier (`1.1..=2.2`).
    pub line_height: f32,
    /// Tab expansion width in spaces (`2..=8`).
    pub tab_width: u8,
    /// Show visible whitespace markers (dots/arrows) in Diff and Code Editor views.
    pub show_whitespace: bool,
    /// Default soft-wrap toggle for the built-in Code Editor.
    pub editor_soft_wrap: bool,
    /// Default line-number gutter visibility for the built-in Code Editor.
    pub editor_line_numbers: bool,
    /// Default Git diff gutter markers visibility for the built-in Code Editor.
    pub editor_git_markers: bool,
    /// Default inline Git blame gutter visibility for the built-in Code Editor.
    pub editor_inline_blame: bool,
    /// Automatic background `git fetch` schedule.
    pub auto_fetch: AutoFetchInterval,
    /// Scope of automatic background `git fetch` (active repo only vs whole group).
    pub auto_fetch_scope: AutoFetchScope,
    /// Preferred external code editor command/path (e.g., `"code"`, `"zed"`, `"cursor"`).
    pub external_editor: Option<String>,
    /// Preferred external terminal preset or custom executable.
    pub external_terminal: TerminalKind,
    /// Optional global override for the `git` binary path.
    pub custom_git_path: Option<String>,
    /// Optional per-repository custom `git` binary overrides (`repo_path -> git_path`).
    pub repo_git_paths: BTreeMap<String, String>,
    /// Connected GitHub.com and GitHub Enterprise Server accounts (tokens live in OS vault only).
    pub github_accounts: Vec<GitHubAccount>,
    /// Optional custom GitHub OAuth App Client ID for Device Flow (useful for GHES or custom apps).
    pub github_oauth_client_id: Option<String>,
    // Persisted cockpit layout geometry (P1.12)
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    pub branches_drawer_open: bool,
    pub branches_drawer_height: f32,
    pub branches_detached_in_log: bool,
    pub inspector_dock: InspectorDockPref,
    pub inspector_width: f32,
    pub inspector_height: f32,
    pub commit_box_height: f32,
    /// Whether to show the optional Pre-Commit Review dialog before creating a commit.
    pub confirm_before_commit: bool,
    /// Recently opened repository paths (MRU order, capped at 20).
    pub recent_repos: Vec<String>,
    /// Persisted favorite branch/tag names per repository path.
    pub favorite_refs: BTreeMap<String, Vec<String>>,
    /// Branch drawer display toggles.
    pub branches_favorites_only: bool,
    pub branches_show_tags: bool,
    pub branches_group_by_slash: bool,
    pub branches_click_filters_log: bool,
    /// Whether to automatically check GitHub Releases for updates on startup and hourly.
    pub auto_check_updates: bool,
    /// Optional skipped release version string from update checker.
    pub skipped_update_version: Option<String>,
    /// Unix epoch seconds of the most recent update check.
    pub last_update_check_epoch: Option<u64>,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            high_contrast: false,
            locale: LocalePreference::Auto,
            ui_scale: 1.0,
            font_family: "JetBrains Mono".to_string(),
            font_size: 13.0,
            line_height: 1.45,
            tab_width: 4,
            show_whitespace: false,
            editor_soft_wrap: false,
            editor_line_numbers: true,
            editor_git_markers: true,
            editor_inline_blame: false,
            auto_fetch: AutoFetchInterval::Off,
            auto_fetch_scope: AutoFetchScope::ActiveRepoOnly,
            external_editor: None,
            external_terminal: TerminalKind::Auto,
            custom_git_path: None,
            repo_git_paths: BTreeMap::new(),
            github_accounts: Vec::new(),
            github_oauth_client_id: None,
            sidebar_visible: true,
            sidebar_width: 248.0,
            branches_drawer_open: true,
            branches_drawer_height: 184.0,
            branches_detached_in_log: false,
            inspector_dock: InspectorDockPref::Right,
            inspector_width: 288.0,
            inspector_height: 196.0,
            commit_box_height: 168.0,
            confirm_before_commit: false,
            recent_repos: Vec::new(),
            favorite_refs: BTreeMap::new(),
            branches_favorites_only: false,
            branches_show_tags: true,
            branches_group_by_slash: true,
            branches_click_filters_log: false,
            auto_check_updates: true,
            skipped_update_version: None,
            last_update_check_epoch: None,
        }
    }
}

impl AppPreferences {
    /// Clamps numeric fields into safe UI ranges.
    pub fn sanitize(&mut self) {
        self.ui_scale = self.ui_scale.clamp(0.9, 1.3);
        self.font_size = self.font_size.clamp(10.0, 24.0);
        self.line_height = self.line_height.clamp(1.1, 2.2);
        self.tab_width = self.tab_width.clamp(2, 8);
        self.sidebar_width = self.sidebar_width.clamp(196.0, 420.0);
        self.branches_drawer_height = self.branches_drawer_height.clamp(96.0, 380.0);
        self.inspector_width = self.inspector_width.clamp(232.0, 460.0);
        self.inspector_height = self.inspector_height.clamp(140.0, 340.0);
        self.commit_box_height = self.commit_box_height.clamp(110.0, 420.0);
        self.recent_repos.truncate(20);
        if self.font_family.trim().is_empty() {
            self.font_family = "JetBrains Mono".to_string();
        }
        if self
            .github_oauth_client_id
            .as_deref()
            .is_some_and(crate::github_auth::is_placeholder_oauth_client_id)
        {
            self.github_oauth_client_id = None;
        }
    }

    /// Records a repository path in MRU `recent_repos` (deduplicated, capped at 20).
    pub fn record_recent_repo(&mut self, path: &str) {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return;
        }
        self.recent_repos
            .retain(|existing| !existing.eq_ignore_ascii_case(trimmed));
        self.recent_repos.insert(0, trimmed.to_string());
        self.recent_repos.truncate(20);
    }

    /// Synchronizes global runtime singletons (active locale and Git executable routing) with
    /// these preferences.
    pub fn apply_to_runtime(&self) {
        let _ = apply_locale_preference(self.locale);
        set_global_git_executable(self.custom_git_path.as_deref().map(PathBuf::from));
        set_repo_git_overrides(
            self.repo_git_paths
                .iter()
                .map(|(repo, git)| (Path::new(repo), Path::new(git))),
        );
    }
}

struct WriterState {
    pending_revision: u64,
    flushed_revision: u64,
    latest_snapshot: Option<AppPreferences>,
    last_updated_at: Instant,
    force_flush: bool,
    shutdown: bool,
    last_error: Option<String>,
}

/// Non-blocking preferences manager with a write-coalescing background thread.
///
/// Multiple rapid updates (e.g., dragging a zoom/font slider) update in-memory state immediately
/// and coalesce into a single atomic TOML write on disk.
pub struct PreferencesStore {
    path: PathBuf,
    current: Arc<RwLock<AppPreferences>>,
    writer_sync: Arc<(Mutex<WriterState>, Condvar)>,
    writer_handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for PreferencesStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreferencesStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl PreferencesStore {
    /// Loads preferences from `path` (or initializes defaults if the file does not exist) and
    /// spawns the coalescing background writer thread.
    pub fn open(path: impl Into<PathBuf>) -> CoreResult<Self> {
        Self::open_with_coalesce(path, Duration::from_millis(150))
    }

    /// Same as [`Self::open`] with a custom coalesce debounce window (useful for fast tests).
    pub fn open_with_coalesce(
        path: impl Into<PathBuf>,
        coalesce_window: Duration,
    ) -> CoreResult<Self> {
        let clean_path = strip_verbatim_prefix(&path.into());
        let mut prefs = if clean_path.is_file() {
            let content = std::fs::read_to_string(&clean_path)
                .map_err(|e| CoreError::io("reading preferences.toml", e))?;
            toml::from_str::<AppPreferences>(&content).map_err(|e| CoreError::Serialization {
                context: "parsing preferences.toml".to_string(),
                detail: e.to_string(),
            })?
        } else {
            AppPreferences::default()
        };

        prefs.sanitize();
        // Allow `GITRUST_LANG` environment override on startup without mutating saved preferences.
        if let Some(env_locale) = env_locale_override() {
            set_active_locale(env_locale);
            set_global_git_executable(prefs.custom_git_path.as_deref().map(PathBuf::from));
            set_repo_git_overrides(
                prefs
                    .repo_git_paths
                    .iter()
                    .map(|(repo, git)| (Path::new(repo), Path::new(git))),
            );
        } else {
            prefs.apply_to_runtime();
        }

        let current = Arc::new(RwLock::new(prefs));
        let writer_sync = Arc::new((
            Mutex::new(WriterState {
                pending_revision: 0,
                flushed_revision: 0,
                latest_snapshot: None,
                last_updated_at: Instant::now(),
                force_flush: false,
                shutdown: false,
                last_error: None,
            }),
            Condvar::new(),
        ));

        let writer_path = clean_path.clone();
        let shared = Arc::clone(&writer_sync);
        let writer_handle = thread::Builder::new()
            .name("gitrust-prefs-writer".to_string())
            .spawn(move || writer_loop(&writer_path, coalesce_window, &shared))
            .map_err(|e| CoreError::io("spawning preferences writer thread", e))?;

        Ok(Self {
            path: clean_path,
            current,
            writer_sync,
            writer_handle: Some(writer_handle),
        })
    }

    /// Returns the filesystem path of the backing `preferences.toml` file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns a cloned snapshot of the current preferences without touching disk.
    pub fn snapshot(&self) -> AppPreferences {
        match self.current.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Updates preferences in memory, applies runtime side effects immediately, and schedules a
    /// non-blocking coalesced disk write.
    pub fn update<F>(&self, mutate: F) -> AppPreferences
    where
        F: FnOnce(&mut AppPreferences),
    {
        let updated = {
            let mut guard = match self.current.write() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let prev_locale = guard.locale;
            let prev_custom_git = guard.custom_git_path.clone();
            let prev_repo_git = guard.repo_git_paths.clone();

            mutate(&mut guard);
            guard.sanitize();

            // Only push changed runtime fields so unrelated updates (like dragging panel borders)
            // never re-run locale/Git routing setup or clobber a startup `GITRUST_LANG` override.
            if guard.locale != prev_locale {
                let _ = apply_locale_preference(guard.locale);
            }
            if guard.custom_git_path != prev_custom_git {
                set_global_git_executable(guard.custom_git_path.as_deref().map(PathBuf::from));
            }
            if guard.repo_git_paths != prev_repo_git {
                set_repo_git_overrides(
                    guard
                        .repo_git_paths
                        .iter()
                        .map(|(repo, git)| (Path::new(repo), Path::new(git))),
                );
            }
            guard.clone()
        };

        let (lock, cvar) = &*self.writer_sync;
        let mut st = match lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        st.pending_revision = st.pending_revision.saturating_add(1);
        st.latest_snapshot = Some(updated.clone());
        st.last_updated_at = Instant::now();
        cvar.notify_all();
        updated
    }

    /// Blocks until all pending preference writes have been atomically persisted to disk.
    pub fn flush(&self) -> CoreResult<()> {
        let (lock, cvar) = &*self.writer_sync;
        let mut st = match lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let target = st.pending_revision;
        if target > st.flushed_revision {
            st.force_flush = true;
            cvar.notify_all();
            while st.flushed_revision < target && !st.shutdown {
                st = match cvar.wait(st) {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
        }
        if let Some(err) = st.last_error.take() {
            return Err(CoreError::Serialization {
                context: "writing preferences.toml".to_string(),
                detail: err,
            });
        }
        Ok(())
    }
}

impl Drop for PreferencesStore {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.writer_sync;
        {
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            st.force_flush = true;
            st.shutdown = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.writer_handle.take() {
            let _ = handle.join();
        }
    }
}

fn writer_loop(path: &Path, coalesce_window: Duration, shared: &(Mutex<WriterState>, Condvar)) {
    let (lock, cvar) = shared;
    loop {
        let work: Option<(u64, AppPreferences)> = {
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };

            loop {
                if st.pending_revision > st.flushed_revision {
                    let elapsed = st.last_updated_at.elapsed();
                    if st.force_flush || st.shutdown || elapsed >= coalesce_window {
                        let rev = st.pending_revision;
                        let snap = st.latest_snapshot.clone();
                        st.force_flush = false;
                        break snap.map(|s| (rev, s));
                    }
                    let wait_for = coalesce_window.saturating_sub(elapsed);
                    let (guard, _) = match cvar.wait_timeout(st, wait_for) {
                        Ok(res) => res,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    st = guard;
                } else if st.shutdown {
                    break None;
                } else {
                    st = match cvar.wait(st) {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                }
            }
        };

        let Some((rev, prefs)) = work else {
            break;
        };

        let write_result = write_preferences_atomic(path, &prefs);

        let mut st = match lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        st.flushed_revision = st.flushed_revision.max(rev);
        if let Err(err) = write_result {
            st.last_error = Some(err.to_string());
        }
        cvar.notify_all();
    }
}

fn write_preferences_atomic(path: &Path, prefs: &AppPreferences) -> CoreResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| CoreError::io("creating preferences parent directory", e))?;
    }

    let serialized = toml::to_string_pretty(prefs).map_err(|e| CoreError::Serialization {
        context: "serializing preferences.toml".to_string(),
        detail: e.to_string(),
    })?;

    let tmp_path = path.with_extension("toml.tmp");
    std::fs::write(&tmp_path, serialized)
        .map_err(|e| CoreError::io("writing temporary preferences file", e))?;

    // On Windows, `std::fs::rename` fails if the destination exists; fall back to copy/replace.
    if std::fs::rename(&tmp_path, path).is_err() {
        std::fs::copy(&tmp_path, path)
            .map_err(|e| CoreError::io("replacing preferences.toml", e))?;
        let _ = std::fs::remove_file(&tmp_path);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_rapid_updates_and_persists_cleanly() {
        let dir = std::env::temp_dir().join(format!("gitrust_prefs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let prefs_path = dir.join("preferences.toml");

        {
            let store =
                PreferencesStore::open_with_coalesce(&prefs_path, Duration::from_millis(30))
                    .expect("open prefs store");

            // Simulate rapid UI slider drags — all coalesce into final state.
            for scale in [0.95_f32, 1.05, 1.15, 1.25] {
                store.update(|p| {
                    p.ui_scale = scale;
                    p.theme = ThemeMode::Dark;
                    p.locale = LocalePreference::Tr;
                    p.tab_width = 2;
                    p.auto_fetch = AutoFetchInterval::Every15Min;
                });
            }

            store.flush().expect("flush prefs");
        }

        // Reopen from disk and verify exact persisted values.
        let reloaded = PreferencesStore::open(&prefs_path).expect("reload prefs");
        let snap = reloaded.snapshot();
        assert_eq!(snap.theme, ThemeMode::Dark);
        assert_eq!(snap.locale, LocalePreference::Tr);
        assert!((snap.ui_scale - 1.25).abs() < 0.001);
        assert_eq!(snap.tab_width, 2);
        assert_eq!(snap.auto_fetch, AutoFetchInterval::Every15Min);

        // Reset global locale/git routing cleanly for other tests
        crate::git_env::reset_git_routing();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unrelated_update_does_not_overwrite_active_locale() {
        let dir =
            std::env::temp_dir().join(format!("gitrust_prefs_selective_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let prefs_path = dir.join("preferences.toml");
        let original_locale = crate::i18n::active_locale();

        {
            let store =
                PreferencesStore::open_with_coalesce(&prefs_path, Duration::from_millis(20))
                    .expect("open prefs store");
            // Simulate a startup `GITRUST_LANG=tr` override while saved preference stays `Auto`.
            set_active_locale(crate::i18n::Locale::Tr);

            // Unrelated preference update (e.g. dragging sidebar width) must NOT overwrite locale.
            store.update(|p| {
                p.sidebar_width = 290.0;
            });
            assert_eq!(crate::i18n::active_locale(), crate::i18n::Locale::Tr);

            // Explicitly changing the locale preference DOES update the runtime locale.
            store.update(|p| {
                p.locale = LocalePreference::En;
            });
            assert_eq!(crate::i18n::active_locale(), crate::i18n::Locale::En);
        }

        set_active_locale(original_locale);
        crate::git_env::reset_git_routing();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
