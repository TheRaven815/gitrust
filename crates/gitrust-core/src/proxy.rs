//! Shared HTTP/HTTPS/SOCKS proxy detection and exception matching for `gitrust-core`.
//!
//! Used by both the self-updater (`updater.rs`) and GitHub client/authentication
//! (`github_auth.rs`, `github_api.rs`) so system proxies on Windows and macOS work
//! consistently across all outbound network requests.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::error::CoreError;
#[cfg(any(windows, target_os = "macos"))]
use crate::platform::configure_background_command;
use crate::security::redact_sensitive_text;

/// Short TTL for cached OS system proxy queries so burst requests avoid spawning
/// repeated subprocesses while still picking up OS proxy toggles quickly.
#[cfg(any(windows, target_os = "macos"))]
const SYSTEM_PROXY_CACHE_TTL: Duration = Duration::from_secs(10);

#[cfg(any(windows, target_os = "macos"))]
#[derive(Debug, Clone)]
struct CachedSystemProxyOutput {
    fetched_at: Instant,
    raw_output: Option<String>,
}

#[cfg(any(windows, target_os = "macos"))]
static SYSTEM_PROXY_CACHE: OnceLock<Mutex<Option<CachedSystemProxyOutput>>> = OnceLock::new();

/// Returns `true` when any standard proxy environment variable is set and non-empty.
///
/// Includes `HTTP_PROXY` / `http_proxy` alongside `HTTPS_PROXY` and `ALL_PROXY` so
/// explicit user/CI environment configuration always takes precedence over OS proxy
/// lookup (and `ureq` picks them up automatically).
pub fn has_explicit_env_proxy() -> bool {
    has_explicit_env_proxy_with(|key| std::env::var_os(key).is_some_and(|val| !val.is_empty()))
}

fn has_explicit_env_proxy_with<F>(mut is_non_empty: F) -> bool
where
    F: FnMut(&str) -> bool,
{
    [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .iter()
    .any(|key| is_non_empty(key))
}

/// Builds the ordered list of proxy attempts for transient-retry callers.
///
/// When a system proxy is detected and `max_attempts >= 2`, the final attempt falls back
/// to a direct connection (`None`) in case the OS proxy is transiently unreachable.
pub fn build_proxy_attempts(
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
    attempts.push(None);
    attempts
}

/// Detects the OS-configured system proxy URL (if any) for `url`.
///
/// Returns `None` if explicit proxy environment variables are present (letting `ureq`
/// honor them directly), if no system proxy is enabled, or if `url`'s host matches the
/// OS bypass/exception list.
pub fn detect_system_proxy_for_url(url: &str) -> Option<String> {
    if has_explicit_env_proxy() {
        return None;
    }

    #[cfg(target_os = "macos")]
    {
        let raw = query_cached_os_proxy_output(query_macos_scutil_output)?;
        parse_macos_scutil_proxy(&raw, url)
    }

    #[cfg(windows)]
    {
        let raw = query_cached_os_proxy_output(query_windows_internet_settings_output)?;
        parse_windows_internet_settings(&raw, url)
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = url;
        None
    }
}

/// Builds a `ureq::Agent` configured with timeouts, optional user agent, and an
/// optional explicit proxy URL (HTTP, HTTPS, or SOCKS4/4a/5).
pub fn build_agent_with_proxy(
    proxy: Option<&str>,
    connect_timeout: Duration,
    read_timeout: Duration,
    write_timeout: Option<Duration>,
    user_agent: Option<&str>,
) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(connect_timeout)
        .timeout_read(read_timeout);
    if let Some(wt) = write_timeout {
        builder = builder.timeout_write(wt);
    }
    if let Some(ua) = user_agent {
        builder = builder.user_agent(ua);
    }
    if let Some(proxy_url) = proxy
        && let Ok(parsed) = ureq::Proxy::new(proxy_url)
    {
        builder = builder.proxy(parsed);
    }
    builder.build()
}

#[cfg(any(windows, target_os = "macos"))]
fn query_cached_os_proxy_output(fetcher: fn() -> Option<String>) -> Option<String> {
    let cache = SYSTEM_PROXY_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some(entry) = guard.as_ref()
        && entry.fetched_at.elapsed() < SYSTEM_PROXY_CACHE_TTL
    {
        return entry.raw_output.clone();
    }
    let fresh = fetcher();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some(CachedSystemProxyOutput {
            fetched_at: Instant::now(),
            raw_output: fresh.clone(),
        });
    }
    fresh
}

