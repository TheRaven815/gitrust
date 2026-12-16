//! SHA-256 verified in-app release update checker (GitHub Releases manifest + artifact
//! checksum verification).
//!
//! Organized into focused submodules:
//! - [`semver`]: `SemVer` 2.0.0 parsing and comparison
//! - [`checksum`]: SHA-256 hashing, manifest parsing, and constant-time verification
//! - [`http`]: HTTPS URL validation, proxy/retry HTTP helpers, and capped streaming downloads
//! - [`install`]: Platform staging, safe ZIP/DMG extraction, Authenticode/codesign checks, and relaunch

mod checksum;
mod http;
mod install;
mod semver;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

pub use checksum::{
    parse_sha256_manifest, parse_single_sha256_file, sha256_file, sha256_hex, verify_sha256_bytes,
    verify_sha256_file,
};
pub use install::apply_downloaded_update;
pub use semver::SemVer;

use checksum::{constant_time_eq_ascii, is_valid_sha256_hex};
use http::{
    http_get_string_with_retry, is_retryable_core_error, sleep_with_cancel, stream_download_once,
    validate_update_url,
};
use install::{cleanup_old_update_dirs, prepare_platform_staging};
#[cfg(test)]
use http::stream_download_once_with_cap;
#[cfg(test)]
use install::{
    MACOS_REPLACE_UPDATE_SCRIPT, WINDOWS_PORTABLE_UPDATE_SCRIPT, extract_zip_safely_with_limit,
    parse_macos_codesign_identity, parse_windows_authenticode_json, validate_macos_codesign_match,
    validate_windows_authenticode_match,
};

use crate::error::{CoreError, CoreResult};
use crate::git_cli::CancellationToken;
use crate::platform::validate_safe_single_segment;
use crate::proxy::{build_proxy_attempts, detect_system_proxy_for_url};
/// Default GitHub repository slug (`owner/repo`) for official `GitRust` releases.
pub const DEFAULT_UPDATE_REPO_SLUG: &str = "TheRaven815/gitrust";

/// Current crate version embedded at compile time.
pub const CURRENT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default cooldown interval between automatic background update checks (1 hour).
pub const AUTO_CHECK_INTERVAL_SECS: u64 = 60 * 60;

/// Maximum permitted size for a downloaded release package (512 MiB) to prevent disk exhaustion.
pub const MAX_UPDATE_BYTES: u64 = 512 * 1024 * 1024;

/// Maximum permitted size for update API metadata / checksum manifests (16 MiB).
const MAX_UPDATE_METADATA_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum total uncompressed size permitted when extracting a portable update ZIP (1 GiB).
#[cfg_attr(not(windows), allow(dead_code))]
const MAX_EXTRACTED_ZIP_BYTES: u64 = 1024 * 1024 * 1024;

/// Maximum number of entries permitted inside a portable update ZIP archive.
#[cfg_attr(not(windows), allow(dead_code))]
const MAX_ZIP_ENTRIES: usize = 4096;

/// Returns the GitHub Releases web page URL for `repo_slug`.
pub fn releases_page_url(repo_slug: &str) -> String {
    format!("https://github.com/{repo_slug}/releases")
}

/// Returns `true` when enough time has elapsed since `last_check_epoch` for an automatic check.
pub const fn should_auto_check(last_check_epoch: Option<u64>, now_epoch: u64) -> bool {
    match last_check_epoch {
        None | Some(0) => true,
        Some(last) => now_epoch.saturating_sub(last) >= AUTO_CHECK_INTERVAL_SECS,
    }
}

/// Formats a byte count into a concise human-readable string (`B`, `KB`, `MB`, `GB`).
pub fn format_update_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Resolves the OS-appropriate local cache directory for verified update packages.
pub fn default_updates_cache_dir() -> CoreResult<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(local).join("GitRust").join("updates"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("GitRust")
                .join("updates"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(xdg).join("gitrust").join("updates"));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home)
                .join(".cache")
                .join("gitrust")
                .join("updates"));
        }
    }
    Ok(std::env::temp_dir().join("gitrust-updates"))
}

/// Target platform/architecture used to pick the recommended installer/archive asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReleasePlatform {
    WindowsX64,
    WindowsArm64,
    MacosArm64,
    MacosX64,
    LinuxX64,
    LinuxArm64,
}

impl ReleasePlatform {
    /// Detects the compile-time host target platform.
    pub const fn current() -> Self {
        #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
        {
            Self::WindowsArm64
        }
        #[cfg(all(target_os = "windows", not(target_arch = "aarch64")))]
        {
            Self::WindowsX64
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Self::MacosArm64
        }
        #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
        {
            Self::MacosX64
        }
        #[cfg(all(
            not(target_os = "windows"),
            not(target_os = "macos"),
            target_arch = "aarch64"
        ))]
        {
            Self::LinuxArm64
        }
        #[cfg(all(
            not(target_os = "windows"),
            not(target_os = "macos"),
            not(target_arch = "aarch64")
        ))]
        {
            Self::LinuxX64
        }
    }

    /// Preferred filename patterns in descending priority order.
    pub const fn preferred_patterns(self) -> &'static [&'static str] {
        match self {
            Self::WindowsX64 => &[
                "windows-x64-setup.exe",
                "windows-x64.msi",
                "win64.msi",
                "windows-x64.zip",
                "x86_64-pc-windows",
            ],
            Self::WindowsArm64 => &[
                "windows-arm64-setup.exe",
                "windows-arm64.msi",
                "windows-arm64.zip",
                "aarch64-pc-windows",
            ],
            Self::MacosArm64 => &[
                "macos-arm64.dmg",
                "darwin-arm64.dmg",
                "universal.dmg",
                "aarch64-apple-darwin",
            ],
            Self::MacosX64 => &[
                "macos-x64.dmg",
                "darwin-x64.dmg",
                "universal.dmg",
                "x86_64-apple-darwin",
            ],
            Self::LinuxX64 => &[
                "linux-x64.AppImage",
                "amd64.deb",
                "linux-x64.tar.gz",
                "x86_64-unknown-linux",
            ],
            Self::LinuxArm64 => &[
                "linux-arm64.AppImage",
                "arm64.deb",
                "linux-arm64.tar.gz",
                "aarch64-unknown-linux",
            ],
        }
    }
}


