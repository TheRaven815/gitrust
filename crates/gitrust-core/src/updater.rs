//! SHA-256 verified in-app release update checker (GitHub Releases manifest + artifact
//! checksum verification).
//!
//! Includes a zero-`unsafe`, dependency-free FIPS 180-4 SHA-256 implementation verified against
//! NIST test vectors so release binaries are never accepted without a valid cryptographic digest.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::error::{CoreError, CoreResult};
use crate::git_cli::CancellationToken;
use crate::platform::{
    configure_background_command, open_with_default_app, validate_safe_single_segment,
};
use crate::security::redact_sensitive_text;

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

/// Parsed semantic version (`major.minor.patch[-pre]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    /// Parses a `SemVer` 2.0.0 version string such as `"0.2.0"`, `"v1.4.3"`, or `"1.0.0-rc.1"`.
    ///
    /// Rejects malformed tags such as `"vv1.0.0"`, `"1.2.3.4"`, `"1.0.0-"`, or `"1.0.0-beta..1"`.
    pub fn parse(raw: &str) -> CoreResult<Self> {
        let trimmed = raw.trim();
        // Strip at most ONE leading `v` / `V` so `"vv1.0.0"` is rejected.
        let trimmed = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        if trimmed.is_empty() {
            return Err(CoreError::invalid_input(format!("invalid semver: {raw}")));
        }

        // Discard build metadata (`+...`) per SemVer 2.0.0 §10.
        let without_build = trimmed.split('+').next().unwrap_or(trimmed);
        let (core, pre) = match without_build.split_once('-') {
            Some((_, "")) => {
                return Err(CoreError::invalid_input(format!(
                    "empty prerelease in semver: {raw}"
                )));
            }
            Some((c, p)) => {
                if p.split('.').any(|seg| {
                    seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }) {
                    return Err(CoreError::invalid_input(format!(
                        "invalid prerelease identifier in semver: {raw}"
                    )));
                }
                (c, Some(p.to_string()))
            }
            None => (without_build, None),
        };

        let mut parts = core.split('.');
        let major = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| CoreError::invalid_input(format!("invalid semver: {raw}")))?;
        let minor = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| CoreError::invalid_input(format!("invalid semver: {raw}")))?;
        let patch = match parts.next() {
            Some(s) => s
                .parse::<u64>()
                .map_err(|_| CoreError::invalid_input(format!("invalid semver: {raw}")))?,
            None => 0,
        };
        if parts.next().is_some() {
            return Err(CoreError::invalid_input(format!(
                "too many version segments in semver: {raw}"
            )));
        }
        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

/// Compares dot-separated prerelease identifiers per `SemVer` 2.0.0 §11.4:
/// numeric segments compare numerically (`beta.2 < beta.10`), numeric segments have lower
/// precedence than non-numeric segments, and shorter prefixes sort lower than longer ones.
fn cmp_prerelease(a: &str, b: &str) -> Ordering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.pre {
            Some(pre) => write!(f, "{}.{}.{}-{pre}", self.major, self.minor, self.patch),
            None => write!(f, "{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // Stable release is newer than prerelease of same tuple.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => cmp_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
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

/// Parses a `SHA256SUMS` / `*.sha256` manifest text into a `filename -> lowercase hex` map.
pub fn parse_sha256_manifest(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(hex_raw) = parts.next() else {
            continue;
        };
        let hex = hex_raw.trim().to_ascii_lowercase();
        if !is_valid_sha256_hex(&hex) {
            continue;
        }
        if let Some(rest) = parts.next() {
            let name = rest.trim().trim_start_matches('*').trim_start_matches("./");
            if !name.is_empty() {
                map.insert(name.to_string(), hex);
            }
        }
    }
    map
}

/// Extracts a standalone 64-character SHA-256 hex digest from a single-artifact `.sha256` file.
pub fn parse_single_sha256_file(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some(first) = line.split_whitespace().next() else {
            continue;
        };
        let hex = first.trim().to_ascii_lowercase();
        if is_valid_sha256_hex(&hex) {
            return Some(hex);
        }
    }
    None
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

fn stream_download_once(
    url: &str,
    part_path: &Path,
    total_hint: Option<u64>,
    proxy: Option<&str>,
    cancel: Option<&CancellationToken>,
    on_progress: &mut impl FnMut(UpdateDownloadProgress),
) -> CoreResult<(String, u64)> {
    stream_download_once_with_cap(
        url,
        part_path,
        total_hint,
        proxy,
        MAX_UPDATE_BYTES,
        cancel,
        on_progress,
    )
}

fn stream_download_once_with_cap(
    url: &str,
    part_path: &Path,
    total_hint: Option<u64>,
    proxy: Option<&str>,
    max_bytes: u64,
    cancel: Option<&CancellationToken>,
    on_progress: &mut impl FnMut(UpdateDownloadProgress),
) -> CoreResult<(String, u64)> {
    validate_update_url(url)?;
    let agent = build_update_http_agent_with_proxy(proxy, Duration::from_secs(60));
    let resp = agent
        .get(url)
        .set("User-Agent", concat!("GitRust/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(map_ureq_err)?;

    // Re-validate the final URL after any HTTP redirects so a redirect cannot downgrade HTTPS -> HTTP.
    validate_update_url(resp.get_url())?;

    let header_len = resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0);
    if let Some(len) = header_len
        && len > max_bytes
    {
        return Err(CoreError::invalid_input(format!(
            "update download size ({}) exceeds maximum allowed limit ({})",
            format_update_bytes(len),
            format_update_bytes(max_bytes),
        )));
    }
    let content_len = header_len.or(total_hint);

    on_progress(UpdateDownloadProgress {
        downloaded_bytes: 0,
        total_bytes: content_len,
        percent: Some(0),
        stage: UpdateDownloadStage::Downloading,
    });

    let mut reader = resp.into_reader();
    let mut file =
        File::create(part_path).map_err(|e| CoreError::io("creating temporary update file", e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 32 * 1024];
    let mut downloaded = 0u64;
    let mut last_emit = Instant::now();

    loop {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            drop(file);
            let _ = std::fs::remove_file(part_path);
            return Err(CoreError::Cancelled {
                reason: "update download cancelled".to_string(),
            });
        }
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let next_downloaded = downloaded.saturating_add(n as u64);
                if next_downloaded > max_bytes {
                    drop(file);
                    let _ = std::fs::remove_file(part_path);
                    return Err(CoreError::invalid_input(format!(
                        "update download exceeded maximum allowed size ({})",
                        format_update_bytes(max_bytes),
                    )));
                }
                hasher.update(&buf[..n]);
                if let Err(e) = file.write_all(&buf[..n]) {
                    drop(file);
                    let _ = std::fs::remove_file(part_path);
                    return Err(CoreError::io("writing downloaded update asset", e));
                }
                downloaded = next_downloaded;
                if last_emit.elapsed() >= Duration::from_millis(60) {
                    last_emit = Instant::now();
                    let percent = content_len
                        .filter(|&t| t > 0)
                        .map(|t| ((downloaded.saturating_mul(100)) / t).min(99) as u8);
                    on_progress(UpdateDownloadProgress {
                        downloaded_bytes: downloaded,
                        total_bytes: content_len,
                        percent,
                        stage: UpdateDownloadStage::Downloading,
                    });
                }
            }
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(part_path);
                return Err(CoreError::network(
                    None,
                    redact_sensitive_text(&format!("reading downloaded update stream: {e}")),
                ));
            }
        }
    }
    file.flush()
        .map_err(|e| CoreError::io("flushing downloaded update asset", e))?;
    drop(file);

    on_progress(UpdateDownloadProgress {
        downloaded_bytes: downloaded,
        total_bytes: content_len.or(Some(downloaded)),
        percent: Some(100),
        stage: UpdateDownloadStage::Downloading,
    });
    Ok((encode_hex_lower(&hasher.finalize()), downloaded))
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

