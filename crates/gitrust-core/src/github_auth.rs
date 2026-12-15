//! GitHub authentication, OS credential vault storage, multi-account / GitHub Enterprise Server
//! (GHES) support, SSH config host-alias-aware remote `owner/repo` resolution, and safe browser
//! URL builders.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::git_cli::GitCommand;
use crate::git_env::resolve_git_executable;
use crate::platform::configure_background_command;

/// Default GitHub.com hostname.
pub const DEFAULT_GITHUB_HOST: &str = "github.com";

/// Default OAuth scopes requested during GitHub Device Flow authorization.
pub const DEFAULT_OAUTH_SCOPE: &str = "repo read:org read:user user:email";

/// Service identifier registered in the OS credential vault (Windows Credential Manager,
/// macOS Keychain, Linux Secret Service).
pub const KEYRING_SERVICE: &str = "gitrust.github";

/// Default public OAuth App client ID placeholder (override via `GITRUST_GITHUB_CLIENT_ID` or
/// Settings/Sign-in modal for custom OAuth Apps / GitHub Enterprise Server).
pub const DEFAULT_GITHUB_OAUTH_CLIENT_ID: &str = "Ov23liGitRustDesktop";

/// How a [`GitHubAccount`] was authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitHubAuthKind {
    OAuthDevice,
    PersonalAccessToken,
    GitCredentialImport,
}

/// Non-secret metadata for a connected GitHub.com or GitHub Enterprise Server account.
///
/// The actual bearer token is NEVER stored in `preferences.toml` or SQLite — it lives strictly
/// inside the OS native credential vault keyed by [`GitHubAccount::id`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubAccount {
    /// Stable keyring identifier (`"<host>::<login>"`, normalized lowercase).
    pub id: String,
    /// Hostname (`"github.com"` or GHES custom domain like `"git.company.internal"`).
    pub host: String,
    /// GitHub username (`login`).
    pub login: String,
    /// Optional display name from `/user`.
    pub name: Option<String>,
    /// Optional primary email from `/user`.
    pub email: Option<String>,
    /// Optional avatar URL from `/user`.
    pub avatar_url: Option<String>,
    /// User-friendly label such as `"Personal"`, `"Work"`, or `"Enterprise"`.
    pub label: String,
    /// Authentication method used when adding the account.
    pub auth_kind: GitHubAuthKind,
    /// OAuth scopes advertised by GitHub (`X-OAuth-Scopes`), if present.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Whether this account is preferred for its host when multiple accounts exist.
    #[serde(default)]
    pub is_default: bool,
}

impl GitHubAccount {
    /// Builds the deterministic vault key for `(host, login)`.
    pub fn make_id(host: &str, login: &str) -> String {
        format!(
            "{}::{}",
            host.trim().to_ascii_lowercase(),
            login.trim().to_ascii_lowercase()
        )
    }

    /// Returns `true` when this account targets a self-hosted GitHub Enterprise Server.
    pub fn is_enterprise(&self) -> bool {
        !self.host.eq_ignore_ascii_case(DEFAULT_GITHUB_HOST)
    }
}

/// Verified profile metadata returned by `GET /user`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubUserProfile {
    pub login: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub avatar_url: Option<String>,
    pub scopes: Vec<String>,
}

/// Abstraction over OS credential storage so production uses the native OS vault while unit
/// tests can use an isolated in-memory vault without touching Windows Credential Manager.
pub trait TokenVault: Send + Sync {
    fn store_token(&self, account_id: &str, token: &str) -> CoreResult<()>;
    fn get_token(&self, account_id: &str) -> CoreResult<Option<String>>;
    fn delete_token(&self, account_id: &str) -> CoreResult<()>;
}

/// OS native credential vault backed by `keyring` (Windows Credential Manager, macOS Keychain,
/// Linux Secret Service).
#[derive(Debug, Default, Clone, Copy)]
pub struct OsKeyringVault;

impl TokenVault for OsKeyringVault {
    fn store_token(&self, account_id: &str, token: &str) -> CoreResult<()> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, account_id)
            .map_err(|e| CoreError::auth(format!("creating keyring entry: {e}")))?;
        entry
            .set_password(token)
            .map_err(|e| CoreError::auth(format!("storing token in OS credential vault: {e}")))
    }

    fn get_token(&self, account_id: &str) -> CoreResult<Option<String>> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, account_id)
            .map_err(|e| CoreError::auth(format!("opening keyring entry: {e}")))?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(CoreError::auth(format!(
                "reading token from OS credential vault: {e}"
            ))),
        }
    }

    fn delete_token(&self, account_id: &str) -> CoreResult<()> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, account_id)
            .map_err(|e| CoreError::auth(format!("opening keyring entry: {e}")))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(CoreError::auth(format!(
                "deleting token from OS credential vault: {e}"
            ))),
        }
    }
}

/// In-memory token vault for deterministic unit tests.
#[derive(Default)]
pub struct MemoryTokenVault {
    tokens: Mutex<HashMap<String, String>>,
}

impl std::fmt::Debug for MemoryTokenVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.tokens.lock().map_or(0, |g| g.len());
        f.debug_struct("MemoryTokenVault")
            .field("stored_count", &count)
            .finish()
    }
}

impl TokenVault for MemoryTokenVault {
    fn store_token(&self, account_id: &str, token: &str) -> CoreResult<()> {
        let mut guard = self
            .tokens
            .lock()
            .map_err(|_| CoreError::auth("memory vault mutex poisoned"))?;
        guard.insert(account_id.to_string(), token.to_string());
        Ok(())
    }

    fn get_token(&self, account_id: &str) -> CoreResult<Option<String>> {
        let guard = self
            .tokens
            .lock()
            .map_err(|_| CoreError::auth("memory vault mutex poisoned"))?;
        Ok(guard.get(account_id).cloned())
    }

    fn delete_token(&self, account_id: &str) -> CoreResult<()> {
        let mut guard = self
            .tokens
            .lock()
            .map_err(|_| CoreError::auth("memory vault mutex poisoned"))?;
        guard.remove(account_id);
        Ok(())
    }
}