/// Downloadable release artifact with its optional verified SHA-256 hex digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
}

/// Parsed GitHub Releases manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseManifest {
    pub tag_name: String,
    pub name: String,
    pub version: SemVer,
    pub release_url: String,
    pub notes: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub assets: Vec<ReleaseAsset>,
}

/// Result of comparing the running `GitRust` build against the latest GitHub release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpToDate {
        current_version: SemVer,
        latest_version: SemVer,
    },
    /// GitHub Releases API returned HTTP 404 (no published releases yet).
    NoPublishedReleases { current_version: SemVer },
    UpdateAvailable {
        current_version: SemVer,
        latest_version: SemVer,
        tag_name: String,
        release_name: String,
        release_url: String,
        notes: String,
        published_at: Option<String>,
        recommended_asset: Option<ReleaseAsset>,
    },
}

/// Sub-stage reported during release asset download & verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateDownloadStage {
    Downloading,
    VerifyingChecksum,
    Extracting,
    VerifyingSignature,
}

/// Live progress telemetry emitted while downloading and preparing an update package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateDownloadProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<u8>,
    pub stage: UpdateDownloadStage,
}

/// Verified, ready-to-install update package staged in the local cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedUpdate {
    pub version: SemVer,
    pub tag_name: String,
    pub release_url: String,
    pub asset_name: String,
    pub package_path: PathBuf,
    /// Extracted replacement binary/bundle path when atomic in-place relaunch is supported.
    pub staged_replace_path: Option<PathBuf>,
    /// Writable running executable or `.app` bundle target for in-place replacement.
    pub install_target: Option<PathBuf>,
}

impl PreparedUpdate {
    /// Returns `true` when applying this update can replace the running app and relaunch automatically.
    pub const fn can_in_place_restart(&self) -> bool {
        self.staged_replace_path.is_some() && self.install_target.is_some()
    }
}

/// Action the host UI should take after [`apply_downloaded_update`] succeeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateInstallAction {
    /// Detached updater helper launched; the app should quit now to finish replacing & relaunching.
    RestartNow,
    /// Native OS installer or verified package was opened directly for the user.
    OpenedInstaller,
}

#[derive(Debug, Deserialize)]
struct GhReleasePayload {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GhAssetPayload>,
}

#[derive(Debug, Deserialize)]
struct GhAssetPayload {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Parses a GitHub Releases API JSON response and attaches checksums from an optional `SHA256SUMS`
/// manifest string. Rejects unpublished `draft: true` releases.
pub fn parse_github_release_manifest(
    json_body: &str,
    checksums_text: Option<&str>,
) -> CoreResult<ReleaseManifest> {
    let payload: GhReleasePayload =
        serde_json::from_str(json_body).map_err(|e| CoreError::Serialization {
            context: "parsing GitHub release manifest".to_string(),
            detail: e.to_string(),
        })?;
    if payload.draft {
        return Err(CoreError::invalid_input(
            "ignoring unpublished draft GitHub release",
        ));
    }
    let version = SemVer::parse(&payload.tag_name)?;
    let checksum_map = checksums_text.map_or_default(parse_sha256_manifest);

    let assets = payload
        .assets
        .into_iter()
        .map(|a| {
            let sha256 = checksum_map.get(&a.name).cloned();
            ReleaseAsset {
                name: a.name,
                download_url: a.browser_download_url,
                size_bytes: a.size,
                sha256,
            }
        })
        .collect();

    let release_name = payload
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| payload.tag_name.clone(), ToOwned::to_owned);

    Ok(ReleaseManifest {
        tag_name: payload.tag_name,
        name: release_name,
        version,
        release_url: payload.html_url,
        notes: payload.body.unwrap_or_default(),
        published_at: payload.published_at,
        prerelease: payload.prerelease,
        assets,
    })
}

/// Selects the best matching release artifact for `platform` (ignoring `.sha256` sidecar files).
pub fn select_platform_asset(
    manifest: &ReleaseManifest,
    platform: ReleasePlatform,
) -> Option<ReleaseAsset> {
    let candidates: Vec<&ReleaseAsset> = manifest
        .assets
        .iter()
        .filter(|a| {
            let lower = a.name.to_ascii_lowercase();
            let ext_is_meta = Path::new(&a.name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("sha256") || e.eq_ignore_ascii_case("sig"));
            !ext_is_meta && lower != "sha256sums" && lower != "sha256sums.txt"
        })
        .collect();

    for pattern in platform.preferred_patterns() {
        let pat_lower = pattern.to_ascii_lowercase();
        if let Some(found) = candidates
            .iter()
            .find(|a| a.name.to_ascii_lowercase().contains(&pat_lower))
        {
            return Some((*found).clone());
        }
    }
    None
}

