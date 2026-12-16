//! HTTPS validation, retry/proxy HTTP agent setup, and capped streaming downloads for updates.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};

use super::checksum::encode_hex_lower;
use super::{
    MAX_UPDATE_BYTES, MAX_UPDATE_METADATA_BYTES, UpdateDownloadProgress, UpdateDownloadStage,
    format_update_bytes,
};
use crate::error::{CoreError, CoreResult};
use crate::git_cli::CancellationToken;
use crate::proxy::{
    build_agent_with_proxy, build_proxy_attempts, detect_system_proxy_for_url, map_ureq_error,
};
use crate::security::redact_sensitive_text;
pub(super) fn stream_download_once(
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

pub(super) fn stream_download_once_with_cap(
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
        .map_err(map_ureq_error)?;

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

/// Validates that an update download/manifest URL uses HTTPS (allowing strict loopback HTTP only
/// inside unit tests). Rejects cleartext HTTP, userinfo (`@`), and control characters.
pub(super) fn validate_update_url(url: &str) -> CoreResult<()> {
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

static SHARED_UPDATE_META_AGENT: OnceLock<ureq::Agent> = OnceLock::new();
static SHARED_UPDATE_DOWNLOAD_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

pub(super) fn build_update_http_agent_with_proxy(
    proxy: Option<&str>,
    read_timeout: Duration,
) -> ureq::Agent {
    if proxy.is_none() {
        if read_timeout == Duration::from_secs(20) {
            return SHARED_UPDATE_META_AGENT
                .get_or_init(|| {
                    build_agent_with_proxy(
                        None,
                        Duration::from_secs(10),
                        Duration::from_secs(20),
                        None,
                        None,
                    )
                })
                .clone();
        }
        if read_timeout == Duration::from_secs(60) {
            return SHARED_UPDATE_DOWNLOAD_AGENT
                .get_or_init(|| {
                    build_agent_with_proxy(
                        None,
                        Duration::from_secs(10),
                        Duration::from_secs(60),
                        None,
                        None,
                    )
                })
                .clone();
        }
    }
    build_agent_with_proxy(proxy, Duration::from_secs(10), read_timeout, None, None)
}

pub(super) fn is_retryable_core_error(err: &CoreError) -> bool {
    match err {
        CoreError::Network { status: None, .. } => true,
        CoreError::Network {
            status: Some(code), ..
        } => matches!(*code, 408 | 500 | 502 | 503 | 504),
        _ => false,
    }
}

pub(super) fn sleep_with_cancel(delay: Duration, cancel: Option<&CancellationToken>) -> bool {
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

pub(super) fn http_get_string_with_retry(
    url: &str,
    cancel: Option<&CancellationToken>,
) -> CoreResult<String> {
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

pub(super) fn http_get_string(agent: &ureq::Agent, url: &str) -> CoreResult<String> {
    validate_update_url(url)?;
    let resp = agent
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .set("User-Agent", concat!("GitRust/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(map_ureq_error)?;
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