/// Validates a normalized bare DNS hostname with an optional `:port` suffix.
///
/// Rejects leading/trailing `-` or `.`, whitespace, control characters, path/query/userinfo
/// delimiters (`@`, `/`, `?`, `#`, `\`), empty labels, and invalid ports.
fn is_valid_github_hostname(candidate: &str) -> bool {
    if candidate.is_empty() || candidate.len() > 253 {
        return false;
    }
    let (host, port_opt) = match candidate.split_once(':') {
        Some((h, p)) => {
            // Reject multiple colons (e.g. IPv6 or extra separators).
            if p.contains(':')
                || p.is_empty()
                || p.len() > 5
                || !p.bytes().all(|b| b.is_ascii_digit())
            {
                return false;
            }
            let Ok(port) = p.parse::<u16>() else {
                return false;
            };
            if port == 0 {
                return false;
            }
            (h, Some(port))
        }
        None => (candidate, None),
    };
    let _ = port_opt;

    if host.is_empty()
        || !host.contains('.')
        || host.starts_with('-')
        || host.ends_with('-')
        || host.starts_with('.')
        || host.ends_with('.')
    {
        return false;
    }

    host.split('.').all(|label| {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        let bytes = label.as_bytes();
        bytes[0].is_ascii_alphanumeric()
            && bytes[bytes.len() - 1].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    })
}

/// Strictly parses a loopback `http://127.0.0.1:<port>` or `http://localhost:<port>` test server
/// origin (available only in unit tests so cleartext HTTP can never bypass HTTPS in production).
#[cfg(test)]
fn parse_strict_loopback_http(raw: &str) -> Option<String> {
    let rest = raw
        .strip_prefix("http://")
        .or_else(|| raw.strip_prefix("HTTP://"))?;
    let trimmed = rest.trim_end_matches('/');
    // Reject userinfo (`@`), path segments (`/`), query (`?`), fragment (`#`), backslash, or space.
    if trimmed.contains(['@', '/', '?', '#', '\\']) || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let (host, port_str) = trimmed.split_once(':')?;
    if port_str.is_empty() || port_str.len() > 5 || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    if host.eq_ignore_ascii_case("127.0.0.1") {
        Some(format!("http://127.0.0.1:{port}"))
    } else if host.eq_ignore_ascii_case("localhost") {
        Some(format!("http://localhost:{port}"))
    } else {
        None
    }
}

fn strip_ascii_prefix_ignore_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    if input.len() >= prefix.len()
        && input.is_char_boundary(prefix.len())
        && input[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&input[prefix.len()..])
    } else {
        None
    }
}

/// Normalizes a user-provided GitHub host (`"github.com"` or `"https://git.corp.io/"`).
///
/// Enforces HTTPS in production builds and strictly validates hostname characters so cleartext
/// HTTP downgrades, userinfo host-spoofing (`http://localhost:80@evil.com`), and CLI flag
/// injection (leading `-`) are rejected.
pub fn normalize_github_host(raw: &str) -> CoreResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_GITHUB_HOST.to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(CoreError::invalid_input(format!(
            "invalid GitHub host `{raw}`"
        )));
    }

    if strip_ascii_prefix_ignore_case(trimmed, "http://").is_some() {
        #[cfg(test)]
        if let Some(loopback) = parse_strict_loopback_http(trimmed) {
            return Ok(loopback);
        }
        return Err(CoreError::invalid_input(format!(
            "cleartext HTTP is not allowed for GitHub host `{raw}`; use HTTPS"
        )));
    }

    let without_scheme = strip_ascii_prefix_ignore_case(trimmed, "https://").unwrap_or(trimmed);
    if without_scheme.contains("://") {
        return Err(CoreError::invalid_input(format!(
            "unsupported scheme in GitHub host `{raw}`"
        )));
    }

    let authority = without_scheme.split('/').next().unwrap_or("");
    if authority.contains(['@', '?', '#', '\\']) {
        return Err(CoreError::invalid_input(format!(
            "invalid GitHub host `{raw}`"
        )));
    }

    let host_only = authority.to_ascii_lowercase();
    if !is_valid_github_hostname(&host_only) {
        return Err(CoreError::invalid_input(format!(
            "invalid GitHub host `{raw}`"
        )));
    }
    Ok(host_only)
}

/// Computes the REST API base URL for `github.com` or a GitHub Enterprise Server host.
pub fn github_api_base(host: &str) -> String {
    let trimmed = host.trim().trim_end_matches('/');
    #[cfg(test)]
    if let Some(loopback) = parse_strict_loopback_http(trimmed) {
        return loopback;
    }
    if trimmed.is_empty() {
        return "https://api.github.com".to_string();
    }
    let normalized = normalize_github_host(trimmed).unwrap_or_else(|_| {
        strip_ascii_prefix_ignore_case(trimmed, "https://")
            .unwrap_or(trimmed)
            .split('/')
            .next()
            .unwrap_or(DEFAULT_GITHUB_HOST)
            .to_ascii_lowercase()
    });
    if normalized.is_empty() || normalized.eq_ignore_ascii_case(DEFAULT_GITHUB_HOST) {
        "https://api.github.com".to_string()
    } else {
        format!("https://{normalized}/api/v3")
    }
}

/// Computes the web origin (`https://github.com` or `https://<ghes-host>`) for browser & OAuth URLs.
pub fn github_web_base(host: &str) -> String {
    let trimmed = host.trim().trim_end_matches('/');
    #[cfg(test)]
    if let Some(loopback) = parse_strict_loopback_http(trimmed) {
        return loopback;
    }
    if trimmed.is_empty() {
        return format!("https://{DEFAULT_GITHUB_HOST}");
    }
    let normalized = normalize_github_host(trimmed).unwrap_or_else(|_| {
        strip_ascii_prefix_ignore_case(trimmed, "https://")
            .unwrap_or(trimmed)
            .split('/')
            .next()
            .unwrap_or(DEFAULT_GITHUB_HOST)
            .to_ascii_lowercase()
    });
    if normalized.is_empty() {
        format!("https://{DEFAULT_GITHUB_HOST}")
    } else {
        format!("https://{normalized}")
    }
}

/// Returns `true` when `id` is empty or the legacy unconfigured placeholder value.
pub fn is_placeholder_oauth_client_id(id: &str) -> bool {
    let trimmed = id.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case(DEFAULT_GITHUB_OAUTH_CLIENT_ID)
}

/// Returns the active OAuth Client ID (honoring `GITRUST_GITHUB_CLIENT_ID` env override), or an
/// empty string when no real GitHub OAuth App Client ID has been configured yet.
pub fn resolve_oauth_client_id(override_id: Option<&str>) -> String {
    if let Some(id) = override_id
        .map(str::trim)
        .filter(|s| !is_placeholder_oauth_client_id(s))
    {
        return id.to_string();
    }
    if let Ok(env_id) = std::env::var("GITRUST_GITHUB_CLIENT_ID")
        && !is_placeholder_oauth_client_id(&env_id)
    {
        return env_id.trim().to_string();
    }
    String::new()
}

