//! SHA-256 hashing, manifest parsing, and constant-time verification for update artifacts.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest as _, Sha256};

use crate::error::{CoreError, CoreResult};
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

pub(super) fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn constant_time_eq_ascii(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.as_bytes().iter().zip(b.as_bytes().iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(super) fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}