/// Applies a verified [`PreparedUpdate`]: spawns an atomic in-place replace & relaunch helper when
/// running from a writable bundle/portable install, or launches the OS installer/package directly.
pub fn apply_downloaded_update(prepared: &PreparedUpdate) -> CoreResult<UpdateInstallAction> {
    #[cfg(target_os = "macos")]
    if let (Some(staged_app), Some(target_app)) =
        (&prepared.staged_replace_path, &prepared.install_target)
    {
        if !staged_app.is_dir() {
            return Err(CoreError::PathNotFound {
                path: staged_app.clone(),
            });
        }
        verify_macos_app_signature(staged_app)?;
        spawn_macos_replace_and_relaunch(staged_app, target_app, &prepared.package_path)?;
        return Ok(UpdateInstallAction::RestartNow);
    }

    #[cfg(windows)]
    if let (Some(staged_exe), Some(target_exe)) =
        (&prepared.staged_replace_path, &prepared.install_target)
    {
        if !staged_exe.is_file() {
            return Err(CoreError::PathNotFound {
                path: staged_exe.clone(),
            });
        }
        verify_windows_authenticode_signature(staged_exe)?;
        spawn_windows_portable_replace_and_relaunch(staged_exe, target_exe)?;
        return Ok(UpdateInstallAction::RestartNow);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if prepared
            .package_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("appimage"))
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                &prepared.package_path,
                std::fs::Permissions::from_mode(0o755),
            );
        }
    }

    open_with_default_app(&prepared.package_path)?;
    Ok(UpdateInstallAction::OpenedInstaller)
}

fn cleanup_old_update_dirs(root: &Path, keep_version: &str) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy() != keep_version {
            let path = entry.path();
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

#[allow(unused_variables)]
fn prepare_platform_staging(
    package_path: &Path,
    version_dir: &Path,
    asset_size: u64,
    cancel: Option<&CancellationToken>,
    on_progress: &mut impl FnMut(UpdateDownloadProgress),
) -> CoreResult<(Option<PathBuf>, Option<PathBuf>)> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(CoreError::Cancelled {
            reason: "update staging cancelled".to_string(),
        });
    }

    #[cfg(windows)]
    {
        let is_zip = package_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        if is_zip && let Some(target_exe) = detect_writable_windows_portable_exe() {
            on_progress(UpdateDownloadProgress {
                downloaded_bytes: asset_size,
                total_bytes: (asset_size > 0).then_some(asset_size),
                percent: Some(100),
                stage: UpdateDownloadStage::Extracting,
            });
            let staged_exe = extract_windows_portable_zip(package_path, version_dir, cancel)?;
            on_progress(UpdateDownloadProgress {
                downloaded_bytes: asset_size,
                total_bytes: (asset_size > 0).then_some(asset_size),
                percent: Some(100),
                stage: UpdateDownloadStage::VerifyingSignature,
            });
            verify_windows_authenticode_signature(&staged_exe)?;
            return Ok((Some(staged_exe), Some(target_exe)));
        }
        Ok((None, None))
    }

    #[cfg(target_os = "macos")]
    {
        let is_dmg = package_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("dmg"));
        if is_dmg {
            on_progress(UpdateDownloadProgress {
                downloaded_bytes: asset_size,
                total_bytes: (asset_size > 0).then_some(asset_size),
                percent: Some(100),
                stage: UpdateDownloadStage::Extracting,
            });
            let staged = extract_macos_app_from_dmg(package_path, version_dir, cancel)?;
            on_progress(UpdateDownloadProgress {
                downloaded_bytes: asset_size,
                total_bytes: (asset_size > 0).then_some(asset_size),
                percent: Some(100),
                stage: UpdateDownloadStage::VerifyingSignature,
            });
            verify_macos_app_signature(&staged)?;
            let target = detect_writable_macos_app_bundle();
            return Ok((Some(staged), target));
        }
        Ok((None, None))
    }

    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        Ok((None, None))
    }
}

#[cfg(windows)]
fn detect_writable_windows_portable_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let lower = exe.to_string_lossy().to_ascii_lowercase();
    // Never self-replace when running inside a Cargo development build tree.
    if lower.contains(r"\target\debug\") || lower.contains(r"\target\release\") {
        return None;
    }
    let dir = exe.parent()?;
    let probe = dir.join(format!(".gitrust-upd-probe-{}", std::process::id()));
    if std::fs::write(&probe, b"ok").is_ok() {
        let _ = std::fs::remove_file(&probe);
        Some(exe)
    } else {
        None
    }
}

#[cfg(windows)]
fn extract_windows_portable_zip(
    zip_path: &Path,
    version_dir: &Path,
    cancel: Option<&CancellationToken>,
) -> CoreResult<PathBuf> {
    let extract_dir = version_dir.join("extracted");
    extract_zip_safely_with_limit(zip_path, &extract_dir, MAX_EXTRACTED_ZIP_BYTES, cancel)?;
    let candidate = extract_dir.join("gitrust.exe");
    let is_regular = std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.file_type().is_file());
    if is_regular {
        Ok(candidate)
    } else {
        Err(CoreError::PathNotFound { path: candidate })
    }
}