/// Response from `POST /login/device/code` initiating GitHub OAuth Device Flow.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    #[serde(default = "default_expires_in")]
    pub expires_in: u64,
    #[serde(default = "default_poll_interval")]
    pub interval: u64,
}

const fn default_expires_in() -> u64 {
    900
}

const fn default_poll_interval() -> u64 {
    5
}

/// Single polling step result from `POST /login/oauth/access_token` during Device Flow.
#[derive(Clone, PartialEq, Eq)]
pub enum DevicePollOutcome {
    Pending {
        interval_secs: u64,
    },
    SlowDown {
        interval_secs: u64,
    },
    Authorized {
        access_token: String,
        token_type: String,
        scope: String,
    },
    Expired,
    AccessDenied,
}

impl std::fmt::Debug for DevicePollOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pending { interval_secs } => f
                .debug_struct("Pending")
                .field("interval_secs", interval_secs)
                .finish(),
            Self::SlowDown { interval_secs } => f
                .debug_struct("SlowDown")
                .field("interval_secs", interval_secs)
                .finish(),
            Self::Authorized {
                token_type, scope, ..
            } => f
                .debug_struct("Authorized")
                .field("access_token", &"[REDACTED]")
                .field("token_type", token_type)
                .field("scope", scope)
                .finish(),
            Self::Expired => f.write_str("Expired"),
            Self::AccessDenied => f.write_str("AccessDenied"),
        }
    }
}

pub(crate) fn build_http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .timeout_write(Duration::from_secs(15))
        .user_agent("GitRust/0.1 (Pure-Rust Desktop Git Client)")
        .build()
}

