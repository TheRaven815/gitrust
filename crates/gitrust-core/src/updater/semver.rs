//! `SemVer` 2.0.0 parsing and ordering for release update comparisons.

use std::cmp::Ordering;

use crate::error::{CoreError, CoreResult};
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