#[cfg(target_os = "macos")]
fn query_macos_scutil_output() -> Option<String> {
    let mut cmd = std::process::Command::new("scutil");
    configure_background_command(&mut cmd);
    let output = cmd
        .arg("--proxy")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(windows)]
fn query_windows_internet_settings_output() -> Option<String> {
    let mut cmd = std::process::Command::new("reg.exe");
    configure_background_command(&mut cmd);
    let output = cmd
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Strips optional `[...]` brackets around an IPv6 literal.
pub fn strip_ipv6_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

/// Extracts the URL scheme (`http` or `https`), defaulting to `"https"` when absent.
fn extract_url_scheme(url_or_host: &str) -> &str {
    url_or_host
        .split_once("://")
        .map_or("https", |(scheme, _)| scheme.trim())
}

/// Extracts the host component from a URL (or bare `host[:port]` string).
pub fn extract_url_host(url: &str) -> Option<&str> {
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
    // Bare IPv6 literal without port (contains multiple ':')
    if host_port.matches(':').count() > 1 {
        let inner = host_port.trim();
        return (!inner.is_empty()).then_some(inner);
    }
    let host = host_port
        .split_once(':')
        .map_or(host_port, |(h, _)| h)
        .trim();
    (!host.is_empty()).then_some(host)
}

/// Returns `true` if `host` refers to the local loopback interface.
fn is_loopback_host(host: &str) -> bool {
    let normalized = strip_ipv6_brackets(host.trim()).to_ascii_lowercase();
    if normalized == "localhost" || normalized == "localhost.localdomain" {
        return true;
    }
    if let Ok(v4) = normalized.parse::<Ipv4Addr>() {
        return v4.is_loopback();
    }
    if let Ok(v6) = normalized.parse::<Ipv6Addr>() {
        return v6.is_loopback();
    }
    false
}

/// Parses an IPv4 address in full (`a.b.c.d`) or BSD/macOS short CIDR form (`169.254`, `10`,
/// `192.168.1`), right-padding omitted octets with `0`.
fn parse_ipv4_prefix_addr(raw: &str) -> Option<Ipv4Addr> {
    if let Ok(addr) = raw.parse::<Ipv4Addr>() {
        return Some(addr);
    }
    let mut octets = [0u8; 4];
    let mut count = 0usize;
    for part in raw.split('.') {
        if count >= 4 || part.is_empty() {
            return None;
        }
        octets[count] = part.parse::<u8>().ok()?;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    Some(Ipv4Addr::from(octets))
}

/// Evaluates whether `host` falls inside a CIDR subnet `pattern` (IPv4, short-form IPv4
/// such as `169.254/16`, or IPv6 such as `fe80::/10`).
fn host_matches_cidr(host: &str, pattern: &str) -> bool {
    let Some((addr_str, prefix_str)) = pattern.split_once('/') else {
        return false;
    };
    let addr_str = strip_ipv6_brackets(addr_str.trim());
    let Ok(prefix_len) = prefix_str.trim().parse::<u32>() else {
        return false;
    };

    if let (Ok(host_v4), Some(net_v4)) = (host.parse::<Ipv4Addr>(), parse_ipv4_prefix_addr(addr_str))
    {
        if prefix_len > 32 {
            return false;
        }
        let mask = if prefix_len == 0 {
            0u32
        } else {
            !0u32 << (32 - prefix_len)
        };
        return (u32::from(host_v4) & mask) == (u32::from(net_v4) & mask);
    }

    if let (Ok(host_v6), Ok(net_v6)) = (host.parse::<Ipv6Addr>(), addr_str.parse::<Ipv6Addr>()) {
        if prefix_len > 128 {
            return false;
        }
        let mask = if prefix_len == 0 {
            0u128
        } else {
            !0u128 << (128 - prefix_len)
        };
        return (u128::from(host_v6) & mask) == (u128::from(net_v6) & mask);
    }

    false
}

/// Strips an optional `:port` or `:*` suffix from an exception pattern (preserving IPv6
/// addresses and CIDR notation).
fn strip_optional_pattern_port(pat: &str) -> &str {
    if pat.contains('/') {
        return pat;
    }
    if let Some(after_bracket) = pat.strip_prefix('[')
        && let Some(end) = after_bracket.find(']')
    {
        return &after_bracket[..end];
    }
    if pat.matches(':').count() == 1
        && let Some((left, right)) = pat.split_once(':')
        && !left.is_empty()
        && (right == "*" || (!right.is_empty() && right.bytes().all(|b| b.is_ascii_digit())))
    {
        return left;
    }
    pat
}

/// Returns `true` if `host` matches a proxy exception / bypass rule.
///
/// Supports exact hosts, leading/trailing wildcards (`*.local`, `10.*`), domain suffixes
/// (`.corp.internal`), IPv4/IPv6 CIDR rules including BSD/macOS short form (`169.254/16`,
/// `10/8`, `fe80::/10`), optional `:port` suffixes, and Windows `<local>`.
pub fn host_matches_exception(host: &str, pattern: &str) -> bool {
    let host = strip_ipv6_brackets(host.trim()).to_ascii_lowercase();
    let raw_pat = pattern.trim().to_ascii_lowercase();
    if host.is_empty() || raw_pat.is_empty() {
        return false;
    }
    if raw_pat == "<local>" {
        return is_loopback_host(&host) || (!host.contains('.') && !host.contains(':'));
    }
    // Strip optional scheme prefix if someone wrote `http://*.corp.local` in ProxyOverride.
    let pat_no_scheme = raw_pat
        .split_once("://")
        .map_or(raw_pat.as_str(), |(_, after)| after);
    let pat = strip_ipv6_brackets(strip_optional_pattern_port(pat_no_scheme));
    if pat.is_empty() {
        return false;
    }
    if pat.contains('/') {
        return host_matches_cidr(&host, pat);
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
        return host.ends_with(pat) || host == bare_domain;
    }
    false
}

/// Validates a proxy host token and formats a canonical proxy URL (`scheme://host:port` or
/// `scheme://[ipv6]:port`).
fn format_proxy_url(scheme: &str, host: &str, port: u16) -> Option<String> {
    if port == 0 {
        return None;
    }
    let bare = strip_ipv6_brackets(host.trim());
    if bare.is_empty()
        || !bare.bytes().all(|b| {
            !b.is_ascii_control()
                && !b.is_ascii_whitespace()
                && !matches!(b, b'@' | b'/' | b'\\' | b'?' | b'#')
        })
    {
        return None;
    }
    Some(if bare.contains(':') {
        format!("{scheme}://[{bare}]:{port}")
    } else {
        format!("{scheme}://{bare}:{port}")
    })
}

/// Normalizes a single Windows `ProxyServer` endpoint string (e.g. `127.0.0.1:8080`,
/// `http://127.0.0.1:8080`, `socks5://127.0.0.1:1080`, `[::1]:8080`) with a default scheme.
fn normalize_proxy_endpoint(raw: &str, default_scheme: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let (scheme, host_port) = if let Some((s, rest)) = trimmed.split_once("://") {
        let normalized_scheme = match s.trim().to_ascii_lowercase().as_str() {
            "http" | "https" => "http", // ureq uses HTTP CONNECT over `http://` proxy URLs
            "socks" | "socks5" | "socks5h" => "socks5",
            "socks4" => "socks4",
            "socks4a" => "socks4a",
            _ => return None,
        };
        (normalized_scheme, rest.trim())
    } else {
        (default_scheme, trimmed)
    };

    // Strip any trailing path if present.
    let authority = host_port.split(['/', '?', '#']).next()?.trim();
    if authority.is_empty() {
        return None;
    }

    let (host, port_str) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let end = after_bracket.find(']')?;
        let h = &after_bracket[..end];
        let rest = after_bracket[end + 1..].trim();
        let p = rest.strip_prefix(':')?;
        (h, p)
    } else {
        let (h, p) = authority.rsplit_once(':')?;
        (h, p)
    };

    let port = port_str.trim().parse::<u16>().ok()?;
    format_proxy_url(scheme, host, port)
}

/// Parses `scutil --proxy` output on macOS and returns the best proxy URL for `target_url_or_host`.
///
/// Supports HTTP, HTTPS, and SOCKS proxies (`SOCKSEnable`/`SOCKSProxy`/`SOCKSPort`) and
/// honors `ExceptionsList` including wildcard and CIDR (`169.254/16`) rules.
#[allow(clippy::similar_names)]
pub fn parse_macos_scutil_proxy(output: &str, target_url_or_host: &str) -> Option<String> {
    let target_scheme = extract_url_scheme(target_url_or_host);
    let target_host = extract_url_host(target_url_or_host).unwrap_or(target_url_or_host.trim());

    let mut in_exceptions = false;
    let mut exceptions: Vec<&str> = Vec::new();
    let mut https_enable = false;
    let mut https_host: Option<&str> = None;
    let mut https_port: Option<u16> = None;
    let mut http_enable = false;
    let mut http_host: Option<&str> = None;
    let mut http_port: Option<u16> = None;
    let mut socks_enable = false;
    let mut socks_host: Option<&str> = None;
    let mut socks_port: Option<u16> = None;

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
            "SOCKSEnable" => socks_enable = is_enabled,
            "SOCKSProxy" => socks_host = Some(val),
            "SOCKSPort" => socks_port = parsed_port,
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

    let candidates = if target_scheme.eq_ignore_ascii_case("http") {
        [
            (http_enable, "http", http_host, http_port),
            (https_enable, "http", https_host, https_port),
            (socks_enable, "socks5", socks_host, socks_port),
        ]
    } else {
        [
            (https_enable, "http", https_host, https_port),
            (http_enable, "http", http_host, http_port),
            (socks_enable, "socks5", socks_host, socks_port),
        ]
    };

    for (enabled, scheme, host, port) in candidates {
        if enabled
            && let (Some(h), Some(p)) = (host, port)
            && let Some(url) = format_proxy_url(scheme, h, p)
        {
            return Some(url);
        }
    }
    None
}

/// Parses `reg.exe query "HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings"`
/// output and returns the best proxy URL for `target_url_or_host`.
///
/// Honors `ProxyEnable`, `ProxyServer` (single endpoint or `http=...;https=...;socks=...`
/// per-scheme mappings), `ProxyOverride` (wildcards, CIDR, `<local>`), and `WinINET`'s
/// default loopback bypass unless `<-loopback>` is explicitly configured.
pub fn parse_windows_internet_settings(output: &str, target_url_or_host: &str) -> Option<String> {
    let target_scheme = extract_url_scheme(target_url_or_host);
    let target_host = extract_url_host(target_url_or_host).unwrap_or(target_url_or_host.trim());

    let mut proxy_enable = false;
    let mut proxy_server: Option<String> = None;
    let mut proxy_override: Option<String> = None;

    for raw_line in output.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("HKEY_") {
            continue;
        }
        // Format: `Name    REG_TYPE    Value` (fields separated by whitespace; value may contain spaces)
        let mut parts = trimmed.splitn(3, |c: char| c.is_ascii_whitespace());
        let Some(name) = parts.next() else { continue };
        let Some(rest_after_name) = parts.next().map(|_| {
            trimmed[name.len()..].trim_start()
        }) else {
            continue;
        };
        let Some((reg_type, raw_value)) = rest_after_name
            .split_once(|c: char| c.is_ascii_whitespace())
            .map(|(ty, val)| (ty.trim(), val.trim()))
        else {
            continue;
        };
        if !reg_type.starts_with("REG_") {
            continue;
        }

        if name.eq_ignore_ascii_case("ProxyEnable") {
            let v = raw_value.trim();
            proxy_enable = if let Some(hex) = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X"))
            {
                u32::from_str_radix(hex, 16).is_ok_and(|n| n != 0)
            } else {
                v.parse::<u32>().is_ok_and(|n| n != 0)
            };
        } else if name.eq_ignore_ascii_case("ProxyServer") && !raw_value.is_empty() {
            proxy_server = Some(raw_value.to_string());
        } else if name.eq_ignore_ascii_case("ProxyOverride") && !raw_value.is_empty() {
            proxy_override = Some(raw_value.to_string());
        }
    }

    if !proxy_enable {
        return None;
    }
    let server_raw = proxy_server?;

    let mut explicit_loopback_proxy = false;
    if let Some(ref overrides) = proxy_override {
        for entry in overrides
            .split([';', ',', ' ', '\t'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if entry.eq_ignore_ascii_case("<-loopback>") {
                explicit_loopback_proxy = true;
                continue;
            }
            if !target_host.is_empty() && host_matches_exception(target_host, entry) {
                return None;
            }
        }
    }

    // WinINET bypasses loopback addresses by default unless `<-loopback>` is present.
    if !explicit_loopback_proxy && !target_host.is_empty() && is_loopback_host(target_host) {
        return None;
    }

    parse_windows_proxy_server(&server_raw, target_scheme)
}

fn parse_windows_proxy_server(server_raw: &str, target_scheme: &str) -> Option<String> {
    let trimmed = server_raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Single proxy for all schemes (no `scheme=...` map entries).
    if !trimmed.contains('=') {
        return normalize_proxy_endpoint(trimmed, "http");
    }

    let mut secure_proxy: Option<String> = None;
    let mut plain_proxy: Option<String> = None;
    let mut socks_proxy: Option<String> = None;

    for part in trimmed.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let Some((scheme_key, value)) = part.split_once('=') else {
            continue;
        };
        match scheme_key.trim().to_ascii_lowercase().as_str() {
            "https" => secure_proxy = normalize_proxy_endpoint(value, "http"),
            "http" => plain_proxy = normalize_proxy_endpoint(value, "http"),
            "socks" | "socks5" => socks_proxy = normalize_proxy_endpoint(value, "socks5"),
            "socks4" => socks_proxy = normalize_proxy_endpoint(value, "socks4"),
            _ => {}
        }
    }

    if target_scheme.eq_ignore_ascii_case("http") {
        plain_proxy.or(secure_proxy).or(socks_proxy)
    } else {
        secure_proxy.or(plain_proxy).or(socks_proxy)
    }
}