/// Initiates GitHub OAuth Device Flow (`POST {web_base}/login/device/code`).
pub fn request_device_code(
    host: &str,
    client_id: &str,
    scope: Option<&str>,
) -> CoreResult<DeviceCodeResponse> {
    let norm_host = normalize_github_host(host)?;
    let cid = client_id.trim();
    if is_placeholder_oauth_client_id(cid) {
        return Err(CoreError::auth(
            "OAuth Device Flow requires a registered GitHub OAuth App Client ID (with Device Flow enabled). Use Quick Sign-In (Git / gh CLI) or Personal Access Token (PAT) instead, or enter your own OAuth App Client ID.",
        ));
    }
    let scope_val = scope.unwrap_or(DEFAULT_OAUTH_SCOPE);
    let url = format!("{}/login/device/code", github_web_base(&norm_host));
    let agent = build_http_agent();

    let resp = agent
        .post(&url)
        .set("Accept", "application/json")
        .send_form(&[("client_id", cid), ("scope", scope_val)])
        .map_err(map_ureq_error)?;

    let body: serde_json::Value = resp.into_json().map_err(|e| CoreError::Serialization {
        context: "parsing GitHub device code response".to_string(),
        detail: e.to_string(),
    })?;

    if let Some(err_code) = body.get("error").and_then(serde_json::Value::as_str) {
        let desc = body
            .get("error_description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(err_code);
        return Err(CoreError::auth(format!(
            "OAuth device flow rejected ({err_code}): {desc}"
        )));
    }

    serde_json::from_value::<DeviceCodeResponse>(body).map_err(|e| CoreError::Serialization {
        context: "decoding DeviceCodeResponse".to_string(),
        detail: e.to_string(),
    })
}

/// Polls GitHub once (`POST {web_base}/login/oauth/access_token`) for a pending Device Flow grant.
pub fn poll_device_access_token(
    host: &str,
    client_id: &str,
    device_code: &str,
    current_interval: u64,
) -> CoreResult<DevicePollOutcome> {
    let norm_host = normalize_github_host(host)?;
    let url = format!("{}/login/oauth/access_token", github_web_base(&norm_host));
    let agent = build_http_agent();

    let resp = agent
        .post(&url)
        .set("Accept", "application/json")
        .send_form(&[
            ("client_id", client_id.trim()),
            ("device_code", device_code.trim()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ])
        .map_err(map_ureq_error)?;

    let body: serde_json::Value = resp.into_json().map_err(|e| CoreError::Serialization {
        context: "parsing GitHub OAuth access_token response".to_string(),
        detail: e.to_string(),
    })?;

    if let Some(token) = body
        .get("access_token")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Ok(DevicePollOutcome::Authorized {
            access_token: token.to_string(),
            token_type: body
                .get("token_type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("bearer")
                .to_string(),
            scope: body
                .get("scope")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }

    let err_code = body
        .get("error")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown_error");
    let next_interval = body
        .get("interval")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(current_interval.max(5));

    match err_code {
        "authorization_pending" => Ok(DevicePollOutcome::Pending {
            interval_secs: next_interval,
        }),
        "slow_down" => Ok(DevicePollOutcome::SlowDown {
            interval_secs: next_interval.max(current_interval + 5),
        }),
        "expired_token" => Ok(DevicePollOutcome::Expired),
        "access_denied" => Ok(DevicePollOutcome::AccessDenied),
        other => {
            let desc = body
                .get("error_description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(other);
            Err(CoreError::auth(format!("OAuth error ({other}): {desc}")))
        }
    }
}

/// Validates a GitHub bearer token against `GET {api_base}/user` and fetches user metadata + scopes.
pub fn verify_token_and_fetch_profile(host: &str, token: &str) -> CoreResult<GitHubUserProfile> {
    let norm_host = normalize_github_host(host)?;
    let trimmed_token = token.trim();
    if trimmed_token.is_empty() {
        return Err(CoreError::auth("GitHub access token is empty"));
    }

    let url = format!("{}/user", github_api_base(&norm_host));
    let agent = build_http_agent();
    let resp = agent
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .set("Authorization", &format!("Bearer {trimmed_token}"))
        .call()
        .map_err(map_ureq_error)?;

    let scopes: Vec<String> = resp
        .header("x-oauth-scopes")
        .or_else(|| resp.header("X-OAuth-Scopes"))
        .map_or_default(|h| {
            h.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        });

    let json: serde_json::Value = resp.into_json().map_err(|e| CoreError::Serialization {
        context: "parsing GitHub /user profile".to_string(),
        detail: e.to_string(),
    })?;

    let login = json
        .get("login")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CoreError::auth("GitHub /user response missing `login`"))?
        .to_string();

    Ok(GitHubUserProfile {
        login,
        name: json
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        email: json
            .get("email")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        avatar_url: json
            .get("avatar_url")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        scopes,
    })
}

/// Authenticates with a Personal Access Token (PAT), stores it securely in `vault`, and returns
/// the non-secret [`GitHubAccount`] record.
pub fn sign_in_with_pat(
    host: &str,
    token: &str,
    label: Option<&str>,
    vault: &dyn TokenVault,
) -> CoreResult<GitHubAccount> {
    sign_in_with_token(
        host,
        token,
        label,
        GitHubAuthKind::PersonalAccessToken,
        vault,
    )
}

/// Completes OAuth Device Flow sign-in by verifying the issued token, storing it in `vault`, and
/// returning the [`GitHubAccount`] record.
pub fn complete_device_sign_in(
    host: &str,
    token: &str,
    label: Option<&str>,
    vault: &dyn TokenVault,
) -> CoreResult<GitHubAccount> {
    sign_in_with_token(host, token, label, GitHubAuthKind::OAuthDevice, vault)
}

/// Parses the `password=<secret>` line from `git credential fill` stdout.
pub fn parse_git_credential_password(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let trimmed = line.trim_end_matches('\r');
        if let Some(val) = trimmed.strip_prefix("password=") {
            let secret = val.trim();
            if !secret.is_empty() {
                return Some(secret.to_string());
            }
        }
    }
    None
}

fn try_gh_cli_token(norm_host: &str) -> Option<String> {
    if !is_valid_github_hostname(norm_host) {
        return None;
    }
    let mut cmd = Command::new("gh");
    cmd.args(["auth", "token", "--hostname", norm_host])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_background_command(&mut cmd);
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!token.is_empty()).then_some(token)
}

fn try_git_credential_fill(norm_host: &str, interactive: bool) -> Option<String> {
    let git_bin = resolve_git_executable(None);
    let mut cmd = Command::new(&git_bin);
    cmd.args(["credential", "fill"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GCM_INTERACTIVE",
            if interactive { "always" } else { "never" },
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_background_command(&mut cmd);

    let mut child = cmd.spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let payload = format!("protocol=https\nhost={norm_host}\n\n");
        let _ = stdin.write_all(payload.as_bytes());
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_git_credential_password(&stdout)
}

/// Discovers an existing GitHub token from GitHub CLI (`gh auth token`) or Git Credential Manager
/// (`git credential fill`). When `allow_interactive` is `true` and no cached credential exists,
/// Git Credential Manager may launch its native browser OAuth flow.
pub fn discover_system_github_token(
    host: &str,
    allow_interactive: bool,
) -> CoreResult<(String, &'static str)> {
    let norm_host = normalize_github_host(host)?;

    if let Some(token) = try_gh_cli_token(&norm_host) {
        return Ok((token, "GitHub CLI (gh)"));
    }
    if let Some(token) = try_git_credential_fill(&norm_host, false) {
        return Ok((token, "Git Credential Manager"));
    }
    if allow_interactive && let Some(token) = try_git_credential_fill(&norm_host, true) {
        return Ok((token, "Git Credential Manager"));
    }

    Err(CoreError::auth(format!(
        "No active GitHub CLI (`gh`) or Git Credential Manager session found for `{norm_host}`. Sign in with a Personal Access Token (PAT) or run `gh auth login`."
    )))
}

/// Signs in using an existing GitHub CLI (`gh`) or Git Credential Manager session (optionally
/// launching Git Credential Manager's browser OAuth flow when `allow_interactive` is `true`),
/// verifies the token against `/user`, and stores it securely in `vault`.
pub fn sign_in_with_system_credentials(
    host: &str,
    label: Option<&str>,
    allow_interactive: bool,
    vault: &dyn TokenVault,
) -> CoreResult<(GitHubAccount, &'static str)> {
    let (token, source) = discover_system_github_token(host, allow_interactive)?;
    let account = sign_in_with_token(
        host,
        &token,
        label,
        GitHubAuthKind::GitCredentialImport,
        vault,
    )?;
    Ok((account, source))
}

fn sign_in_with_token(
    host: &str,
    token: &str,
    label: Option<&str>,
    auth_kind: GitHubAuthKind,
    vault: &dyn TokenVault,
) -> CoreResult<GitHubAccount> {
    let norm_host = normalize_github_host(host)?;
    let profile = verify_token_and_fetch_profile(&norm_host, token)?;
    let id = GitHubAccount::make_id(&norm_host, &profile.login);
    vault.store_token(&id, token.trim())?;

    let default_label = if norm_host.eq_ignore_ascii_case(DEFAULT_GITHUB_HOST) {
        "Personal"
    } else {
        "Enterprise"
    };
    let clean_label = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_label)
        .to_string();

    Ok(GitHubAccount {
        id,
        host: norm_host,
        login: profile.login,
        name: profile.name,
        email: profile.email,
        avatar_url: profile.avatar_url,
        label: clean_label,
        auth_kind,
        scopes: profile.scopes,
        is_default: false,
    })
}

/// Upserts `account` into `accounts` (preserving multi-account support and guaranteeing at least
/// one default account per host).
pub fn upsert_github_account(accounts: &mut Vec<GitHubAccount>, mut account: GitHubAccount) {
    let host_has_other_default = accounts
        .iter()
        .any(|a| a.id != account.id && a.host.eq_ignore_ascii_case(&account.host) && a.is_default);
    if !host_has_other_default {
        account.is_default = true;
    }
    if account.is_default {
        for existing in accounts.iter_mut() {
            if existing.host.eq_ignore_ascii_case(&account.host) {
                existing.is_default = false;
            }
        }
    }

    if let Some(pos) = accounts.iter().position(|a| a.id == account.id) {
        accounts[pos] = account;
    } else {
        accounts.push(account);
    }
}

/// Removes an account from `accounts` and wipes its secret token from `vault`.
pub fn remove_github_account(
    accounts: &mut Vec<GitHubAccount>,
    account_id: &str,
    vault: &dyn TokenVault,
) -> CoreResult<()> {
    vault.delete_token(account_id)?;
    let removed_host = accounts
        .iter()
        .find(|a| a.id == account_id)
        .map(|a| a.host.clone());
    accounts.retain(|a| a.id != account_id);

    if let Some(host) = removed_host
        && !accounts
            .iter()
            .any(|a| a.host.eq_ignore_ascii_case(&host) && a.is_default)
        && let Some(first) = accounts
            .iter_mut()
            .find(|a| a.host.eq_ignore_ascii_case(&host))
    {
        first.is_default = true;
    }
    Ok(())
}

/// Selects the best account strictly matching `host` (default for that host -> any account for
/// that exact host). Never falls back to another host's account so tokens cannot leak cross-host.
pub fn select_account_for_host<'a>(
    accounts: &'a [GitHubAccount],
    host: &str,
) -> Option<&'a GitHubAccount> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return None;
    }
    let target = normalize_github_host(trimmed).ok()?;
    accounts
        .iter()
        .find(|a| a.host.eq_ignore_ascii_case(&target) && a.is_default)
        .or_else(|| {
            accounts
                .iter()
                .find(|a| a.host.eq_ignore_ascii_case(&target))
        })
}

