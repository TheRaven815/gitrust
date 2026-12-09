//! Security & secret redaction utilities.
//!
//! Guarantees that remote URLs, error diagnostics, command summaries, and logs never expose
//! embedded basic-auth passwords, personal access tokens, OAuth bearer tokens, or query-string
//! secrets in the UI or diagnostic output.

use std::fmt::Write as _;

/// Supported URL schemes scanned for credentials and query-parameter secrets.
const URL_SCHEMES: &[&str] = &[
    "https://",
    "http://",
    "ssh://",
    "git://",
    "git+https://",
    "git+ssh://",
    "ftps://",
    "ftp://",
];

/// Known secret token prefixes that must always be redacted even outside URLs.
const TOKEN_PREFIXES: &[&str] = &[
    "github_pat_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "AKIA",
];

/// Strips credentials (username/password/token userinfo) and query parameters from a single URL
/// or SCP-style Git remote specification.
///
/// Benign SSH usernames without passwords (such as `git@github.com:org/repo.git` or
/// `ssh://git@github.com/org/repo.git`) are preserved cleanly for readability.
pub fn redact_url_secrets(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    // Scheme-prefixed URL (`https://...`, `ssh://...`, etc.)
    if let Some(scheme_end) = trimmed.find("://") {
        let scheme = &trimmed[..scheme_end];
        let after_scheme = &trimmed[scheme_end + 3..];

        // Split authority from path/query/fragment.
        let path_start = after_scheme
            .find(['/', '?', '#'])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..path_start];
        let rest = &after_scheme[path_start..];

        // Clean authority: strip credentials before the last `@` in authority.
        let clean_authority = if let Some(at_pos) = authority.rfind('@') {
            let userinfo = &authority[..at_pos];
            let host = &authority[at_pos + 1..];
            if is_benign_ssh_user(scheme, userinfo) {
                format!("{userinfo}@{host}")
            } else {
                host.to_string()
            }
        } else {
            authority.to_string()
        };

        // Strip `?query...` completely while keeping optional `#fragment` if safe.
        let clean_rest = strip_query_params(rest);
        return format!("{scheme}://{clean_authority}{clean_rest}");
    }

    // SCP-style SSH remote (`user[:pass]@host:owner/repo.git`)
    if let Some(at_pos) = trimmed.rfind('@') {
        let userinfo = &trimmed[..at_pos];
        let host_and_path = &trimmed[at_pos + 1..];
        if let Some(host_colon) = host_and_path.find(':')
            && !host_and_path[..host_colon].contains('/')
        {
            let clean_host_path = strip_query_params(host_and_path);
            if userinfo.contains(':') || looks_like_secret_token(userinfo) {
                return clean_host_path;
            }
            return format!("{userinfo}@{clean_host_path}");
        }
    }

    // Fallback: strip query params if present on a bare path-like URL
    strip_query_params(trimmed)
}

/// Scans arbitrary text (stderr, command labels, HTTP error payloads, logs) and redacts:
/// - Embedded URLs with userinfo credentials or query parameters
/// - `Authorization: Bearer ...` / `Basic ...` headers
/// - Inline `Bearer <token>` / `Basic <token>` strings
/// - GitHub / GitLab / cloud access tokens (`ghp_`, `github_pat_`, `glpat-`, etc.)
/// - Key/value secrets (`password=...`, `token=...`, `access_token=...`, `client_secret=...`)
pub fn redact_sensitive_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }

    let step1 = redact_embedded_urls(text);
    let step2 = redact_auth_headers(&step1);
    let step3 = redact_known_tokens(&step2);
    redact_kv_secrets(&step3)
}

fn is_benign_ssh_user(scheme: &str, userinfo: &str) -> bool {
    let is_ssh = scheme.eq_ignore_ascii_case("ssh") || scheme.eq_ignore_ascii_case("git+ssh");
    if !is_ssh || userinfo.contains(':') || userinfo.is_empty() {
        return false;
    }
    !looks_like_secret_token(userinfo)
}