/// Validates that an update download/manifest URL uses HTTPS (allowing strict loopback HTTP only
/// inside unit tests). Rejects cleartext HTTP, userinfo (`@`), and control characters.
fn validate_update_url(url: &str) -> CoreResult<()> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(CoreError::invalid_input(
            "update URL is empty or contains invalid characters",
        ));
    }
    if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        let rest = &trimmed[8..];
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() || authority.contains(['@', '\\']) {
            return Err(CoreError::invalid_input(
                "update HTTPS URL has an invalid host authority",
            ));
        }
        return Ok(());
    }
    #[cfg(test)]
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        let rest = &trimmed[7..];
        let authority = rest.split('/').next().unwrap_or("");
        if !authority.contains(['@', '?', '#', '\\'])
            && let Some((host, port_str)) = authority.split_once(':')
            && !port_str.is_empty()
            && port_str.bytes().all(|b| b.is_ascii_digit())
            && port_str.parse::<u16>().is_ok_and(|p| p > 0)
            && (host.eq_ignore_ascii_case("127.0.0.1") || host.eq_ignore_ascii_case("localhost"))
        {
            return Ok(());
        }
    }
    Err(CoreError::invalid_input(format!(
        "refusing non-HTTPS update URL `{}`",
        redact_sensitive_text(trimmed)
    )))
}