/// Parsed `~/.ssh/config` host-alias -> real `HostName` mapping.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SshHostAliasMap {
    /// Ordered `(host_pattern, target_hostname)` rules from `~/.ssh/config`.
    rules: Vec<(String, String)>,
}

impl SshHostAliasMap {
    /// Loads SSH host aliases from the current user's `~/.ssh/config` (returns empty map if
    /// missing or unreadable).
    pub fn load_default() -> Self {
        let Some(path) = default_ssh_config_path() else {
            return Self::default();
        };
        let Ok(content) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse(&content)
    }

    /// Parses an OpenSSH client config text (`Host <patterns...>` + `HostName <real-host>`).
    pub fn parse(content: &str) -> Self {
        let mut rules = Vec::new();
        let mut current_hosts: Vec<String> = Vec::new();

        for raw_line in content.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (key, val) = split_ssh_kv(line);
            if key.eq_ignore_ascii_case("host") {
                current_hosts = val
                    .split_whitespace()
                    .filter(|p| !p.starts_with('!'))
                    .map(str::to_string)
                    .collect();
            } else if key.eq_ignore_ascii_case("hostname") && !val.is_empty() {
                for pat in &current_hosts {
                    rules.push((pat.clone(), val.to_string()));
                }
            }
        }

        Self { rules }
    }

    /// Resolves an SSH host alias (e.g. `github-work`) to its configured `HostName`
    /// (e.g. `github.com` or `git.corp.internal`).
    pub fn resolve<'a>(&'a self, host: &'a str) -> &'a str {
        for (pattern, target) in &self.rules {
            if ssh_pattern_matches(pattern, host) {
                return target.as_str();
            }
        }
        host
    }
}

fn split_ssh_kv(line: &str) -> (&str, &str) {
    if let Some((k, v)) = line.split_once('=') {
        return (k.trim(), v.trim().trim_matches('"'));
    }
    let mut parts = line.splitn(2, char::is_whitespace);
    let key = parts.next().unwrap_or("").trim();
    let val = parts.next().unwrap_or("").trim().trim_matches('"');
    (key, val)
}

fn ssh_pattern_matches(pattern: &str, candidate: &str) -> bool {
    if pattern == "*" {
        return false; // Ignore catch-all `*` so non-aliased hosts aren't blindly rewritten
    }
    if !pattern.contains('*') && !pattern.contains('?') {
        return pattern.eq_ignore_ascii_case(candidate);
    }
    wildcard_match(
        &pattern.to_ascii_lowercase(),
        &candidate.to_ascii_lowercase(),
    )
}

fn wildcard_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn default_ssh_config_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(|h| PathBuf::from(h).join(".ssh").join("config"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".ssh").join("config"))
    }
}

/// Resolved GitHub / GHES repository coordinates extracted from a Git remote URL.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GitHubRemoteId {
    pub remote_name: String,
    pub host: String,
    pub owner: String,
    pub repo: String,
    pub raw_url: String,
}

impl GitHubRemoteId {
    /// Returns `"owner/repo"`.
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// Returns `https://{host}/{owner}/{repo}`.
    pub fn repo_url(&self) -> String {
        github_repo_url(self)
    }
}

/// Parses a Git remote URL (HTTPS, HTTP, `ssh://`, `git://`, or SCP-style `git@host:owner/repo.git`
/// including custom `~/.ssh/config` host aliases) into a [`GitHubRemoteId`].
pub fn parse_github_remote_url(
    url: &str,
    remote_name: &str,
    ssh_aliases: &SshHostAliasMap,
) -> Option<GitHubRemoteId> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (raw_host, raw_path, is_ssh) = if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        let (auth_host, path) = rest.split_once('/')?;
        let host_port = auth_host.rsplit('@').next().unwrap_or(auth_host);
        let host = strip_port_from_host(host_port);
        (host, path, false)
    } else if let Some(rest) = trimmed
        .strip_prefix("ssh://")
        .or_else(|| trimmed.strip_prefix("git://"))
    {
        let (auth_host, path) = rest.split_once('/')?;
        let host_port = auth_host.rsplit('@').next().unwrap_or(auth_host);
        let host = strip_port_from_host(host_port);
        (host, path, true)
    } else if let Some((left, path)) = trimmed.split_once(':') {
        // Reject Windows drive paths like `C:\repo` or `C:/repo`.
        if left.len() == 1 || left.contains('\\') || left.contains('/') {
            return None;
        }
        let host = left.rsplit('@').next().unwrap_or(left);
        (host, path, true)
    } else {
        return None;
    };

    let resolved_host = if is_ssh {
        ssh_aliases.resolve(raw_host)
    } else {
        raw_host
    }
    .trim()
    .to_ascii_lowercase();

    if !is_valid_github_hostname(&resolved_host) || is_known_non_github_host(&resolved_host) {
        return None;
    }

    let clean_path = raw_path
        .trim_start_matches('/')
        .trim_end_matches('/')
        .strip_suffix(".git")
        .unwrap_or_else(|| raw_path.trim_start_matches('/').trim_end_matches('/'));

    let mut segments = clean_path.split('/').filter(|s| !s.is_empty());
    let owner = segments.next()?;
    let repo = segments.next()?;
    // GitHub repos have exact `<owner>/<repo>` path depth.
    if segments.next().is_some() {
        return None;
    }

    Some(GitHubRemoteId {
        remote_name: remote_name.to_string(),
        host: resolved_host,
        owner: owner.to_string(),
        repo: repo.to_string(),
        raw_url: trimmed.to_string(),
    })
}

fn is_known_non_github_host(host: &str) -> bool {
    const NON_GITHUB_HOSTS: &[&str] = &[
        "gitlab.com",
        "bitbucket.org",
        "codeberg.org",
        "sr.ht",
        "git.sr.ht",
        "gitea.com",
        "sourceforge.net",
        "git.code.sf.net",
        "dev.azure.com",
        "ssh.dev.azure.com",
    ];
    let bare = host.split(':').next().unwrap_or(host);
    NON_GITHUB_HOSTS
        .iter()
        .any(|&h| bare.eq_ignore_ascii_case(h))
        || bare.ends_with(".visualstudio.com")
}