fn looks_like_secret_token(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    if lower == "x-access-token"
        || lower == "oauth2"
        || lower == "token"
        || lower == "pat"
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
    {
        return true;
    }
    if TOKEN_PREFIXES.iter().any(|p| s.starts_with(p)) {
        return true;
    }
    // Long opaque strings (>= 24 chars without spaces) are very likely API tokens/hashes.
    s.len() >= 24
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn strip_query_params(rest: &str) -> String {
    let Some(q_pos) = rest.find('?') else {
        return rest.to_string();
    };
    let before_q = &rest[..q_pos];
    let after_q = &rest[q_pos + 1..];
    if let Some(hash_pos) = after_q.find('#') {
        format!("{before_q}{}", &after_q[hash_pos..])
    } else {
        before_q.to_string()
    }
}

fn redact_embedded_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;

    while cursor < input.len() {
        let slice = &input[cursor..];
        let next_match = URL_SCHEMES
            .iter()
            .filter_map(|scheme| find_ascii_case_insensitive(slice, scheme))
            .min();

        let Some(rel_start) = next_match else {
            out.push_str(slice);
            break;
        };

        let abs_start = cursor + rel_start;
        out.push_str(&input[cursor..abs_start]);

        let url_tail = &input[abs_start..];
        let url_len = url_tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '\'' | '"' | '`' | '<' | '>' | ')' | ']' | '}')
            })
            .unwrap_or(url_tail.len());

        // Trim trailing punctuation like `.` or `,` or `;`
        let mut trimmed_len = url_len;
        while trimmed_len > 0 {
            let last = url_tail.as_bytes()[trimmed_len - 1];
            if matches!(last, b'.' | b',' | b';') {
                trimmed_len -= 1;
            } else {
                break;
            }
        }

        let raw_url = &url_tail[..trimmed_len];
        out.push_str(&redact_url_secrets(raw_url));
        cursor = abs_start + trimmed_len;
    }

    out
}

fn redact_auth_headers(input: &str) -> String {
    let mut result = input.to_string();
    for marker in ["Bearer ", "bearer ", "Basic ", "basic "] {
        let mut out = String::with_capacity(result.len());
        let mut cursor = 0;
        while cursor < result.len() {
            let slice = &result[cursor..];
            let Some(rel) = slice.find(marker) else {
                out.push_str(slice);
                break;
            };
            let abs = cursor + rel;
            out.push_str(&result[cursor..abs]);
            out.push_str(marker);

            let val_start = abs + marker.len();
            let tail = &result[val_start..];
            let tok_len = tail
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '\'' | '"' | '`' | ',' | ';' | ')' | ']' | '}')
                })
                .unwrap_or(tail.len());
            if tok_len > 0 {
                out.push_str("[REDACTED]");
                cursor = val_start + tok_len;
            } else {
                cursor = val_start;
            }
        }
        result = out;
    }
    result
}

fn redact_known_tokens(input: &str) -> String {
    let mut result = input.to_string();
    for prefix in TOKEN_PREFIXES {
        let mut out = String::with_capacity(result.len());
        let mut cursor = 0;
        while cursor < result.len() {
            let slice = &result[cursor..];
            let Some(rel) = slice.find(prefix) else {
                out.push_str(slice);
                break;
            };
            let abs = cursor + rel;
            out.push_str(&result[cursor..abs]);

            let tail = &result[abs..];
            let tok_len = tail
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                .unwrap_or(tail.len());
            if tok_len >= prefix.len() + 6 {
                out.push_str("[REDACTED]");
                cursor = abs + tok_len;
            } else {
                out.push_str(prefix);
                cursor = abs + prefix.len();
            }
        }
        result = out;
    }
    result
}