/// Evaluates whether `manifest` offers a newer version than `current_version`.
pub fn evaluate_update(
    current_version: &str,
    manifest: &ReleaseManifest,
    platform: ReleasePlatform,
) -> CoreResult<UpdateCheckResult> {
    let current = SemVer::parse(current_version)?;
    if manifest.version > current {
        let recommended_asset = select_platform_asset(manifest, platform);
        Ok(UpdateCheckResult::UpdateAvailable {
            current_version: current,
            latest_version: manifest.version.clone(),
            tag_name: manifest.tag_name.clone(),
            release_name: manifest.name.clone(),
            release_url: manifest.release_url.clone(),
            notes: manifest.notes.clone(),
            published_at: manifest.published_at.clone(),
            recommended_asset,
        })
    } else {
        Ok(UpdateCheckResult::UpToDate {
            current_version: current,
            latest_version: manifest.version.clone(),
        })
    }
}

/// Checks GitHub Releases (`https://api.github.com/repos/{repo_slug}/releases/latest`) for a newer
/// version and resolves the SHA-256 checksum for the recommended platform artifact.
pub fn check_for_updates(current_version: &str, repo_slug: &str) -> CoreResult<UpdateCheckResult> {
    let url = format!("https://api.github.com/repos/{repo_slug}/releases/latest");
    check_for_updates_from_url(current_version, &url, ReleasePlatform::current())
}

/// Checks a specific GitHub Releases API endpoint URL (used directly by offline integration tests).
///
/// Only downloads the checksum file needed for the single recommended platform asset (preferring
/// `<asset>.sha256` sidecar, falling back to `SHA256SUMS.txt` / `SHA256SUMS`), propagating
/// checksum fetch/parse failures instead of silently swallowing them.
pub fn check_for_updates_from_url(
    current_version: &str,
    release_api_url: &str,
    platform: ReleasePlatform,
) -> CoreResult<UpdateCheckResult> {
    let current = SemVer::parse(current_version)?;
    let json_body = match http_get_string_with_retry(release_api_url, None) {
        Ok(body) => body,
        Err(CoreError::Network {
            status: Some(404), ..
        }) => {
            return Ok(UpdateCheckResult::NoPublishedReleases {
                current_version: current,
            });
        }
        Err(err) => return Err(err),
    };
    let manifest = parse_github_release_manifest(&json_body, None)?;

    if manifest.version <= current {
        return Ok(UpdateCheckResult::UpToDate {
            current_version: current,
            latest_version: manifest.version,
        });
    }

    let mut recommended_asset = select_platform_asset(&manifest, platform);
    if let Some(asset) = recommended_asset.as_mut()
        && asset.sha256.is_none()
    {
        asset.sha256 = resolve_asset_sha256(&manifest, &asset.name)?;
    }

    Ok(UpdateCheckResult::UpdateAvailable {
        current_version: current,
        latest_version: manifest.version,
        tag_name: manifest.tag_name,
        release_name: manifest.name,
        release_url: manifest.release_url,
        notes: manifest.notes,
        published_at: manifest.published_at,
        recommended_asset,
    })
}

fn resolve_asset_sha256(
    manifest: &ReleaseManifest,
    target_asset_name: &str,
) -> CoreResult<Option<String>> {
    let sidecar_name = format!("{target_asset_name}.sha256");
    let sidecar_asset = manifest
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(&sidecar_name));
    let sums_asset = manifest.assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower == "sha256sums.txt" || lower == "sha256sums"
    });

    let mut sidecar_err: Option<CoreError> = None;
    if let Some(sidecar) = sidecar_asset {
        match http_get_string_with_retry(&sidecar.download_url, None) {
            Ok(body) => {
                if let Some(hex) = parse_single_sha256_file(&body) {
                    return Ok(Some(hex));
                }
                sidecar_err = Some(CoreError::invalid_input(format!(
                    "malformed SHA-256 sidecar `{}`",
                    sidecar.name
                )));
            }
            Err(err) => sidecar_err = Some(err),
        }
    }

    if let Some(sums) = sums_asset {
        let sums_body = http_get_string_with_retry(&sums.download_url, None)?;
        let map = parse_sha256_manifest(&sums_body);
        if let Some(hex) = map.get(target_asset_name) {
            return Ok(Some(hex.clone()));
        }
    }

    if let Some(err) = sidecar_err {
        return Err(err);
    }
    Ok(None)
}

/// Downloads a release artifact into `dest_dir`, verifies its SHA-256 checksum strictly before
/// exposing the final file, and deletes any temporary partial file on mismatch or error.
pub fn download_and_verify_release_asset(
    asset: &ReleaseAsset,
    dest_dir: &Path,
) -> CoreResult<PathBuf> {
    download_and_verify_release_asset_with_progress(asset, dest_dir, None, &mut |_| {})
}