/// Maps a `ureq::Error` into a redacted [`CoreError`] consistently across GitHub auth,
/// GitHub API, and self-updater HTTP calls.
///
/// - HTTP `429` and rate-limited `403` (`X-RateLimit-Remaining: 0` or `"rate limit"` in body)
///   map to [`CoreError::Network`] so rate limits are never misreported as broken credentials.
/// - HTTP `401` and non-rate-limit `403` map to [`CoreError::Auth`].
/// - All error bodies and transport messages are passed through [`redact_sensitive_text`].
pub(crate) fn map_ureq_error(err: ureq::Error) -> CoreError {
    match err {
        ureq::Error::Status(code, resp) => {
            let ratelimit_exhausted = resp
                .header("x-ratelimit-remaining")
                .is_some_and(|v| v.trim() == "0");
            let body_text = resp.into_string().unwrap_or_default();
            let detail = extract_api_error_message(&body_text).unwrap_or_else(|| {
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
            let redacted = redact_sensitive_text(&detail);
            let is_rate_limit = code == 429
                || (code == 403
                    && (ratelimit_exhausted
                        || detail.to_ascii_lowercase().contains("rate limit")));
            if is_rate_limit {
                CoreError::network(
                    Some(code),
                    format!("API rate limit reached: {redacted}"),
                )
            } else if code == 401 || code == 403 {
                CoreError::auth(format!("HTTP {code}: {redacted}"))
            } else {
                CoreError::network(Some(code), redacted)
            }
        }
        ureq::Error::Transport(t) => {
            CoreError::network(None, redact_sensitive_text(&t.to_string()))
        }
    }
}

fn extract_api_error_message(body: &str) -> Option<String> {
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

/// Shared test helper that reads a complete HTTP/1.1 request (headers + `Content-Length` body)
/// from a loopback mock server socket.
#[cfg(test)]
pub(crate) fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    use std::io::Read as _;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_env_proxy_checks_http_https_and_all_proxy() {
        assert!(has_explicit_env_proxy_with(|k| k == "HTTP_PROXY"));
        assert!(has_explicit_env_proxy_with(|k| k == "http_proxy"));
        assert!(has_explicit_env_proxy_with(|k| k == "HTTPS_PROXY"));
        assert!(has_explicit_env_proxy_with(|k| k == "https_proxy"));
        assert!(has_explicit_env_proxy_with(|k| k == "ALL_PROXY"));
        assert!(has_explicit_env_proxy_with(|k| k == "all_proxy"));
        assert!(!has_explicit_env_proxy_with(|k| k == "NO_PROXY"));
    }

    #[test]
    fn exception_matching_handles_cidr_short_ipv4_ipv6_wildcards_and_local() {
        // Short-form BSD/macOS CIDR (e.g. `169.254/16`, `10/8`, `192.168.1/24`)
        assert!(host_matches_exception("169.254.10.42", "169.254/16"));
        assert!(!host_matches_exception("169.255.0.1", "169.254/16"));
        assert!(host_matches_exception("10.20.30.40", "10/8"));
        assert!(!host_matches_exception("11.0.0.1", "10/8"));
        assert!(host_matches_exception("192.168.1.99", "192.168.1/24"));
        assert!(!host_matches_exception("192.168.2.1", "192.168.1/24"));

        // Full IPv4 & IPv6 CIDR
        assert!(host_matches_exception("127.0.0.5", "127.0.0.0/8"));
        assert!(host_matches_exception("fe80::1", "fe80::/10"));
        assert!(host_matches_exception("[fe80::abcd]", "fe80::/10"));
        assert!(!host_matches_exception("2001:db8::1", "fe80::/10"));

        // Wildcards, domain suffixes, and optional ports
        assert!(host_matches_exception("printer.local", "*.local"));
        assert!(host_matches_exception("corp.internal", ".corp.internal"));
        assert!(host_matches_exception("git.corp.internal", "*.corp.internal:*"));
        assert!(host_matches_exception("localhost", "localhost:8080"));

        // Windows `<local>`
        assert!(host_matches_exception("intranet", "<local>"));
        assert!(host_matches_exception("localhost", "<local>"));
        assert!(host_matches_exception("127.0.0.1", "<local>"));
        assert!(!host_matches_exception("api.github.com", "<local>"));
    }

    #[test]
    fn macos_scutil_parser_supports_socks_cidr_and_scheme_order() {
        let scutil_socks = r"
<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
  }
  HTTPEnable : 0
  HTTPSEnable : 0
  SOCKSEnable : 1
  SOCKSProxy : 127.0.0.1
  SOCKSPort : 1080
}
";
        assert_eq!(
            parse_macos_scutil_proxy(scutil_socks, "https://api.github.com/repos").as_deref(),
            Some("socks5://127.0.0.1:1080")
        );
        assert_eq!(
            parse_macos_scutil_proxy(scutil_socks, "https://169.254.169.254/latest"),
            None
        );
        assert_eq!(
            parse_macos_scutil_proxy(scutil_socks, "https://box.local/api"),
            None
        );

        let scutil_both = r"
<dictionary> {
  HTTPEnable : 1
  HTTPProxy : 127.0.0.1
  HTTPPort : 7890
  HTTPSEnable : 1
  HTTPSProxy : 127.0.0.1
  HTTPSPort : 7891
  SOCKSEnable : 1
  SOCKSProxy : 127.0.0.1
  SOCKSPort : 7892
}
";
        assert_eq!(
            parse_macos_scutil_proxy(scutil_both, "https://api.github.com").as_deref(),
            Some("http://127.0.0.1:7891")
        );
        assert_eq!(
            parse_macos_scutil_proxy(scutil_both, "http://example.com").as_deref(),
            Some("http://127.0.0.1:7890")
        );
    }

    #[test]
    fn windows_internet_settings_parser_handles_enable_maps_socks_and_overrides() {
        let disabled = r"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x0
    ProxyServer    REG_SZ    127.0.0.1:7890
";
        assert_eq!(
            parse_windows_internet_settings(disabled, "https://api.github.com"),
            None
        );

        let single = r"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    127.0.0.1:7890
    ProxyOverride    REG_SZ    *.corp.local;169.254/16;<local>
";
        assert_eq!(
            parse_windows_internet_settings(single, "https://api.github.com").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            parse_windows_internet_settings(single, "https://git.corp.local"),
            None
        );
        assert_eq!(
            parse_windows_internet_settings(single, "https://169.254.1.2"),
            None
        );
        assert_eq!(
            parse_windows_internet_settings(single, "http://intranet/repo"),
            None
        );
        // Loopback bypassed by default
        assert_eq!(
            parse_windows_internet_settings(single, "http://127.0.0.1:18080/api"),
            None
        );

        let per_scheme = r"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    http=10.0.0.2:8080;https=10.0.0.2:8443;socks=10.0.0.2:1080
    ProxyOverride    REG_SZ    <-loopback>;*.internal
";
        assert_eq!(
            parse_windows_internet_settings(per_scheme, "https://api.github.com").as_deref(),
            Some("http://10.0.0.2:8443")
        );
        assert_eq!(
            parse_windows_internet_settings(per_scheme, "http://example.com").as_deref(),
            Some("http://10.0.0.2:8080")
        );
        // `<-loopback>` enables proxying loopback explicitly
        assert_eq!(
            parse_windows_internet_settings(per_scheme, "http://127.0.0.1:8000").as_deref(),
            Some("http://10.0.0.2:8080")
        );

        let socks_only = r"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    socks=127.0.0.1:1080
";
        assert_eq!(
            parse_windows_internet_settings(socks_only, "https://api.github.com").as_deref(),
            Some("socks5://127.0.0.1:1080")
        );
    }

    #[test]
    fn build_proxy_attempts_adds_direct_fallback() {
        let attempts = build_proxy_attempts(Some("http://127.0.0.1:7891".to_string()), 3);
        assert_eq!(
            attempts,
            vec![
                Some("http://127.0.0.1:7891".to_string()),
                Some("http://127.0.0.1:7891".to_string()),
                None
            ]
        );
    }
}
