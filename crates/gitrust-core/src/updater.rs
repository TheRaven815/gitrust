//! SHA-256 verified in-app release update checker (GitHub Releases manifest + artifact
//! checksum verification).
//!
//! Includes a zero-`unsafe`, dependency-free FIPS 180-4 SHA-256 implementation verified against
//! NIST test vectors so release binaries are never accepted without a valid cryptographic digest.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::error::{CoreError, CoreResult};
use crate::security::redact_sensitive_text;

/// Default GitHub repository slug (`owner/repo`) for official `GitRust` releases.
pub const DEFAULT_UPDATE_REPO_SLUG: &str = "TheRaven815/gitrust";

/// Current crate version embedded at compile time.
pub const CURRENT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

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
                "windows-x64.msi",
                "win64.msi",
                "windows-x64.zip",
                "x86_64-pc-windows",
            ],
            Self::WindowsArm64 => &[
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
    /// Parses a version string such as `"0.2.0"`, `"v1.4.3"`, or `"1.0.0-rc.1"`.
    pub fn parse(raw: &str) -> CoreResult<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        let (core, pre) = match trimmed.split_once('-') {
            Some((c, p)) => (c, Some(p.split('+').next().unwrap_or(p).to_string())),
            None => (trimmed.split('+').next().unwrap_or(trimmed), None),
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
        let patch = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        Ok(Self {
            major,
            minor,
            patch,
            pre: pre.filter(|p| !p.is_empty()),
        })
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
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => std::cmp::Ordering::Equal,
                // Stable release is newer than prerelease of same tuple.
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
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
    pub version: SemVer,
    pub release_url: String,
    pub notes: String,
    pub published_at: Option<String>,
    pub assets: Vec<ReleaseAsset>,
}

/// Result of comparing the running `GitRust` build against the latest GitHub release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpToDate {
        current_version: SemVer,
        latest_version: SemVer,
    },
    UpdateAvailable {
        current_version: SemVer,
        latest_version: SemVer,
        release_url: String,
        notes: String,
        recommended_asset: Option<ReleaseAsset>,
    },
}

#[derive(Debug, Deserialize)]
struct GhReleasePayload {
    tag_name: String,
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
        let first = line.split_whitespace().next()?;
        let hex = first.trim().to_ascii_lowercase();
        if is_valid_sha256_hex(&hex) {
            return Some(hex);
        }
    }
    None
}

/// Parses a GitHub Releases API JSON response and attaches checksums from an optional `SHA256SUMS`
/// manifest string.
pub fn parse_github_release_manifest(
    json_body: &str,
    checksums_text: Option<&str>,
) -> CoreResult<ReleaseManifest> {
    let payload: GhReleasePayload =
        serde_json::from_str(json_body).map_err(|e| CoreError::Serialization {
            context: "parsing GitHub release manifest".to_string(),
            detail: e.to_string(),
        })?;
    let version = SemVer::parse(&payload.tag_name)?;
    let checksum_map = checksums_text
        .map(parse_sha256_manifest)
        .unwrap_or_default();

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

    Ok(ReleaseManifest {
        tag_name: payload.tag_name,
        version,
        release_url: payload.html_url,
        notes: payload.body.unwrap_or_default(),
        published_at: payload.published_at,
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
            release_url: manifest.release_url.clone(),
            notes: manifest.notes.clone(),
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
pub fn check_for_updates_from_url(
    current_version: &str,
    release_api_url: &str,
    platform: ReleasePlatform,
) -> CoreResult<UpdateCheckResult> {
    let agent = build_update_http_agent();
    let json_body = http_get_string(&agent, release_api_url)?;
    let mut manifest = parse_github_release_manifest(&json_body, None)?;

    // Fetch `SHA256SUMS.txt` / `SHA256SUMS` if attached to the release.
    if let Some(sums_asset) = manifest.assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower == "sha256sums.txt" || lower == "sha256sums"
    }) && let Ok(sums_body) = http_get_string(&agent, &sums_asset.download_url)
    {
        let map = parse_sha256_manifest(&sums_body);
        for asset in &mut manifest.assets {
            if let Some(hex) = map.get(&asset.name) {
                asset.sha256 = Some(hex.clone());
            }
        }
    }

    // Also resolve per-asset `<name>.sha256` sidecars if still missing.
    let sidecars: Vec<(String, String)> = manifest
        .assets
        .iter()
        .filter_map(|a| {
            a.name
                .strip_suffix(".sha256")
                .map(|target| (target.to_string(), a.download_url.clone()))
        })
        .collect();
    for (target_name, sidecar_url) in sidecars {
        if let Some(asset) = manifest
            .assets
            .iter_mut()
            .find(|a| a.name == target_name && a.sha256.is_none())
            && let Ok(body) = http_get_string(&agent, &sidecar_url)
            && let Some(hex) = parse_single_sha256_file(&body)
        {
            asset.sha256 = Some(hex);
        }
    }

    evaluate_update(current_version, &manifest, platform)
}

/// Downloads a release artifact into `dest_dir`, verifies its SHA-256 checksum strictly before
/// exposing the final file, and deletes any temporary partial file on mismatch or error.
pub fn download_and_verify_release_asset(
    asset: &ReleaseAsset,
    dest_dir: &Path,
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

    // Guard against path traversal in asset filenames.
    let safe_name = Path::new(&asset.name)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && !s.contains(".."))
        .ok_or_else(|| CoreError::invalid_input(format!("unsafe asset name: {}", asset.name)))?;

    std::fs::create_dir_all(dest_dir)
        .map_err(|e| CoreError::io("creating update download directory", e))?;
    let final_path = dest_dir.join(safe_name);
    let part_path = dest_dir.join(format!("{safe_name}.part"));

    let agent = build_update_http_agent();
    let resp = agent
        .get(&asset.download_url)
        .set("User-Agent", concat!("GitRust/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(map_ureq_err)?;

    let mut reader = resp.into_reader();
    let mut file =
        File::create(&part_path).map_err(|e| CoreError::io("creating temporary update file", e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 32 * 1024];

    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                if let Err(e) = file.write_all(&buf[..n]) {
                    drop(file);
                    let _ = std::fs::remove_file(&part_path);
                    return Err(CoreError::io("writing downloaded update asset", e));
                }
            }
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(&part_path);
                return Err(CoreError::io("reading downloaded update stream", e));
            }
        }
    }
    file.flush()
        .map_err(|e| CoreError::io("flushing downloaded update asset", e))?;
    drop(file);

    let actual_hex = encode_hex_lower(&hasher.finalize());
    if !constant_time_eq_ascii(&actual_hex, &expected_hex.to_ascii_lowercase()) {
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

    Ok(final_path)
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

fn build_update_http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .build()
}

fn http_get_string(agent: &ureq::Agent, url: &str) -> CoreResult<String> {
    let resp = agent
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", concat!("GitRust/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(map_ureq_err)?;
    resp.into_string()
        .map_err(|e| CoreError::network(None, redact_sensitive_text(&e.to_string())))
}

fn map_ureq_err(err: ureq::Error) -> CoreError {
    match err {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let detail = if body.trim().is_empty() {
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
            UpdateCheckResult::UpToDate { .. } => panic!("expected update available"),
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
            UpdateCheckResult::UpToDate { .. } => panic!("expected update"),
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
}