/// Downloads a release artifact with streaming progress callbacks, cancellation support, 3-attempt
/// transient retry/backoff + macOS proxy fallback, and verified local cache reuse.
#[allow(clippy::too_many_lines)]
pub fn download_and_verify_release_asset_with_progress(
    asset: &ReleaseAsset,
    dest_dir: &Path,
    cancel: Option<&CancellationToken>,
    on_progress: &mut impl FnMut(UpdateDownloadProgress),
) -> CoreResult<PathBuf> {
    let expected_hex = asset.sha256.as_deref().ok_or_else(|| {
        CoreError::invalid_input(format!(
            "refusing to download unverified release asset `{}` without SHA-256 digest",
            asset.name
        ))
    })?;
    if !is_valid_sha256_hex(expected_hex) {
        return Err(CoreError::invalid_input(format!(
            "invalid SHA-256 digest for release asset `{}`",
            asset.name
        )));
    }
    validate_update_url(&asset.download_url)?;
    if asset.size_bytes > MAX_UPDATE_BYTES {
        return Err(CoreError::invalid_input(format!(
            "refusing to download release asset `{}`: declared size ({}) exceeds maximum allowed limit ({})",
            asset.name,
            format_update_bytes(asset.size_bytes),
            format_update_bytes(MAX_UPDATE_BYTES),
        )));
    }
    let safe_name = validate_safe_single_segment(&asset.name, "release asset filename")?;
    if safe_name.starts_with('.') {
        return Err(CoreError::invalid_input(format!(
            "unsafe hidden asset filename `{safe_name}`"
        )));
    }

    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(CoreError::Cancelled {
            reason: "update download cancelled".to_string(),
        });
    }

    std::fs::create_dir_all(dest_dir)
        .map_err(|e| CoreError::io("creating update download directory", e))?;
    let final_path = dest_dir.join(safe_name);
    let part_path = dest_dir.join(format!("{safe_name}.part"));
    let _ = std::fs::remove_file(&part_path);

    let total_hint = (asset.size_bytes > 0).then_some(asset.size_bytes);
    let expected_lower = expected_hex.to_ascii_lowercase();

    // Reuse an existing verified cached package when its size and SHA-256 match.
    if final_path.is_file() {
        let within_cap = std::fs::metadata(&final_path).is_ok_and(|m| m.len() <= MAX_UPDATE_BYTES);
        on_progress(UpdateDownloadProgress {
            downloaded_bytes: asset.size_bytes,
            total_bytes: total_hint,
            percent: Some(100),
            stage: UpdateDownloadStage::VerifyingChecksum,
        });
        if within_cap
            && sha256_file(&final_path)
                .is_ok_and(|actual| constant_time_eq_ascii(&actual, &expected_lower))
        {
            return Ok(final_path);
        }
        let _ = std::fs::remove_file(&final_path);
    }

    let attempts = build_proxy_attempts(detect_system_proxy_for_url(&asset.download_url), 3);
    let backoff = [Duration::from_millis(800), Duration::from_millis(1600)];
    let mut last_err: Option<CoreError> = None;

    for (idx, proxy) in attempts.iter().enumerate() {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            let _ = std::fs::remove_file(&part_path);
            return Err(CoreError::Cancelled {
                reason: "update download cancelled".to_string(),
            });
        }
        let _ = std::fs::remove_file(&part_path);

        match stream_download_once(
            &asset.download_url,
            &part_path,
            total_hint,
            proxy.as_deref(),
            cancel,
            on_progress,
        ) {
            Ok((actual_hex, downloaded_bytes)) => {
                on_progress(UpdateDownloadProgress {
                    downloaded_bytes,
                    total_bytes: total_hint.or(Some(downloaded_bytes)),
                    percent: Some(100),
                    stage: UpdateDownloadStage::VerifyingChecksum,
                });
                if !constant_time_eq_ascii(&actual_hex, &expected_lower) {
                    let _ = std::fs::remove_file(&part_path);
                    return Err(CoreError::InvalidInput {
                        detail: format!(
                            "SHA-256 verification failed for `{safe_name}`: expected {expected_hex}, got {actual_hex}"
                        ),
                    });
                }
                if std::fs::rename(&part_path, &final_path).is_err() {
                    std::fs::copy(&part_path, &final_path)
                        .map_err(|e| CoreError::io("moving verified update file", e))?;
                    let _ = std::fs::remove_file(&part_path);
                }
                return Ok(final_path);
            }
            Err(err @ CoreError::Cancelled { .. }) => {
                let _ = std::fs::remove_file(&part_path);
                return Err(err);
            }
            Err(err) => {
                let _ = std::fs::remove_file(&part_path);
                let has_next = idx + 1 < attempts.len();
                if has_next && is_retryable_core_error(&err) {
                    if !sleep_with_cancel(backoff[idx], cancel) {
                        return Err(CoreError::Cancelled {
                            reason: "update download cancelled".to_string(),
                        });
                    }
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| CoreError::network(None, "update download failed")))
}