#[cfg_attr(not(windows), allow(dead_code))]
struct ZipCdEntry {
    name: String,
    compression_method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
    is_dir: bool,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn read_u16_le(bytes: &[u8], off: usize) -> CoreResult<u16> {
    let slice = bytes
        .get(off..off + 2)
        .ok_or_else(|| CoreError::invalid_input("truncated ZIP header"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn read_u32_le(bytes: &[u8], off: usize) -> CoreResult<u32> {
    let slice = bytes
        .get(off..off + 4)
        .ok_or_else(|| CoreError::invalid_input("truncated ZIP header"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn find_zip_eocd(file: &mut File, file_len: u64) -> CoreResult<(usize, u64, u64)> {
    if file_len < 22 {
        return Err(CoreError::invalid_input("invalid ZIP archive: too small"));
    }
    let search_len = file_len.min(65_535 + 22) as usize;
    let start_pos = file_len - search_len as u64;
    file.seek(SeekFrom::Start(start_pos))
        .map_err(|e| CoreError::io("seeking ZIP end of central directory", e))?;
    let mut tail = vec![0u8; search_len];
    file.read_exact(&mut tail)
        .map_err(|e| CoreError::io("reading ZIP end of central directory", e))?;

    let mut pos = tail.len().saturating_sub(22);
    loop {
        if tail.get(pos..pos + 4) == Some(&[0x50, 0x4b, 0x05, 0x06]) {
            let comment_len = usize::from(read_u16_le(&tail, pos + 20)?);
            if pos + 22 + comment_len == tail.len() {
                let entry_count = usize::from(read_u16_le(&tail, pos + 10)?);
                let cd_size = u64::from(read_u32_le(&tail, pos + 12)?);
                let cd_offset = u64::from(read_u32_le(&tail, pos + 16)?);
                if entry_count == usize::from(u16::MAX)
                    || cd_size == u64::from(u32::MAX)
                    || cd_offset == u64::from(u32::MAX)
                {
                    return Err(CoreError::invalid_input(
                        "ZIP64 update archives are not supported",
                    ));
                }
                return Ok((entry_count, cd_offset, cd_size));
            }
        }
        if pos == 0 {
            break;
        }
        pos -= 1;
    }
    Err(CoreError::invalid_input(
        "invalid ZIP archive: missing end of central directory record",
    ))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_zip_central_directory(file: &mut File, file_len: u64) -> CoreResult<Vec<ZipCdEntry>> {
    let (entry_count, cd_offset, cd_size) = find_zip_eocd(file, file_len)?;
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(CoreError::invalid_input(format!(
            "ZIP archive contains too many entries ({entry_count} > {MAX_ZIP_ENTRIES})"
        )));
    }
    if cd_offset.saturating_add(cd_size) > file_len || cd_size > MAX_UPDATE_METADATA_BYTES {
        return Err(CoreError::invalid_input(
            "ZIP central directory bounds are invalid",
        ));
    }
    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| CoreError::io("seeking ZIP central directory", e))?;
    let mut cd_buf = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd_buf)
        .map_err(|e| CoreError::io("reading ZIP central directory", e))?;

    let mut entries = Vec::with_capacity(entry_count);
    let mut off = 0usize;
    for _ in 0..entry_count {
        if cd_buf.get(off..off + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) || off + 46 > cd_buf.len() {
            return Err(CoreError::invalid_input(
                "corrupted ZIP central directory entry",
            ));
        }
        let version_made_by = read_u16_le(&cd_buf, off + 4)?;
        let flags = read_u16_le(&cd_buf, off + 8)?;
        if flags & 0x0001 != 0 {
            return Err(CoreError::invalid_input(
                "encrypted ZIP update entries are not supported",
            ));
        }
        let compression_method = read_u16_le(&cd_buf, off + 10)?;
        let crc32 = read_u32_le(&cd_buf, off + 16)?;
        let compressed_size = u64::from(read_u32_le(&cd_buf, off + 20)?);
        let uncompressed_size = u64::from(read_u32_le(&cd_buf, off + 24)?);
        let name_len = usize::from(read_u16_le(&cd_buf, off + 28)?);
        let extra_len = usize::from(read_u16_le(&cd_buf, off + 30)?);
        let comment_len = usize::from(read_u16_le(&cd_buf, off + 32)?);
        let external_attr = read_u32_le(&cd_buf, off + 38)?;
        let local_header_offset = u64::from(read_u32_le(&cd_buf, off + 42)?);

        // Reject Unix symlinks (`S_IFLNK = 0o120000`) to prevent symlink-based Zip Slip escapes.
        if (version_made_by >> 8) == 3 && ((external_attr >> 16) & 0o170_000) == 0o120_000 {
            return Err(CoreError::invalid_input(
                "refusing symbolic link entry in update ZIP archive",
            ));
        }

        let name_start = off + 46;
        let name_end = name_start + name_len;
        let next_off = name_end + extra_len + comment_len;
        if next_off > cd_buf.len() {
            return Err(CoreError::invalid_input(
                "truncated ZIP central directory filename",
            ));
        }
        let name = std::str::from_utf8(&cd_buf[name_start..name_end])
            .map_err(|_| CoreError::invalid_input("non-UTF-8 filename in update ZIP archive"))?
            .to_string();
        let is_dir = name.ends_with('/') || name.ends_with('\\');

        entries.push(ZipCdEntry {
            name,
            compression_method,
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
            is_dir,
        });
        off = next_off;
    }
    Ok(entries)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn is_windows_reserved_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Strictly validates a ZIP entry path against Zip Slip traversal, absolute paths, drive letters,
/// NTFS Alternate Data Streams (`:`), control characters, and reserved Windows device names.
#[cfg_attr(not(windows), allow(dead_code))]
fn validate_zip_entry_relative_path(raw_name: &str) -> CoreResult<PathBuf> {
    if raw_name.is_empty()
        || raw_name.starts_with('/')
        || raw_name.starts_with('\\')
        || raw_name.contains(':')
        || raw_name.chars().any(char::is_control)
    {
        return Err(CoreError::invalid_input(format!(
            "unsafe ZIP entry path `{raw_name}`"
        )));
    }
    let trimmed = raw_name.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return Err(CoreError::invalid_input(format!(
            "unsafe empty ZIP entry path `{raw_name}`"
        )));
    }
    let mut rel = PathBuf::new();
    for segment in trimmed.split(['/', '\\']) {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with(['.', ' '])
            || is_windows_reserved_device_name(segment)
        {
            return Err(CoreError::invalid_input(format!(
                "unsafe ZIP entry path `{raw_name}`"
            )));
        }
        rel.push(segment);
    }
    Ok(rel)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn extract_single_zip_file_entry(
    file: &mut File,
    entry: &ZipCdEntry,
    dest_path: &Path,
    remaining_budget: u64,
) -> CoreResult<u64> {
    file.seek(SeekFrom::Start(entry.local_header_offset))
        .map_err(|e| CoreError::io("seeking ZIP local file header", e))?;
    let mut lh = [0u8; 30];
    file.read_exact(&mut lh)
        .map_err(|e| CoreError::io("reading ZIP local file header", e))?;
    if lh[0..4] != [0x50, 0x4b, 0x03, 0x04] {
        return Err(CoreError::invalid_input(
            "corrupted ZIP local file header signature",
        ));
    }
    let lh_name_len = u64::from(read_u16_le(&lh, 26)?);
    let lh_extra_len = u64::from(read_u16_le(&lh, 28)?);
    let data_offset = entry
        .local_header_offset
        .checked_add(30 + lh_name_len + lh_extra_len)
        .ok_or_else(|| CoreError::invalid_input("ZIP local header offset overflow"))?;
    file.seek(SeekFrom::Start(data_offset))
        .map_err(|e| CoreError::io("seeking ZIP entry data", e))?;

    let mut limited = file.take(entry.compressed_size);
    let mut out_file =
        File::create(dest_path).map_err(|e| CoreError::io("creating extracted ZIP file", e))?;

    let mut crc = flate2::Crc::new();
    let mut written = 0u64;
    let mut copy_with_limits = |reader: &mut dyn Read| -> CoreResult<()> {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| CoreError::io("decompressing update ZIP entry", e))?;
            if n == 0 {
                break;
            }
            written = written.saturating_add(n as u64);
            if written > remaining_budget || written > entry.uncompressed_size {
                return Err(CoreError::invalid_input(
                    "ZIP entry exceeded declared or maximum allowed uncompressed size",
                ));
            }
            crc.update(&buf[..n]);
            out_file
                .write_all(&buf[..n])
                .map_err(|e| CoreError::io("writing extracted update file", e))?;
        }
        Ok(())
    };

    match entry.compression_method {
        0 => copy_with_limits(&mut limited)?,
        8 => {
            let mut decoder = flate2::read::DeflateDecoder::new(&mut limited);
            copy_with_limits(&mut decoder)?;
        }
        other => {
            return Err(CoreError::invalid_input(format!(
                "unsupported ZIP compression method {other}"
            )));
        }
    }

    if written != entry.uncompressed_size {
        return Err(CoreError::invalid_input(format!(
            "ZIP entry `{}` size mismatch (expected {}, got {written})",
            entry.name, entry.uncompressed_size
        )));
    }
    if crc.sum() != entry.crc32 {
        return Err(CoreError::invalid_input(format!(
            "ZIP entry `{}` CRC-32 checksum mismatch",
            entry.name
        )));
    }
    out_file
        .flush()
        .map_err(|e| CoreError::io("flushing extracted update file", e))?;
    Ok(written)
}

/// Safely extracts a ZIP archive into `extract_dir` in pure Rust with strict Zip Slip canonical
/// containment, symlink rejection, CRC-32 verification, and total uncompressed byte capping.
#[cfg_attr(not(windows), allow(dead_code))]
fn extract_zip_safely_with_limit(
    zip_path: &Path,
    extract_dir: &Path,
    max_total_bytes: u64,
    cancel: Option<&CancellationToken>,
) -> CoreResult<()> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(CoreError::Cancelled {
            reason: "update extraction cancelled".to_string(),
        });
    }
    let _ = std::fs::remove_dir_all(extract_dir);
    std::fs::create_dir_all(extract_dir)
        .map_err(|e| CoreError::io("creating update extraction directory", e))?;
    let canonical_root = std::fs::canonicalize(extract_dir)
        .map_err(|e| CoreError::io("canonicalizing update extraction directory", e))?;

    let mut zip_file =
        File::open(zip_path).map_err(|e| CoreError::io("opening update ZIP archive", e))?;
    let file_len = zip_file
        .metadata()
        .map_err(|e| CoreError::io("reading update ZIP metadata", e))?
        .len();
    let entries = parse_zip_central_directory(&mut zip_file, file_len)?;

    let mut total_written = 0u64;
    for entry in &entries {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            let _ = std::fs::remove_dir_all(extract_dir);
            return Err(CoreError::Cancelled {
                reason: "update extraction cancelled".to_string(),
            });
        }
        let rel = match validate_zip_entry_relative_path(&entry.name) {
            Ok(p) => p,
            Err(err) => {
                let _ = std::fs::remove_dir_all(extract_dir);
                return Err(err);
            }
        };
        let dest_path = canonical_root.join(&rel);
        if entry.is_dir {
            std::fs::create_dir_all(&dest_path)
                .map_err(|e| CoreError::io("creating extracted ZIP subdirectory", e))?;
            let canon_dir = std::fs::canonicalize(&dest_path)
                .map_err(|e| CoreError::io("canonicalizing extracted ZIP subdirectory", e))?;
            if !canon_dir.starts_with(&canonical_root) {
                let _ = std::fs::remove_dir_all(extract_dir);
                return Err(CoreError::invalid_input(format!(
                    "ZIP entry `{}` escaped extraction directory",
                    entry.name
                )));
            }
            continue;
        }
        let Some(parent) = dest_path.parent() else {
            let _ = std::fs::remove_dir_all(extract_dir);
            return Err(CoreError::invalid_input(
                "ZIP entry has no parent directory",
            ));
        };
        std::fs::create_dir_all(parent)
            .map_err(|e| CoreError::io("creating parent directory for ZIP entry", e))?;
        let canon_parent = std::fs::canonicalize(parent)
            .map_err(|e| CoreError::io("canonicalizing parent directory for ZIP entry", e))?;
        if !canon_parent.starts_with(&canonical_root) {
            let _ = std::fs::remove_dir_all(extract_dir);
            return Err(CoreError::invalid_input(format!(
                "ZIP entry `{}` escaped extraction directory",
                entry.name
            )));
        }

        let remaining = max_total_bytes.saturating_sub(total_written);
        match extract_single_zip_file_entry(&mut zip_file, entry, &dest_path, remaining) {
            Ok(written) => total_written = total_written.saturating_add(written),
            Err(err) => {
                let _ = std::fs::remove_dir_all(extract_dir);
                return Err(err);
            }
        }
    }
    Ok(())
}

/// Parsed Authenticode signature metadata returned by Windows `Get-AuthenticodeSignature`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
struct WindowsAuthenticodeInfo {
    status: String,
    thumbprint: Option<String>,
    subject: Option<String>,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_windows_authenticode_json(raw_json: &str) -> CoreResult<WindowsAuthenticodeInfo> {
    #[derive(Deserialize)]
    struct RawSig {
        #[serde(rename = "Status")]
        status: String,
        #[serde(rename = "Thumbprint")]
        thumbprint: Option<String>,
        #[serde(rename = "Subject")]
        subject: Option<String>,
    }
    let parsed: RawSig =
        serde_json::from_str(raw_json.trim()).map_err(|e| CoreError::Serialization {
            context: "parsing Windows Authenticode signature output".to_string(),
            detail: e.to_string(),
        })?;
    Ok(WindowsAuthenticodeInfo {
        status: parsed.status.trim().to_string(),
        thumbprint: parsed
            .thumbprint
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty()),
        subject: parsed
            .subject
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    })
}

/// Validates a candidate Windows update binary's Authenticode signature against the currently
/// running binary:
/// - Always rejects tampered / untrusted signatures (`HashMismatch`, `NotTrusted`, etc.).
/// - When the running binary is validly signed, requires the update to also be `Valid` and signed
///   by the same certificate thumbprint or publisher subject (preventing unsigned or third-party
///   replacement).
#[cfg_attr(not(windows), allow(dead_code))]
fn validate_windows_authenticode_match(
    current: Option<&WindowsAuthenticodeInfo>,
    candidate: &WindowsAuthenticodeInfo,
) -> CoreResult<()> {
    let cand_valid = candidate.status.eq_ignore_ascii_case("Valid");
    let cand_not_signed = candidate.status.eq_ignore_ascii_case("NotSigned");
    if !cand_valid && !cand_not_signed {
        return Err(CoreError::invalid_input(format!(
            "Windows Authenticode verification failed with status `{}`",
            candidate.status
        )));
    }

    if let Some(cur) = current
        && cur.status.eq_ignore_ascii_case("Valid")
    {
        if !cand_valid {
            return Err(CoreError::invalid_input(
                "refusing unsigned Windows update package when current installation is Authenticode-signed",
            ));
        }
        let thumb_matches = cur
            .thumbprint
            .as_deref()
            .zip(candidate.thumbprint.as_deref())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
        let subject_matches = cur
            .subject
            .as_deref()
            .zip(candidate.subject.as_deref())
            .is_some_and(|(a, b)| a == b);
        if !thumb_matches && !subject_matches {
            return Err(CoreError::invalid_input(
                "Windows Authenticode signer identity does not match the current installation",
            ));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn query_windows_authenticode(path: &Path) -> CoreResult<WindowsAuthenticodeInfo> {
    let mut cmd = std::process::Command::new("powershell.exe");
    configure_background_command(&mut cmd);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$s = Get-AuthenticodeSignature -LiteralPath $env:GITRUST_SIG_PATH; [PSCustomObject]@{ Status = $s.Status.ToString(); Thumbprint = if ($s.SignerCertificate) { $s.SignerCertificate.Thumbprint } else { $null }; Subject = if ($s.SignerCertificate) { $s.SignerCertificate.Subject } else { $null } } | ConvertTo-Json -Compress",
    ])
    .env("GITRUST_SIG_PATH", path)
    .stdin(std::process::Stdio::null());
    let output = cmd
        .output()
        .map_err(|e| CoreError::io("verifying Windows Authenticode signature", e))?;
    if !output.status.success() {
        return Err(CoreError::invalid_input(format!(
            "Windows Authenticode check failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_windows_authenticode_json(&stdout)
}

#[cfg(windows)]
fn verify_windows_authenticode_signature(staged_exe: &Path) -> CoreResult<()> {
    let candidate = query_windows_authenticode(staged_exe)?;
    let current = std::env::current_exe()
        .ok()
        .and_then(|exe| query_windows_authenticode(&exe).ok());
    validate_windows_authenticode_match(current.as_ref(), &candidate)
}

#[cfg_attr(not(windows), allow(dead_code))]
const WINDOWS_PORTABLE_UPDATE_SCRIPT: &str = r#"
param([int]$ParentPid, [string]$SourceExe, [string]$TargetExe)
for ($i = 0; $i -lt 120; $i++) {
    if (-not (Get-Process -Id $ParentPid -ErrorAction SilentlyContinue)) { break }
    Start-Sleep -Milliseconds 250
}
if (Get-Process -Id $ParentPid -ErrorAction SilentlyContinue) {
    exit 0
}
function Invoke-WithRetry([scriptblock]$Action, [int]$MaxAttempts = 10) {
    for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
        try {
            & $Action
            return
        } catch {
            if ($attempt -ge $MaxAttempts) { throw }
            $delayMs = [Math]::Min(1500, 200 * $attempt)
            Start-Sleep -Milliseconds $delayMs
        }
    }
}
$Backup = "$TargetExe.old"
try {
    if (Test-Path -LiteralPath $Backup) {
        Invoke-WithRetry { Remove-Item -LiteralPath $Backup -Force -ErrorAction Stop } 5
    }
    if (Test-Path -LiteralPath $TargetExe) {
        Invoke-WithRetry { Move-Item -LiteralPath $TargetExe -Destination $Backup -Force -ErrorAction Stop } 10
    }
    Invoke-WithRetry { Copy-Item -LiteralPath $SourceExe -Destination $TargetExe -Force -ErrorAction Stop } 10
    Start-Process -FilePath $TargetExe
    Start-Sleep -Seconds 2
    if (Test-Path -LiteralPath $Backup) {
        Remove-Item -LiteralPath $Backup -Force -ErrorAction SilentlyContinue
    }
} catch {
    if (-not (Test-Path -LiteralPath $TargetExe) -and (Test-Path -LiteralPath $Backup)) {
        try {
            Invoke-WithRetry { Move-Item -LiteralPath $Backup -Destination $TargetExe -Force -ErrorAction Stop } 5
        } catch {
            # Best-effort rollback on exit.
        }
    }
    exit 1
}
"#;

#[cfg(windows)]
fn spawn_windows_portable_replace_and_relaunch(
    staged_exe: &Path,
    target_exe: &Path,
) -> CoreResult<()> {
    let script_path = staged_exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("apply_gitrust_update.ps1");
    std::fs::write(&script_path, WINDOWS_PORTABLE_UPDATE_SCRIPT)
        .map_err(|e| CoreError::io("writing Windows update relaunch script", e))?;

    let mut cmd = std::process::Command::new("powershell.exe");
    configure_background_command(&mut cmd);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
    ])
    .arg(&script_path)
    .arg(std::process::id().to_string())
    .arg(staged_exe)
    .arg(target_exe)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());

    cmd.spawn()
        .map_err(|e| CoreError::io("spawning Windows update relaunch helper", e))?;
    Ok(())
}

#[cfg(target_os = "macos")]
struct MacMountGuard(PathBuf);

#[cfg(target_os = "macos")]
impl Drop for MacMountGuard {
    fn drop(&mut self) {
        let _ = std::process::Command::new("hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&self.0)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(target_os = "macos")]
fn extract_macos_app_from_dmg(
    dmg_path: &Path,
    version_dir: &Path,
    cancel: Option<&CancellationToken>,
) -> CoreResult<PathBuf> {
    let mount_dir = version_dir.join(format!("mount-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&mount_dir);
    std::fs::create_dir_all(&mount_dir)
        .map_err(|e| CoreError::io("creating DMG mount directory", e))?;

    let attach = std::process::Command::new("hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-noverify",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount_dir)
        .arg(dmg_path)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| CoreError::io("mounting DMG update image", e))?;
    if !attach.status.success() {
        let _ = std::fs::remove_dir_all(&mount_dir);
        return Err(CoreError::invalid_input(format!(
            "failed to mount DMG: {}",
            String::from_utf8_lossy(&attach.stderr).trim()
        )));
    }
    let _guard = MacMountGuard(mount_dir.clone());

    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(CoreError::Cancelled {
            reason: "update extraction cancelled".to_string(),
        });
    }

    let source_app = mount_dir.join("GitRust.app");
    if !source_app.is_dir() {
        return Err(CoreError::PathNotFound { path: source_app });
    }
    let staged_app = version_dir.join("GitRust.app");
    let _ = std::fs::remove_dir_all(&staged_app);

    let ditto = std::process::Command::new("ditto")
        .arg(&source_app)
        .arg(&staged_app)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| CoreError::io("copying GitRust.app from DMG", e))?;
    if !ditto.status.success() {
        return Err(CoreError::invalid_input(format!(
            "failed to copy GitRust.app: {}",
            String::from_utf8_lossy(&ditto.stderr).trim()
        )));
    }
    Ok(staged_app)
}

/// Parsed `codesign -dvv` signing identity metadata for a macOS `.app` bundle.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct MacOsCodesignIdentity {
    adhoc: bool,
    team_id: Option<String>,
    identifier: Option<String>,
    authorities: Vec<String>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_macos_codesign_identity(codesign_output: &str) -> MacOsCodesignIdentity {
    let mut id = MacOsCodesignIdentity::default();
    for raw_line in codesign_output.lines() {
        let line = raw_line.trim();
        if let Some(sig) = line.strip_prefix("Signature=") {
            if sig.trim().eq_ignore_ascii_case("adhoc") {
                id.adhoc = true;
            }
        } else if let Some(team) = line.strip_prefix("TeamIdentifier=") {
            let trimmed = team.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("not set") {
                id.team_id = Some(trimmed.to_string());
            }
        } else if let Some(bundle_id) = line.strip_prefix("Identifier=") {
            let trimmed = bundle_id.trim();
            if !trimmed.is_empty() {
                id.identifier = Some(trimmed.to_string());
            }
        } else if let Some(auth) = line.strip_prefix("Authority=") {
            let trimmed = auth.trim();
            if !trimmed.is_empty() {
                id.authorities.push(trimmed.to_string());
            }
        }
    }
    id
}

/// Validates a candidate macOS `.app` bundle's signing identity:
/// - Always rejects ad-hoc signatures (`codesign -s -`), missing `TeamIdentifier`, or empty
///   certificate authority chains.
/// - When the currently running `.app` bundle has a `TeamIdentifier` / bundle `Identifier`,
///   requires the candidate update bundle to match both exactly.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn validate_macos_codesign_match(
    current: Option<&MacOsCodesignIdentity>,
    candidate: &MacOsCodesignIdentity,
) -> CoreResult<()> {
    if candidate.adhoc {
        return Err(CoreError::invalid_input(
            "refusing ad-hoc signed macOS update bundle",
        ));
    }
    let Some(cand_team) = candidate.team_id.as_deref() else {
        return Err(CoreError::invalid_input(
            "macOS update bundle is missing a valid Apple TeamIdentifier",
        ));
    };
    if candidate.authorities.is_empty() {
        return Err(CoreError::invalid_input(
            "macOS update bundle has no valid code-signing authority chain",
        ));
    }
    if let Some(cur) = current {
        if let Some(cur_team) = cur.team_id.as_deref()
            && cur_team != cand_team
        {
            return Err(CoreError::invalid_input(format!(
                "macOS update TeamIdentifier `{cand_team}` does not match running app `{cur_team}`"
            )));
        }
        if let (Some(cur_id), Some(cand_id)) =
            (cur.identifier.as_deref(), candidate.identifier.as_deref())
            && cur_id != cand_id
        {
            return Err(CoreError::invalid_input(format!(
                "macOS update bundle Identifier `{cand_id}` does not match running app `{cur_id}`"
            )));
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn query_macos_codesign_identity(app_bundle: &Path) -> CoreResult<MacOsCodesignIdentity> {
    let output = std::process::Command::new("codesign")
        .args(["-dvv"])
        .arg(app_bundle)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| CoreError::io("inspecting macOS code signature identity", e))?;
    if !output.status.success() {
        return Err(CoreError::invalid_input(format!(
            "macOS code signature inspection failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );
    Ok(parse_macos_codesign_identity(&combined))
}

#[cfg(target_os = "macos")]
fn detect_running_macos_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut cur = exe.parent();
    while let Some(dir) = cur {
        if dir.extension().is_some_and(|e| e == "app") {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

#[cfg(target_os = "macos")]
fn verify_macos_app_signature(app_bundle: &Path) -> CoreResult<()> {
    let output = std::process::Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app_bundle)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| CoreError::io("verifying macOS code signature", e))?;
    if !output.status.success() {
        return Err(CoreError::invalid_input(format!(
            "macOS code signature verification failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let candidate = query_macos_codesign_identity(app_bundle)?;
    let current = detect_running_macos_app_bundle()
        .and_then(|running| query_macos_codesign_identity(&running).ok());
    validate_macos_codesign_match(current.as_ref(), &candidate)
}

#[cfg(target_os = "macos")]
fn detect_writable_macos_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut cur = exe.parent();
    while let Some(dir) = cur {
        if dir.extension().is_some_and(|e| e == "app") {
            let parent = dir.parent()?;
            let probe = parent.join(format!(".gitrust-upd-probe-{}", std::process::id()));
            if std::fs::write(&probe, b"ok").is_ok() {
                let _ = std::fs::remove_file(&probe);
                return Some(dir.to_path_buf());
            }
            return None;
        }
        cur = dir.parent();
    }
    None
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MACOS_REPLACE_UPDATE_SCRIPT: &str = r#"
PID="$1"; STAGED="$2"; TARGET="$3"; DMG="$4"
BACKUP="${TARGET}.old.$$"
i=0
while kill -0 "$PID" 2>/dev/null && [ "$i" -lt 120 ]; do
  sleep 0.25
  i=$((i + 1))
done
if kill -0 "$PID" 2>/dev/null; then
  exit 0
fi
if mv "$TARGET" "$BACKUP" && ditto "$STAGED" "$TARGET"; then
  rm -rf "$BACKUP" "$STAGED" "$DMG"
  open -n "$TARGET"
else
  [ ! -e "$TARGET" ] && [ -e "$BACKUP" ] && mv "$BACKUP" "$TARGET"
  exit 1
fi
"#;

#[cfg(target_os = "macos")]
fn spawn_macos_replace_and_relaunch(
    staged_app: &Path,
    target_app: &Path,
    dmg_path: &Path,
) -> CoreResult<()> {
    std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(MACOS_REPLACE_UPDATE_SCRIPT)
        .arg("gitrust-updater")
        .arg(std::process::id().to_string())
        .arg(staged_app)
        .arg(target_app)
        .arg(dmg_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| CoreError::io("spawning macOS update helper", e))?;
    Ok(())
}

/// Computes the lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    encode_hex_lower(&hasher.finalize())
}

/// Computes the lowercase hexadecimal SHA-256 digest of a file on disk using streaming reads.
pub fn sha256_file(path: &Path) -> CoreResult<String> {
    let mut file =
        File::open(path).map_err(|e| CoreError::io("opening file for SHA-256 verification", e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| CoreError::io("reading file for SHA-256 verification", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(encode_hex_lower(&hasher.finalize()))
}

/// Verifies `bytes` against an expected 64-char hex SHA-256 digest using constant-time comparison.
pub fn verify_sha256_bytes(bytes: &[u8], expected_hex: &str) -> CoreResult<()> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&expected) {
        return Err(CoreError::invalid_input(
            "expected SHA-256 digest is malformed",
        ));
    }
    let actual = sha256_hex(bytes);
    if constant_time_eq_ascii(&actual, &expected) {
        Ok(())
    } else {
        Err(CoreError::invalid_input(format!(
            "SHA-256 mismatch: expected {expected}, got {actual}"
        )))
    }
}

/// Verifies a file on disk against an expected 64-char hex SHA-256 digest.
pub fn verify_sha256_file(path: &Path, expected_hex: &str) -> CoreResult<()> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&expected) {
        return Err(CoreError::invalid_input(
            "expected SHA-256 digest is malformed",
        ));
    }
    let actual = sha256_file(path)?;
    if constant_time_eq_ascii(&actual, &expected) {
        Ok(())
    } else {
        Err(CoreError::invalid_input(format!(
            "SHA-256 mismatch for {}: expected {expected}, got {actual}",
            path.display()
        )))
    }
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn constant_time_eq_ascii(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.as_bytes().iter().zip(b.as_bytes().iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn encode_hex_lower(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

fn build_update_http_agent_with_proxy(proxy: Option<&str>, read_timeout: Duration) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(read_timeout);
    if let Some(proxy_url) = proxy
        && let Ok(parsed) = ureq::Proxy::new(proxy_url)
    {
        builder = builder.proxy(parsed);
    }
    builder.build()
}

fn is_retryable_core_error(err: &CoreError) -> bool {
    match err {
        CoreError::Network { status: None, .. } => true,
        CoreError::Network {
            status: Some(code), ..
        } => matches!(*code, 408 | 500 | 502 | 503 | 504),
        _ => false,
    }
}

fn sleep_with_cancel(delay: Duration, cancel: Option<&CancellationToken>) -> bool {
    let Some(token) = cancel else {
        std::thread::sleep(delay);
        return true;
    };
    let slice = Duration::from_millis(50);
    let mut remaining = delay;
    while !remaining.is_zero() {
        if token.is_cancelled() {
            return false;
        }
        let step = remaining.min(slice);
        std::thread::sleep(step);
        remaining = remaining.saturating_sub(step);
    }
    !token.is_cancelled()
}

fn http_get_string_with_retry(url: &str, cancel: Option<&CancellationToken>) -> CoreResult<String> {
    let attempts = build_proxy_attempts(detect_system_proxy_for_url(url), 3);
    let backoff = [Duration::from_millis(600), Duration::from_millis(1500)];
    let mut last_err: Option<CoreError> = None;

    for (idx, proxy) in attempts.iter().enumerate() {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(CoreError::Cancelled {
                reason: "update check cancelled".to_string(),
            });
        }
        let agent = build_update_http_agent_with_proxy(proxy.as_deref(), Duration::from_secs(20));
        match http_get_string(&agent, url) {
            Ok(body) => return Ok(body),
            Err(err) => {
                let has_next = idx + 1 < attempts.len();
                if has_next && is_retryable_core_error(&err) {
                    if !sleep_with_cancel(backoff[idx], cancel) {
                        return Err(CoreError::Cancelled {
                            reason: "update check cancelled".to_string(),
                        });
                    }
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| CoreError::network(None, "update request failed")))
}

fn http_get_string(agent: &ureq::Agent, url: &str) -> CoreResult<String> {
    validate_update_url(url)?;
    let resp = agent
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .set("User-Agent", concat!("GitRust/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(map_ureq_err)?;
    validate_update_url(resp.get_url())?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(MAX_UPDATE_METADATA_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CoreError::network(None, redact_sensitive_text(&e.to_string())))?;
    if bytes.len() as u64 > MAX_UPDATE_METADATA_BYTES {
        return Err(CoreError::invalid_input(
            "update metadata response exceeded maximum allowed size",
        ));
    }
    String::from_utf8(bytes)
        .map_err(|e| CoreError::network(None, redact_sensitive_text(&e.to_string())))
}

fn map_ureq_err(err: ureq::Error) -> CoreError {
    match err {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let detail = if code == 403 || code == 429 {
                "GitHub API rate limit reached; please try again later or open Releases manually"
                    .to_string()
            } else if body.trim().is_empty() {
                format!("HTTP {code}")
            } else {
                redact_sensitive_text(body.trim())
            };
            CoreError::network(Some(code), detail)
        }
        ureq::Error::Transport(t) => {
            CoreError::network(None, redact_sensitive_text(&t.to_string()))
        }
    }
}

fn has_explicit_env_proxy() -> bool {
    ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|val| !val.is_empty()))
}

fn build_proxy_attempts(
    detected_proxy: Option<String>,
    max_attempts: usize,
) -> Vec<Option<String>> {
    if max_attempts == 0 {
        return Vec::new();
    }
    let Some(proxy) = detected_proxy else {
        return vec![None; max_attempts];
    };
    if max_attempts == 1 {
        return vec![Some(proxy)];
    }
    let mut attempts = vec![Some(proxy); max_attempts - 1];
    // Final attempt falls back to a direct connection if the system proxy is transiently unreachable.
    attempts.push(None);
    attempts
}

fn detect_system_proxy_for_url(url: &str) -> Option<String> {
    if has_explicit_env_proxy() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let host = extract_url_host(url)?;
        let output = std::process::Command::new("scutil")
            .arg("--proxy")
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        parse_macos_scutil_proxy(&text, host)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = url;
        None
    }
}

#[cfg(any(target_os = "macos", test))]
fn strip_ipv6_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

#[cfg(any(target_os = "macos", test))]
fn extract_url_host(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map_or(url, |(_, after)| after);
    let authority = rest.split(['/', '?', '#']).next()?.trim();
    if authority.is_empty() {
        return None;
    }
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, right)| right);
    if let Some(after_bracket) = host_port.strip_prefix('[') {
        let end = after_bracket.find(']')?;
        let inner = after_bracket[..end].trim();
        return (!inner.is_empty()).then_some(inner);
    }
    let host = host_port
        .split_once(':')
        .map_or(host_port, |(h, _)| h)
        .trim();
    (!host.is_empty()).then_some(host)
}

#[cfg(any(target_os = "macos", test))]
fn host_matches_exception(host: &str, pattern: &str) -> bool {
    let host = strip_ipv6_brackets(host.trim()).to_ascii_lowercase();
    let pat = strip_ipv6_brackets(pattern.trim()).to_ascii_lowercase();
    if host.is_empty() || pat.is_empty() {
        return false;
    }
    if host == pat {
        return true;
    }
    if let Some(suffix) = pat.strip_prefix('*') {
        if suffix.is_empty() {
            return true;
        }
        if let Some(bare_domain) = suffix.strip_prefix('.') {
            return host.ends_with(suffix) || host == bare_domain;
        }
        return host.ends_with(suffix);
    }
    if let Some(prefix) = pat.strip_suffix('*') {
        return host.starts_with(prefix);
    }
    if let Some(bare_domain) = pat.strip_prefix('.') {
        return host.ends_with(&pat) || host == bare_domain;
    }
    false
}

#[cfg(any(target_os = "macos", test))]
#[allow(clippy::similar_names)]
fn parse_macos_scutil_proxy(output: &str, target_host: &str) -> Option<String> {
    let mut in_exceptions = false;
    let mut exceptions: Vec<&str> = Vec::new();
    let mut https_enable = false;
    let mut https_host: Option<&str> = None;
    let mut https_port: Option<u16> = None;
    let mut http_enable = false;
    let mut http_host: Option<&str> = None;
    let mut http_port: Option<u16> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if in_exceptions {
            if line == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, pat)) = line.split_once(':') {
                let pat = pat.trim();
                if !pat.is_empty() {
                    exceptions.push(pat);
                }
            }
            continue;
        }
        if line.starts_with("ExceptionsList") && line.contains('{') {
            in_exceptions = true;
            continue;
        }
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        if val.starts_with('<') {
            continue;
        }
        let is_enabled = val == "1" || val.eq_ignore_ascii_case("true");
        let parsed_port = val.parse::<u16>().ok().filter(|&p| p > 0);
        match key {
            "HTTPSEnable" => https_enable = is_enabled,
            "HTTPSProxy" => https_host = Some(val),
            "HTTPSPort" => https_port = parsed_port,
            "HTTPEnable" => http_enable = is_enabled,
            "HTTPProxy" => http_host = Some(val),
            "HTTPPort" => http_port = parsed_port,
            _ => {}
        }
    }

    if !target_host.is_empty()
        && exceptions
            .iter()
            .any(|pat| host_matches_exception(target_host, pat))
    {
        return None;
    }

    for (enabled, host, port) in [
        (https_enable, https_host, https_port),
        (http_enable, http_host, http_port),
    ] {
        if enabled && let (Some(h), Some(p)) = (host, port) {
            let bare = strip_ipv6_brackets(h.trim());
            if !bare.is_empty()
                && bare.bytes().all(|b| {
                    !b.is_ascii_control()
                        && !b.is_ascii_whitespace()
                        && !matches!(b, b'@' | b'/' | b'\\' | b'?' | b'#')
                })
            {
                return Some(if bare.contains(':') {
                    format!("http://[{bare}]:{p}")
                } else {
                    format!("http://{bare}:{p}")
                });
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 (zero unsafe, streaming)
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_bits: u64,
}

impl Sha256 {
    const fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buffer: [0u8; 64],
            buffer_len: 0,
            total_bits: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64) * 8);
        if self.buffer_len > 0 {
            let take = (64 - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;
        if self.buffer_len > 56 {
            self.buffer[self.buffer_len..].fill(0);
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
        }
        self.buffer[self.buffer_len..56].fill(0);
        self.buffer[56..64].copy_from_slice(&self.total_bits.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    #[allow(clippy::many_single_char_names)]
    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

#[cfg(test)]
mod tests {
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
            extract_url_host("https://api.github.com/repos/TheRaven815/gitrust/releases/latest"),
            Some("api.github.com")
        );
        assert_eq!(
            parse_macos_scutil_proxy(scutil, "api.github.com").as_deref(),
            Some("http://127.0.0.1:7891")
        );
        assert_eq!(parse_macos_scutil_proxy(scutil, "localhost"), None);
        assert_eq!(parse_macos_scutil_proxy(scutil, "printer.local"), None);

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