fn strip_port_from_host(host_port: &str) -> &str {
    if let Some((host, port)) = host_port.rsplit_once(':')
        && port.chars().all(|c| c.is_ascii_digit())
    {
        return host;
    }
    host_port
}

/// Resolves all GitHub / GHES remotes configured on `repo_path` via `git remote -v` and
/// `~/.ssh/config` host aliases.
pub fn resolve_repo_github_remotes(repo_path: &Path) -> CoreResult<Vec<GitHubRemoteId>> {
    let ssh_aliases = SshHostAliasMap::load_default();
    resolve_repo_github_remotes_with_aliases(repo_path, &ssh_aliases)
}

/// Same as [`resolve_repo_github_remotes`] with an explicit [`SshHostAliasMap`] (testable).
pub fn resolve_repo_github_remotes_with_aliases(
    repo_path: &Path,
    ssh_aliases: &SshHostAliasMap,
) -> CoreResult<Vec<GitHubRemoteId>> {
    let out = GitCommand::new(Some(repo_path))
        .args(["remote", "-v"])
        .run_checked()?;

    let mut by_name: BTreeMap<String, GitHubRemoteId> = BTreeMap::new();
    for line in out.stdout_lossy().lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        let Some(url) = parts.next() else {
            continue;
        };
        if by_name.contains_key(name) {
            continue;
        }
        if let Some(parsed) = parse_github_remote_url(url, name, ssh_aliases) {
            by_name.insert(name.to_string(), parsed);
        }
    }

    let mut list: Vec<GitHubRemoteId> = by_name.into_values().collect();
    list.sort_by_key(|r| match r.remote_name.as_str() {
        "origin" => 0,
        "upstream" => 1,
        _ => 2,
    });
    Ok(list)
}

/// Resolves the primary GitHub / GHES remote for `repo_path` (preferring `origin`, then `upstream`,
/// then the first resolvable remote).
pub fn resolve_primary_github_remote(repo_path: &Path) -> CoreResult<Option<GitHubRemoteId>> {
    Ok(resolve_repo_github_remotes(repo_path)?.into_iter().next())
}

/// Builds the browser URL for creating a pre-scoped Personal Access Token on GitHub / GHES.
pub fn github_pat_creation_url(host: &str) -> String {
    let norm = normalize_github_host(host).unwrap_or_else(|_| DEFAULT_GITHUB_HOST.to_string());
    format!(
        "{}/settings/tokens/new?scopes=repo,read:org,read:user,user:email&description=GitRust",
        github_web_base(&norm)
    )
}

/// Builds the browser URL for GitHub Developer Settings (OAuth Apps) on GitHub / GHES.
pub fn github_oauth_apps_url(host: &str) -> String {
    let norm = normalize_github_host(host).unwrap_or_else(|_| DEFAULT_GITHUB_HOST.to_string());
    format!("{}/settings/developers", github_web_base(&norm))
}

/// Builds the browser URL for a GitHub repository root.
pub fn github_repo_url(remote: &GitHubRemoteId) -> String {
    format!(
        "{}/{}/{}",
        github_web_base(&remote.host),
        remote.owner,
        remote.repo
    )
}

/// Builds the browser URL for a specific branch (`tree/<branch>`).
pub fn github_branch_url(remote: &GitHubRemoteId, branch: &str) -> String {
    format!(
        "{}/tree/{}",
        github_repo_url(remote),
        encode_url_path_preserving_slashes(branch)
    )
}

/// Builds the browser URL for a specific commit (`commit/<sha>`).
pub fn github_commit_url(remote: &GitHubRemoteId, sha: &str) -> String {
    format!("{}/commit/{}", github_repo_url(remote), sha.trim())
}

/// Builds the browser URL for a specific file and optional 1-based line number
/// (`blob/<ref>/<path>#L<line>`).
pub fn github_file_line_url(
    remote: &GitHubRemoteId,
    git_ref: &str,
    file_path: &str,
    line: Option<u32>,
) -> String {
    let base = format!(
        "{}/blob/{}/{}",
        github_repo_url(remote),
        encode_url_path_preserving_slashes(git_ref),
        encode_url_path_preserving_slashes(file_path.trim_start_matches('/'))
    );
    match line {
        Some(n) if n > 0 => format!("{base}#L{n}"),
        _ => base,
    }
}

/// Builds a pre-filled GitHub Pull Request creation URL (`/compare/<base>...<head>?expand=1...`).
pub fn github_compare_pr_url(
    remote: &GitHubRemoteId,
    base_branch: &str,
    head_branch: &str,
    title: Option<&str>,
    body: Option<&str>,
) -> String {
    let mut url = format!(
        "{}/compare/{}...{}?expand=1",
        github_repo_url(remote),
        encode_url_path_preserving_slashes(base_branch),
        encode_url_path_preserving_slashes(head_branch),
    );
    if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
        url.push_str("&title=");
        url.push_str(&encode_query_component(t));
    }
    if let Some(b) = body.map(str::trim).filter(|s| !s.is_empty()) {
        url.push_str("&body=");
        url.push_str(&encode_query_component(b));
    }
    url
}

/// Percent-encodes a URL query component safely (`RFC 3986` unreserved chars untouched).
pub(crate) fn encode_query_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn encode_url_path_preserving_slashes(input: &str) -> String {
    input
        .split('/')
        .map(encode_query_component)
        .collect::<Vec<_>>()
        .join("/")
}

/// Opens an `http://` or `https://` URL in the OS default web browser without shell interpolation.
pub fn open_url_in_browser(url: &str) -> CoreResult<()> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err(CoreError::invalid_input(format!(
            "refusing to open non-HTTP(S) URL `{trimmed}`"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(CoreError::invalid_input("URL contains control characters"));
    }

    #[cfg(windows)]
    {
        // `explorer.exe` launches the registered default browser for http/https URLs directly
        // without invoking `cmd.exe /C start`, preventing `&`/`%`/`^` shell injection.
        Command::new("explorer.exe")
            .arg(trimmed)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| CoreError::io("opening URL in Windows default browser", e))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(trimmed)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| CoreError::io("opening URL in macOS default browser", e))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(trimmed)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| CoreError::io("opening URL via xdg-open", e))?;
        Ok(())
    }
}