/// Downloads, verifies, and stages an update package inside `cache_root/<version>/`, cleaning up
/// stale version directories and preparing in-place replacement when supported by the current OS.
pub fn download_and_prepare_update(
    version: &SemVer,
    tag_name: &str,
    release_url: &str,
    asset: &ReleaseAsset,
    cache_root: &Path,
    cancel: Option<&CancellationToken>,
    on_progress: &mut impl FnMut(UpdateDownloadProgress),
) -> CoreResult<PreparedUpdate> {
    let version_str = version.to_string();
    validate_safe_single_segment(&version_str, "release version")?;

    std::fs::create_dir_all(cache_root)
        .map_err(|e| CoreError::io("creating update cache directory", e))?;
    cleanup_old_update_dirs(cache_root, &version_str);

    let version_dir = cache_root.join(&version_str);
    let package_path =
        download_and_verify_release_asset_with_progress(asset, &version_dir, cancel, on_progress)?;

    let (staged_replace_path, install_target) = prepare_platform_staging(
        &package_path,
        &version_dir,
        asset.size_bytes,
        cancel,
        on_progress,
    )?;

    Ok(PreparedUpdate {
        version: version.clone(),
        tag_name: tag_name.to_string(),
        release_url: release_url.to_string(),
        asset_name: asset.name.clone(),
        package_path,
        staged_replace_path,
        install_target,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn sha256_matches_nist_fips_180_4_test_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert!(
            verify_sha256_bytes(
                b"abc",
                "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
            )
            .is_ok()
        );
        assert!(
            verify_sha256_bytes(
                b"abd",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            )
            .is_err()
        );
    }

    #[test]
    fn semver_ordering_and_manifest_platform_selection() {
        let v1 = SemVer::parse("0.1.0").expect("v1");
        let v2_rc = SemVer::parse("v0.2.0-rc.1").expect("v2_rc");
        let v2 = SemVer::parse("v0.2.0").expect("v2");
        assert!(v1 < v2_rc);
        assert!(v2_rc < v2);

        let sha_win = sha256_hex(b"win-installer-bytes");
        let json = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/TheRaven815/gitrust/releases/tag/v0.2.0",
            "body": "Release notes",
            "published_at": "2026-12-10T00:00:00Z",
            "assets": [
                {"name": "gitrust-0.2.0-windows-x64.msi", "browser_download_url": "https://example.invalid/win.msi", "size": 19},
                {"name": "gitrust-0.2.0-macos-arm64.dmg", "browser_download_url": "https://example.invalid/mac.dmg", "size": 20},
                {"name": "gitrust-0.2.0-linux-x64.AppImage", "browser_download_url": "https://example.invalid/linux.AppImage", "size": 21}
            ]
        }"#;
        let sums = format!("{sha_win}  gitrust-0.2.0-windows-x64.msi\n");
        let manifest = parse_github_release_manifest(json, Some(&sums)).expect("manifest");
        let eval = evaluate_update("0.1.0", &manifest, ReleasePlatform::WindowsX64).expect("eval");
        match eval {
            UpdateCheckResult::UpdateAvailable {
                latest_version,
                recommended_asset,
                ..
            } => {
                assert_eq!(latest_version, v2);
                let asset = recommended_asset.expect("windows asset");
                assert_eq!(asset.name, "gitrust-0.2.0-windows-x64.msi");
                assert_eq!(asset.sha256.as_deref(), Some(sha_win.as_str()));
            }
            UpdateCheckResult::UpToDate { .. } | UpdateCheckResult::NoPublishedReleases { .. } => {
                panic!("expected update available");
            }
        }

        let up_to_date =
            evaluate_update("0.2.0", &manifest, ReleasePlatform::WindowsX64).expect("up to date");
        assert!(matches!(up_to_date, UpdateCheckResult::UpToDate { .. }));
    }

    #[test]
    fn offline_loopback_update_check_and_sha256_verification() {
        use std::io::BufRead;
        use std::net::TcpListener;

        let payload = b"gitrust-verified-release-archive-binary-payload";
        let valid_sha = sha256_hex(payload);

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");

        let release_json = format!(
            r#"{{
                "tag_name": "v1.2.3",
                "html_url": "{base}/releases/v1.2.3",
                "body": "Security & perf release",
                "assets": [
                    {{"name": "gitrust-1.2.3-windows-x64.zip", "browser_download_url": "{base}/dl/win.zip", "size": {}}},
                    {{"name": "SHA256SUMS.txt", "browser_download_url": "{base}/dl/SHA256SUMS.txt", "size": 128}}
                ]
            }}"#,
            payload.len()
        );
        let sums_body = format!("{valid_sha}  gitrust-1.2.3-windows-x64.zip\n");

        let server = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = std::io::BufReader::new(stream.try_clone().expect("clone"));
                let mut req_line = String::new();
                let _ = reader.read_line(&mut req_line);
                // Drain headers
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line.trim().is_empty() {
                        break;
                    }
                    line.clear();
                }

                let (content_type, body): (&str, Vec<u8>) = if req_line.contains("/latest") {
                    ("application/json", release_json.as_bytes().to_vec())
                } else if req_line.contains("SHA256SUMS.txt") {
                    ("text/plain", sums_body.as_bytes().to_vec())
                } else if req_line.contains("/dl/tampered.zip") {
                    ("application/octet-stream", b"TAMPERED_BYTES".to_vec())
                } else {
                    ("application/octet-stream", payload.to_vec())
                };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });

        let result = check_for_updates_from_url(
            "0.1.0",
            &format!("{base}/latest"),
            ReleasePlatform::WindowsX64,
        )
        .expect("check updates");

        let asset = match result {
            UpdateCheckResult::UpdateAvailable {
                recommended_asset, ..
            } => recommended_asset.expect("asset"),
            UpdateCheckResult::UpToDate { .. } | UpdateCheckResult::NoPublishedReleases { .. } => {
                panic!("expected update");
            }
        };
        assert_eq!(asset.sha256.as_deref(), Some(valid_sha.as_str()));

        let tmp = std::env::temp_dir().join(format!("gitrust_upd_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        // Valid SHA-256 download succeeds.
        let downloaded = download_and_verify_release_asset(&asset, &tmp).expect("verified dl");
        assert!(downloaded.is_file());
        assert!(verify_sha256_file(&downloaded, &valid_sha).is_ok());

        // Tampered download is rejected and cleaned up.
        let mut tampered = asset;
        tampered.name = "tampered.zip".to_string();
        tampered.download_url = format!("{base}/dl/tampered.zip");
        assert!(download_and_verify_release_asset(&tampered, &tmp).is_err());
        assert!(!tmp.join("tampered.zip").exists());
        assert!(!tmp.join("tampered.zip.part").exists());

        let _ = server.join();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn semver_2_0_0_strict_parsing_and_prerelease_precedence() {
        // Strict rejections
        assert!(SemVer::parse("vv1.0.0").is_err());
        assert!(SemVer::parse("1.2.3.4").is_err());
        assert!(SemVer::parse("1.0.0-").is_err());
        assert!(SemVer::parse("1.0.0-beta..1").is_err());
        assert!(SemVer::parse("1.0.0-beta/1").is_err());

        // Numeric prerelease ordering: beta.2 < beta.10
        let beta2 = SemVer::parse("v1.0.0-beta.2").expect("beta2");
        let beta10 = SemVer::parse("v1.0.0-beta.10").expect("beta10");
        assert!(beta2 < beta10);

        // Numeric < alphanumeric, shorter < longer, prerelease < stable
        let num = SemVer::parse("1.0.0-1").expect("num");
        let alpha = SemVer::parse("1.0.0-alpha").expect("alpha");
        let alpha1 = SemVer::parse("1.0.0-alpha.1").expect("alpha1");
        let stable = SemVer::parse("1.0.0+build.42").expect("stable");
        assert!(num < alpha);
        assert!(alpha < alpha1);
        assert!(alpha1 < beta2);
        assert!(beta10 < stable);
    }

    #[test]
    fn draft_releases_are_rejected_and_auto_check_cooldown_works() {
        let draft_json = r#"{
            "tag_name": "v9.9.9",
            "draft": true,
            "html_url": "https://github.com/TheRaven815/gitrust/releases/tag/v9.9.9",
            "assets": []
        }"#;
        assert!(parse_github_release_manifest(draft_json, None).is_err());

        assert!(should_auto_check(None, 1_000));
        assert!(should_auto_check(Some(0), 1_000));
        assert!(!should_auto_check(
            Some(1_000),
            1_000 + AUTO_CHECK_INTERVAL_SECS - 1
        ));
        assert!(should_auto_check(
            Some(1_000),
            1_000 + AUTO_CHECK_INTERVAL_SECS
        ));
    }

    #[test]
    fn macos_scutil_proxy_parser_handles_exceptions_and_fallback() {
        let scutil = r"
<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
    2 : localhost
  }
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7891
  HTTPSProxy : 127.0.0.1
}
";
        assert_eq!(
            crate::proxy::extract_url_host(
                "https://api.github.com/repos/TheRaven815/gitrust/releases/latest"
            ),
            Some("api.github.com")
        );
        assert_eq!(
            crate::proxy::parse_macos_scutil_proxy(scutil, "api.github.com").as_deref(),
            Some("http://127.0.0.1:7891")
        );
        assert_eq!(
            crate::proxy::parse_macos_scutil_proxy(scutil, "localhost"),
            None
        );
        assert_eq!(
            crate::proxy::parse_macos_scutil_proxy(scutil, "printer.local"),
            None
        );
        assert_eq!(
            crate::proxy::parse_macos_scutil_proxy(scutil, "169.254.12.34"),
            None
        );

        let attempts = build_proxy_attempts(Some("http://127.0.0.1:7891".to_string()), 3);
        assert_eq!(
            attempts,
            vec![
                Some("http://127.0.0.1:7891".to_string()),
                Some("http://127.0.0.1:7891".to_string()),
                None,
            ]
        );
    }

    #[test]
    fn loopback_404_returns_no_published_releases_and_cache_reuse_skips_network() {
        use std::io::BufRead;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 404");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = std::io::BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line.trim().is_empty() {
                        break;
                    }
                    line.clear();
                }
                let body = r#"{"message":"Not Found"}"#;
                let resp = format!(
                    "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let res = check_for_updates_from_url(
            "0.1.0",
            &format!("http://{addr}/latest"),
            ReleasePlatform::WindowsX64,
        )
        .expect("404 handled cleanly");
        assert!(matches!(res, UpdateCheckResult::NoPublishedReleases { .. }));
        let _ = server.join();

        // Cache reuse test: pre-populate a verified file and point URL to unreachable port.
        let tmp = std::env::temp_dir().join(format!("gitrust_upd_cache_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir");
        let payload = b"cached-installer-bytes";
        let sha = sha256_hex(payload);
        let cached_path = tmp.join("gitrust-0.2.0-windows-x64.msi");
        std::fs::write(&cached_path, payload).expect("write cached");

        let asset = ReleaseAsset {
            name: "gitrust-0.2.0-windows-x64.msi".to_string(),
            download_url: "http://127.0.0.1:1/unreachable.msi".to_string(),
            size_bytes: payload.len() as u64,
            sha256: Some(sha),
        };
        let mut stages = Vec::new();
        let reused =
            download_and_verify_release_asset_with_progress(&asset, &tmp, None, &mut |p| {
                stages.push(p.stage);
            })
            .expect("reused cached asset");
        assert_eq!(reused, cached_path);
        assert!(stages.contains(&UpdateDownloadStage::VerifyingChecksum));

        // Pre-cancelled download returns Cancelled without hitting network.
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = download_and_verify_release_asset_with_progress(
            &asset,
            &tmp,
            Some(&cancel),
            &mut |_| {},
        )
        .expect_err("cancelled");
        assert!(matches!(err, CoreError::Cancelled { .. }));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn build_test_zip(entries: &[(&str, &[u8], u16, u16, u32)]) -> Vec<u8> {
        let mut archive = Vec::new();
        let mut central = Vec::new();

        for &(name, raw_data, method, version_made_by, external_attr) in entries {
            let mut crc = flate2::Crc::new();
            crc.update(raw_data);
            let crc_val = crc.sum();

            let compressed = if method == 8 {
                let mut enc =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                enc.write_all(raw_data).expect("deflate");
                enc.finish().expect("finish deflate")
            } else {
                raw_data.to_vec()
            };

            let local_off = archive.len() as u32;
            let name_bytes = name.as_bytes();
            let comp_len = compressed.len() as u32;
            let uncomp_len = raw_data.len() as u32;

            // Local file header
            archive.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            archive.extend_from_slice(&20u16.to_le_bytes());
            archive.extend_from_slice(&0u16.to_le_bytes());
            archive.extend_from_slice(&method.to_le_bytes());
            archive.extend_from_slice(&0u16.to_le_bytes());
            archive.extend_from_slice(&0u16.to_le_bytes());
            archive.extend_from_slice(&crc_val.to_le_bytes());
            archive.extend_from_slice(&comp_len.to_le_bytes());
            archive.extend_from_slice(&uncomp_len.to_le_bytes());
            archive.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            archive.extend_from_slice(&0u16.to_le_bytes());
            archive.extend_from_slice(name_bytes);
            archive.extend_from_slice(&compressed);

            // Central directory header
            central.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            central.extend_from_slice(&version_made_by.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc_val.to_le_bytes());
            central.extend_from_slice(&comp_len.to_le_bytes());
            central.extend_from_slice(&uncomp_len.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&external_attr.to_le_bytes());
            central.extend_from_slice(&local_off.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }

        let cd_offset = archive.len() as u32;
        let cd_size = central.len() as u32;
        let count = entries.len() as u16;
        archive.extend_from_slice(&central);

        // End of central directory
        archive.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&count.to_le_bytes());
        archive.extend_from_slice(&count.to_le_bytes());
        archive.extend_from_slice(&cd_size.to_le_bytes());
        archive.extend_from_slice(&cd_offset.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive
    }

    #[test]
    fn updater_enforces_https_and_max_download_size_cap() {
        use std::io::BufRead;
        use std::net::TcpListener;

        assert!(
            validate_update_url("https://github.com/org/repo/releases/download/v1/app.zip").is_ok()
        );
        assert!(validate_update_url("http://127.0.0.1:8080/app.zip").is_ok());
        for bad in [
            "http://example.com/app.zip",
            "http://127.0.0.1:80@evil.com/app.zip",
            "http://localhost:80@evil.com/app.zip",
            "https://user:pass@evil.com/app.zip",
            "file:///C:/Windows/System32/calc.exe",
            "https://github.com/app.zip\r\nInjected: 1",
            "",
        ] {
            assert!(
                validate_update_url(bad).is_err(),
                "expected validate_update_url({bad:?}) to fail"
            );
        }

        // Declared size exceeding MAX_UPDATE_BYTES is rejected before network I/O.
        let oversized = ReleaseAsset {
            name: "huge.zip".to_string(),
            download_url: "https://example.invalid/huge.zip".to_string(),
            size_bytes: MAX_UPDATE_BYTES + 1,
            sha256: Some(sha256_hex(b"x")),
        };
        let tmp = std::env::temp_dir().join(format!("gitrust_upd_cap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(download_and_verify_release_asset(&oversized, &tmp).is_err());

        // Streaming body exceeding cap aborts and cleans up `.part`.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind cap server");
        let addr = listener.local_addr().expect("addr");
        let body = vec![b'A'; 4096];
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = std::io::BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line.trim().is_empty() {
                        break;
                    }
                    line.clear();
                }
                let hdr = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        std::fs::create_dir_all(&tmp).expect("mkdir");
        let part = tmp.join("over.part");
        let res = stream_download_once_with_cap(
            &format!("http://{addr}/over.zip"),
            &part,
            None,
            None,
            1024,
            None,
            &mut |_| {},
        );
        assert!(res.is_err());
        assert!(!part.exists());
        let _ = server.join();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn zip_extractor_handles_valid_archives_and_blocks_zip_slip_symlinks_and_bombs() {
        let tmp = std::env::temp_dir().join(format!("gitrust_upd_zip_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir");

        // Valid archive with stored + deflated entries
        let valid_zip = build_test_zip(&[
            ("gitrust.exe", b"MZ-valid-stored", 0, 20, 0),
            (
                "sub/readme.txt",
                b"deflated-hello-world-repeated-repeated",
                8,
                20,
                0,
            ),
        ]);
        let valid_path = tmp.join("valid.zip");
        let valid_out = tmp.join("out_valid");
        std::fs::write(&valid_path, &valid_zip).expect("write valid zip");
        extract_zip_safely_with_limit(&valid_path, &valid_out, 1024 * 1024, None)
            .expect("extract valid zip");
        assert_eq!(
            std::fs::read(valid_out.join("gitrust.exe")).expect("read exe"),
            b"MZ-valid-stored"
        );
        assert_eq!(
            std::fs::read(valid_out.join("sub").join("readme.txt")).expect("read sub"),
            b"deflated-hello-world-repeated-repeated"
        );

        // Zip Slip & ADS traversal entries must be rejected cleanly
        for bad_name in [
            "../evil.exe",
            "sub/../../evil.exe",
            "/abs/evil.exe",
            r"C:\evil.exe",
            "gitrust.exe:ads",
            "CON.txt",
        ] {
            let bad_zip = build_test_zip(&[(bad_name, b"pwn", 0, 20, 0)]);
            let bad_path = tmp.join("bad.zip");
            let bad_out = tmp.join("out_bad");
            std::fs::write(&bad_path, &bad_zip).expect("write bad zip");
            assert!(
                extract_zip_safely_with_limit(&bad_path, &bad_out, 1024 * 1024, None).is_err(),
                "expected Zip Slip entry {bad_name:?} to be rejected"
            );
            assert!(!tmp.join("evil.exe").exists());
        }

        // Unix symlink entry (`version_made_by` Unix=3, `S_IFLNK = 0o120000`) must be rejected
        let symlink_zip =
            build_test_zip(&[("link.exe", b"/etc/passwd", 0, 3 << 8, 0o120_777 << 16)]);
        let sym_path = tmp.join("sym.zip");
        std::fs::write(&sym_path, &symlink_zip).expect("write sym zip");
        assert!(
            extract_zip_safely_with_limit(&sym_path, &tmp.join("out_sym"), 1024 * 1024, None)
                .is_err()
        );

        // Zip bomb exceeding total uncompressed byte limit must be rejected
        let bomb_payload = vec![b'0'; 8192];
        let bomb_zip = build_test_zip(&[("gitrust.exe", &bomb_payload, 8, 20, 0)]);
        let bomb_path = tmp.join("bomb.zip");
        std::fs::write(&bomb_path, &bomb_zip).expect("write bomb zip");
        assert!(
            extract_zip_safely_with_limit(&bomb_path, &tmp.join("out_bomb"), 1024, None).is_err()
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn macos_codesign_and_windows_authenticode_validators_reject_untrusted_identities() {
        let adhoc = parse_macos_codesign_identity(
            "Executable=/tmp/GitRust.app/Contents/MacOS/gitrust\nIdentifier=com.gitrust.app\nSignature=adhoc\nTeamIdentifier=not set\n",
        );
        assert!(adhoc.adhoc);
        assert!(adhoc.team_id.is_none());
        assert!(validate_macos_codesign_match(None, &adhoc).is_err());

        let official = parse_macos_codesign_identity(
            "Identifier=com.gitrust.app\nAuthority=Developer ID Application: GitRust (TEAM123456)\nAuthority=Developer ID Certification Authority\nTeamIdentifier=TEAM123456\n",
        );
        let attacker = parse_macos_codesign_identity(
            "Identifier=com.gitrust.app\nAuthority=Developer ID Application: Evil Corp (EVIL999999)\nTeamIdentifier=EVIL999999\n",
        );
        let wrong_bundle = parse_macos_codesign_identity(
            "Identifier=com.other.app\nAuthority=Developer ID Application: GitRust (TEAM123456)\nTeamIdentifier=TEAM123456\n",
        );
        assert!(validate_macos_codesign_match(Some(&official), &official).is_ok());
        assert!(validate_macos_codesign_match(Some(&official), &attacker).is_err());
        assert!(validate_macos_codesign_match(Some(&official), &wrong_bundle).is_err());
        assert!(validate_macos_codesign_match(Some(&official), &adhoc).is_err());

        // Windows Authenticode JSON parsing & publisher matching
        let win_official = parse_windows_authenticode_json(
            r#"{"Status":"Valid","Thumbprint":"AABBCCDD","Subject":"CN=GitRust Contributors"}"#,
        )
        .expect("parse valid");
        let win_unsigned = parse_windows_authenticode_json(
            r#"{"Status":"NotSigned","Thumbprint":null,"Subject":null}"#,
        )
        .expect("parse unsigned");
        let win_tampered = parse_windows_authenticode_json(
            r#"{"Status":"HashMismatch","Thumbprint":"AABBCCDD","Subject":"CN=GitRust Contributors"}"#,
        )
        .expect("parse tampered");
        let win_other_signer = parse_windows_authenticode_json(
            r#"{"Status":"Valid","Thumbprint":"11223344","Subject":"CN=Unknown Publisher"}"#,
        )
        .expect("parse other");

        assert!(validate_windows_authenticode_match(Some(&win_official), &win_official).is_ok());
        assert!(validate_windows_authenticode_match(Some(&win_official), &win_unsigned).is_err());
        assert!(
            validate_windows_authenticode_match(Some(&win_official), &win_other_signer).is_err()
        );
        assert!(validate_windows_authenticode_match(Some(&win_official), &win_tampered).is_err());
        assert!(validate_windows_authenticode_match(Some(&win_unsigned), &win_tampered).is_err());
        assert!(validate_windows_authenticode_match(Some(&win_unsigned), &win_unsigned).is_ok());
        assert!(validate_windows_authenticode_match(Some(&win_unsigned), &win_official).is_ok());
    }

    #[test]
    fn prepare_platform_staging_propagates_cancel_and_replace_scripts_guard_live_parent_and_retry()
    {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = prepare_platform_staging(
            Path::new("dummy.zip"),
            Path::new("."),
            0,
            Some(&cancel),
            &mut |_| {},
        )
        .expect_err("cancelled token must not be swallowed");
        assert!(matches!(err, CoreError::Cancelled { .. }));

        // Windows script must exit cleanly if parent PID is still alive and retry Move-Item/Copy-Item.
        assert!(WINDOWS_PORTABLE_UPDATE_SCRIPT.contains("Invoke-WithRetry"));
        assert!(WINDOWS_PORTABLE_UPDATE_SCRIPT.contains(
            "if (Get-Process -Id $ParentPid -ErrorAction SilentlyContinue) {\n    exit 0\n}"
        ));
        assert!(WINDOWS_PORTABLE_UPDATE_SCRIPT.contains("Move-Item -LiteralPath $TargetExe"));
        assert!(WINDOWS_PORTABLE_UPDATE_SCRIPT.contains("Copy-Item -LiteralPath $SourceExe"));

        // macOS script must exit cleanly if parent PID is still alive before running `mv`.
        assert!(
            MACOS_REPLACE_UPDATE_SCRIPT
                .contains("if kill -0 \"$PID\" 2>/dev/null; then\n  exit 0\nfi")
        );
    }
}