fn redact_kv_secrets(input: &str) -> String {
    const KEYS: &[&str] = &[
        "access_token=",
        "refresh_token=",
        "client_secret=",
        "password=",
        "passwd=",
        "api_key=",
        "apikey=",
        "secret=",
        "token=",
    ];

    let mut result = input.to_string();
    for key in KEYS {
        let mut out = String::with_capacity(result.len());
        let mut cursor = 0;
        while cursor < result.len() {
            let slice = &result[cursor..];
            let Some(rel) = find_ascii_case_insensitive(slice, key) else {
                out.push_str(slice);
                break;
            };
            let abs = cursor + rel;
            // Ensure word boundary before key (start of string or non-alphanumeric)
            let boundary_ok = abs == 0
                || !result.as_bytes()[abs - 1].is_ascii_alphanumeric()
                    && result.as_bytes()[abs - 1] != b'_';
            if !boundary_ok {
                out.push_str(&result[cursor..abs + key.len()]);
                cursor = abs + key.len();
                continue;
            }
            out.push_str(&result[cursor..abs + key.len()]);
            let val_start = abs + key.len();
            let tail = &result[val_start..];
            let val_len = tail
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(c, '&' | ';' | ',' | '\'' | '"' | '`' | ')' | ']' | '}')
                })
                .unwrap_or(tail.len());
            if val_len > 0 {
                let _ = write!(out, "[REDACTED]");
                cursor = val_start + val_len;
            } else {
                cursor = val_start;
            }
        }
        result = out;
    }
    result
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    for i in 0..=(h.len() - n.len()) {
        if h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return Some(i);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_http_credentials_and_query_params() {
        assert_eq!(
            redact_url_secrets("https://alice:supersecret@github.com/org/repo.git"),
            "https://github.com/org/repo.git"
        );
        assert_eq!(
            redact_url_secrets(
                "https://x-access-token:ghp_1234567890abcdef@github.com/org/repo.git?token=abc&sig=xyz"
            ),
            "https://github.com/org/repo.git"
        );
        assert_eq!(
            redact_url_secrets("https://ghp_secretTokenValue123456@github.com/org/repo.git#readme"),
            "https://github.com/org/repo.git#readme"
        );
        assert_eq!(
            redact_url_secrets("http://dev:p@ssw0rd@git.internal:8443/team/app.git?auth=1"),
            "http://git.internal:8443/team/app.git"
        );
    }

    #[test]
    fn preserves_benign_ssh_remotes_but_strips_ssh_passwords() {
        assert_eq!(
            redact_url_secrets("git@github.com:org/repo.git"),
            "git@github.com:org/repo.git"
        );
        assert_eq!(
            redact_url_secrets("ssh://git@github.com/org/repo.git"),
            "ssh://git@github.com/org/repo.git"
        );
        assert_eq!(
            redact_url_secrets("ssh://git:mySecretPass@github.com/org/repo.git"),
            "ssh://github.com/org/repo.git"
        );
        assert_eq!(
            redact_url_secrets("git:leakpass@github.com:org/repo.git"),
            "github.com:org/repo.git"
        );
    }

    #[test]
    fn redacts_tokens_headers_and_urls_in_logs_and_stderr() {
        let stderr = "fatal: repository 'https://dev:s3cr3t!@github.com/org/priv.git?access_token=tok999' not found (Authorization: Bearer ghp_AbCdEfGhIjKlMnOpQrStUvWxYz012345)";
        let safe = redact_sensitive_text(stderr);
        assert!(!safe.contains("s3cr3t"));
        assert!(!safe.contains("tok999"));
        assert!(!safe.contains("ghp_"));
        assert!(safe.contains("https://github.com/org/priv.git"));
        assert!(safe.contains("Bearer [REDACTED]"));
    }

    #[test]
    fn redacts_standalone_kv_and_github_pat_tokens() {
        let msg = "failed with github_pat_11ABCDEFGH_0123456789 and password=my_pw token=xyz123";
        let safe = redact_sensitive_text(msg);
        assert!(!safe.contains("github_pat_"));
        assert!(!safe.contains("my_pw"));
        assert!(!safe.contains("xyz123"));
        assert!(safe.contains("password=[REDACTED]"));
        assert!(safe.contains("token=[REDACTED]"));
    }
}