pub(crate) fn map_ureq_error(err: ureq::Error) -> CoreError {
    match err {
        ureq::Error::Status(code, resp) => {
            let body_text = resp.into_string().unwrap_or_default();
            let detail = extract_github_error_message(&body_text).unwrap_or_else(|| {
                let trimmed = body_text.trim();
                let lower = trimmed.to_ascii_lowercase();
                if trimmed.is_empty() {
                    format!("HTTP {code}")
                } else if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
                    if code == 404 {
                        "HTTP 404: endpoint or OAuth Client ID not found".to_string()
                    } else {
                        format!("HTTP {code}: unexpected HTML error response from host")
                    }
                } else {
                    trimmed.chars().take(240).collect()
                }
            });
            if code == 401 || code == 403 {
                CoreError::auth(format!("HTTP {code}: {detail}"))
            } else {
                CoreError::network(Some(code), detail)
            }
        }
        ureq::Error::Transport(t) => CoreError::network(None, t.to_string()),
    }
}

fn extract_github_error_message(body: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(body).ok()?;
    let msg = val.get("message").and_then(serde_json::Value::as_str)?;
    if let Some(errors) = val.get("errors").and_then(serde_json::Value::as_array) {
        let extra: Vec<String> = errors
            .iter()
            .filter_map(|e| {
                e.get("message")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| e.get("code").and_then(serde_json::Value::as_str))
                    .map(str::to_string)
            })
            .collect();
        if !extra.is_empty() {
            return Some(format!("{msg} ({})", extra.join("; ")));
        }
    }
    Some(msg.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn resolves_https_ssh_and_custom_ssh_config_aliases() {
        let ssh_cfg = r"
            # Work GitHub alias
            Host gh-work github-work
                HostName github.com
                User git

            Host corp-*
                HostName git.acme.internal
                IdentityFile ~/.ssh/id_acme

            Host *
                ServerAliveInterval 60
        ";
        let aliases = SshHostAliasMap::parse(ssh_cfg);

        let r1 =
            parse_github_remote_url("https://github.com/rust-lang/cargo.git", "origin", &aliases)
                .expect("parse https");
        assert_eq!(r1.host, "github.com");
        assert_eq!(r1.owner, "rust-lang");
        assert_eq!(r1.repo, "cargo");

        let r2 = parse_github_remote_url("git@gh-work:team-x/gitrust.git", "origin", &aliases)
            .expect("parse ssh alias");
        assert_eq!(r2.host, "github.com");
        assert_eq!(r2.owner, "team-x");
        assert_eq!(r2.repo, "gitrust");

        let r3 = parse_github_remote_url(
            "ssh://git@corp-eu:22/platform/backend.git",
            "upstream",
            &aliases,
        )
        .expect("parse ghes wildcard alias");
        assert_eq!(r3.host, "git.acme.internal");
        assert_eq!(r3.owner, "platform");
        assert_eq!(r3.repo, "backend");

        // Local Windows path must NOT be misclassified as SCP SSH remote.
        assert!(parse_github_remote_url(r"C:\Users\dev\repo", "origin", &aliases).is_none());
    }

    #[test]
    fn builds_view_on_github_and_compare_urls() {
        let remote = GitHubRemoteId {
            remote_name: "origin".to_string(),
            host: "git.acme.internal".to_string(),
            owner: "acme".to_string(),
            repo: "gitrust".to_string(),
            raw_url: "git@git.acme.internal:acme/gitrust.git".to_string(),
        };
        assert_eq!(
            github_repo_url(&remote),
            "https://git.acme.internal/acme/gitrust"
        );
        assert_eq!(
            github_branch_url(&remote, "feature/pr workflow"),
            "https://git.acme.internal/acme/gitrust/tree/feature/pr%20workflow"
        );
        assert_eq!(
            github_commit_url(&remote, "abc1234"),
            "https://git.acme.internal/acme/gitrust/commit/abc1234"
        );
        assert_eq!(
            github_file_line_url(&remote, "main", "src/main.rs", Some(42)),
            "https://git.acme.internal/acme/gitrust/blob/main/src/main.rs#L42"
        );
        let pr_url = github_compare_pr_url(
            &remote,
            "main",
            "feat/pr-workflow",
            Some("Add GitHub PRs"),
            Some("Closes #1"),
        );
        assert!(pr_url.contains("/compare/main...feat/pr-workflow?expand=1"));
        assert!(pr_url.contains("title=Add%20GitHub%20PRs"));
    }

    #[test]
    fn device_flow_pat_signin_and_multi_account_vault_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock github server");
        let addr = listener.local_addr().expect("mock addr");
        let base_url = format!("http://127.0.0.1:{}", addr.port());

        let server = thread::spawn(move || {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().expect("accept");
                let req = read_http_request(&mut stream);
                let first_line = req.lines().next().unwrap_or("");

                let (status, extra_headers, body) = if first_line
                    .starts_with("POST /login/device/code")
                {
                    (
                        "200 OK",
                        "",
                        r#"{"device_code":"dev123","user_code":"ABCD-1234","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#,
                    )
                } else if first_line.starts_with("POST /login/oauth/access_token") {
                    if req.contains("dev123") {
                        (
                            "200 OK",
                            "",
                            r#"{"access_token":"gho_mock_token_999","token_type":"bearer","scope":"repo,read:org"}"#,
                        )
                    } else {
                        ("200 OK", "", r#"{"error":"authorization_pending"}"#)
                    }
                } else if first_line.starts_with("GET /user ") {
                    (
                        "200 OK",
                        "X-OAuth-Scopes: repo, read:org, read:user\r\n",
                        r#"{"login":"alex-dev","name":"Alex","email":"alex@example.com"}"#,
                    )
                } else {
                    ("404 Not Found", "", r#"{"message":"not found"}"#)
                };

                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let dc = request_device_code(&base_url, "test-client", None).expect("request device code");
        assert_eq!(dc.user_code, "ABCD-1234");

        let pending =
            poll_device_access_token(&base_url, "test-client", "other", 5).expect("poll pending");
        assert_eq!(pending, DevicePollOutcome::Pending { interval_secs: 5 });

        let granted = poll_device_access_token(&base_url, "test-client", &dc.device_code, 5)
            .expect("poll authorized");
        let token = match granted {
            DevicePollOutcome::Authorized { access_token, .. } => access_token,
            other => panic!("expected Authorized, got {other:?}"),
        };

        let vault = MemoryTokenVault::default();
        let account = complete_device_sign_in(&base_url, &token, Some("Work"), &vault)
            .expect("complete sign in");
        assert_eq!(account.login, "alex-dev");
        assert_eq!(account.label, "Work");
        assert_eq!(account.scopes, vec!["repo", "read:org", "read:user"]);
        assert_eq!(
            vault.get_token(&account.id).expect("read vault"),
            Some("gho_mock_token_999".to_string())
        );

        let mut accounts = Vec::new();
        upsert_github_account(&mut accounts, account.clone());
        assert_eq!(
            select_account_for_host(&accounts, &base_url).map(|a| a.login.as_str()),
            Some("alex-dev")
        );

        remove_github_account(&mut accounts, &account.id, &vault).expect("remove account");
        assert!(accounts.is_empty());
        assert_eq!(vault.get_token(&account.id).expect("read vault"), None);

        server.join().expect("join mock server");
    }

    #[test]
    fn rejects_placeholder_oauth_client_id_and_parses_git_credential_output() {
        assert!(is_placeholder_oauth_client_id(""));
        assert!(is_placeholder_oauth_client_id(
            DEFAULT_GITHUB_OAUTH_CLIENT_ID
        ));
        assert!(!is_placeholder_oauth_client_id("Ov23liRealApp12345"));

        assert_eq!(
            resolve_oauth_client_id(Some(DEFAULT_GITHUB_OAUTH_CLIENT_ID)),
            std::env::var("GITRUST_GITHUB_CLIENT_ID")
                .ok()
                .filter(|s| !is_placeholder_oauth_client_id(s))
                .unwrap_or_default()
        );
        assert_eq!(
            resolve_oauth_client_id(Some("Ov23liCustomApp99")),
            "Ov23liCustomApp99"
        );

        let err = request_device_code("github.com", DEFAULT_GITHUB_OAUTH_CLIENT_ID, None)
            .expect_err("placeholder client id must be rejected before HTTP");
        assert!(err.to_string().contains("OAuth App Client ID"));

        let cred_stdout =
            "protocol=https\nhost=github.com\nusername=octocat\npassword=gho_secret_token_123\r\n";
        assert_eq!(
            parse_git_credential_password(cred_stdout).as_deref(),
            Some("gho_secret_token_123")
        );
        assert_eq!(
            github_pat_creation_url("github.com"),
            "https://github.com/settings/tokens/new?scopes=repo,read:org,read:user,user:email&description=GitRust"
        );
        assert_eq!(
            github_oauth_apps_url("git.acme.internal"),
            "https://git.acme.internal/settings/developers"
        );
    }

    #[test]
    fn select_account_for_host_never_leaks_tokens_across_hosts() {
        let gh_account = GitHubAccount {
            id: "github.com:octocat".to_string(),
            host: "github.com".to_string(),
            login: "octocat".to_string(),
            name: None,
            email: None,
            avatar_url: None,
            label: "Personal".to_string(),
            auth_kind: GitHubAuthKind::PersonalAccessToken,
            scopes: vec!["repo".to_string()],
            is_default: true,
        };
        let ghes_account = GitHubAccount {
            id: "git.acme.internal:corp-dev".to_string(),
            host: "git.acme.internal".to_string(),
            login: "corp-dev".to_string(),
            name: None,
            email: None,
            avatar_url: None,
            label: "Enterprise".to_string(),
            auth_kind: GitHubAuthKind::PersonalAccessToken,
            scopes: vec!["repo".to_string()],
            is_default: true,
        };
        let accounts = vec![gh_account, ghes_account];

        assert_eq!(
            select_account_for_host(&accounts, "github.com").map(|a| a.login.as_str()),
            Some("octocat")
        );
        assert_eq!(
            select_account_for_host(&accounts, "https://GitHub.com/").map(|a| a.login.as_str()),
            Some("octocat")
        );
        assert_eq!(
            select_account_for_host(&accounts, "git.acme.internal").map(|a| a.login.as_str()),
            Some("corp-dev")
        );

        // Must never fall back to github.com or GHES accounts for unrelated hosts!
        assert!(select_account_for_host(&accounts, "gitlab.com").is_none());
        assert!(select_account_for_host(&accounts, "bitbucket.org").is_none());
        assert!(select_account_for_host(&accounts, "evil.example.com").is_none());
        assert!(select_account_for_host(&accounts, "").is_none());

        let aliases = SshHostAliasMap::default();
        assert!(
            parse_github_remote_url("https://gitlab.com/org/repo.git", "origin", &aliases)
                .is_none()
        );
        assert!(
            parse_github_remote_url("git@bitbucket.org:org/repo.git", "origin", &aliases).is_none()
        );
        assert!(
            parse_github_remote_url("https://dev.azure.com/org/repo.git", "origin", &aliases)
                .is_none()
        );
    }

    #[test]
    fn normalize_github_host_rejects_cleartext_spoofing_and_flag_injection() {
        // Legitimate HTTPS hosts & ports
        assert_eq!(
            normalize_github_host("https://GitHub.com/").expect("github"),
            "github.com"
        );
        assert_eq!(
            normalize_github_host("git.corp.io:8443").expect("ghes with port"),
            "git.corp.io:8443"
        );
        assert_eq!(normalize_github_host("").expect("default"), "github.com");

        // Strict loopback HTTP allowed in unit tests only
        assert_eq!(
            normalize_github_host("http://127.0.0.1:8080/").expect("loopback"),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            normalize_github_host("http://localhost:9000").expect("localhost"),
            "http://localhost:9000"
        );

        // Cleartext HTTP & host-spoofing bypasses MUST be rejected
        for bad in [
            "http://localhost:80@evil.com",
            "http://127.0.0.1:80@evil.com",
            "http://127.0.0.1:80/../../evil",
            "http://127.0.0.1:0",
            "http://evil.com",
            "HTTP://evil.com",
            "ftp://github.com",
            "-hostname.evil.com",
            "--version",
            "user@github.com",
            "github.com?foo=bar",
            "github.com#frag",
            r"github.com\evil.com",
            "github..com",
            ".github.com",
            "github.com.",
            "github.com:99999",
            "github.com:0",
            "github.com:abc",
            "git hub.com",
            "github.com\r\nX-Injected: 1",
        ] {
            assert!(
                normalize_github_host(bad).is_err(),
                "expected normalize_github_host({bad:?}) to fail"
            );
        }

        // Direct API/web base calls must never echo non-loopback cleartext HTTP
        assert!(!github_api_base("http://evil.com").starts_with("http://"));
        assert!(!github_web_base("http://localhost:80@evil.com").starts_with("http://"));
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        let mut data = Vec::new();
        let mut buf = [0u8; 2048];
        let mut content_len: usize = 0;
        let mut header_end: Option<usize> = None;

        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            data.extend_from_slice(&buf[..n]);
            if header_end.is_none()
                && let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n")
            {
                header_end = Some(pos + 4);
                let hdr = String::from_utf8_lossy(&data[..pos]);
                for line in hdr.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            if let Some(end) = header_end
                && data.len() >= end + content_len
            {
                break;
            }
        }
        String::from_utf8_lossy(&data).into_owned()
    }
}
