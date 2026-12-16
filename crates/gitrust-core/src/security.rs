//! Security & secret redaction utilities.
//!
//! Guarantees that remote URLs, error diagnostics, command summaries, and logs never expose
//! embedded basic-auth passwords, personal access tokens, OAuth bearer tokens, or query-string
//! secrets in the UI or diagnostic output.

use std::borrow::Cow;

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
/// - Embedded URLs (including SCP-style `user:pass@host:org/repo.git`) with credentials or queries
/// - `Authorization: Bearer|Basic|token|...` headers and inline `Bearer`/`Basic` tokens (any case,
///   including quoted values)
/// - GitHub / GitLab / cloud access tokens (`ghp_`, `github_pat_`, `glpat-`, etc.)
/// - Key/value secrets (`password=...`, `password="..."`, `token='...'`) and JSON fields
///   (`"access_token": "..."`, `"client_secret": "..."`, etc.)
pub fn redact_sensitive_text(text: &str) -> String {
    redact_sensitive_text_cow(text).into_owned()
}

/// Zero-allocation fast-path variant of [`redact_sensitive_text`] returning `Cow::Borrowed`
/// whenever the input contains no sensitive patterns.
pub fn redact_sensitive_text_cow(text: &str) -> Cow<'_, str> {
    if text.is_empty() {
        return Cow::Borrowed("");
    }

    let cur = redact_embedded_urls(text);
    let cur = chain_cow(cur, redact_embedded_scp_urls);
    let cur = chain_cow(cur, redact_auth_headers);
    let cur = chain_cow(cur, redact_known_tokens);
    let cur = chain_cow(cur, redact_json_secrets);
    chain_cow(cur, redact_kv_secrets)
}

fn chain_cow<F>(cur: Cow<'_, str>, pass: F) -> Cow<'_, str>
where
    F: FnOnce(&str) -> Cow<'_, str>,
{
    match cur {
        Cow::Borrowed(s) => match pass(s) {
            Cow::Borrowed(_) => Cow::Borrowed(s),
            Cow::Owned(owned) => Cow::Owned(owned),
        },
        Cow::Owned(s) => match pass(&s) {
            Cow::Borrowed(_) => Cow::Owned(s),
            Cow::Owned(owned) => Cow::Owned(owned),
        },
    }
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

fn redact_embedded_urls(input: &str) -> Cow<'_, str> {
    if !input.contains("://") {
        return Cow::Borrowed(input);
    }
    let Some(first_rel) = URL_SCHEMES
        .iter()
        .filter_map(|scheme| find_ascii_case_insensitive(input, scheme))
        .min()
    else {
        return Cow::Borrowed(input);
    };

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    let mut next_match = Some(first_rel);

    while cursor < input.len() {
        let Some(rel_start) = next_match else {
            out.push_str(&input[cursor..]);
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
        next_match = if cursor < input.len() {
            let slice = &input[cursor..];
            URL_SCHEMES
                .iter()
                .filter_map(|scheme| find_ascii_case_insensitive(slice, scheme))
                .min()
        } else {
            None
        };
    }

    Cow::Owned(out)
}

fn redact_embedded_scp_urls(input: &str) -> Cow<'_, str> {
    if !input.contains('@') || !input.contains(':') {
        return Cow::Borrowed(input);
    }

    let mut out: Option<String> = None;
    let mut cursor = 0;

    while cursor < input.len() {
        let slice = &input[cursor..];
        let Some(tok_rel_end) = slice.find(is_scp_token_delimiter) else {
            if let Some(redacted) = maybe_redact_scp_token(slice) {
                let buf = out.get_or_insert_with(|| {
                    let mut s = String::with_capacity(input.len());
                    s.push_str(&input[..cursor]);
                    s
                });
                buf.push_str(&redacted);
            } else if let Some(buf) = out.as_mut() {
                buf.push_str(slice);
            }
            break;
        };
        if tok_rel_end > 0 {
            let token = &slice[..tok_rel_end];
            if let Some(redacted) = maybe_redact_scp_token(token) {
                let buf = out.get_or_insert_with(|| {
                    let mut s = String::with_capacity(input.len());
                    s.push_str(&input[..cursor]);
                    s
                });
                buf.push_str(&redacted);
            } else if let Some(buf) = out.as_mut() {
                buf.push_str(token);
            }
        }
        let delim_ch = slice[tok_rel_end..].chars().next().unwrap_or(' ');
        if let Some(buf) = out.as_mut() {
            buf.push(delim_ch);
        }
        cursor += tok_rel_end + delim_ch.len_utf8();
    }

    match out {
        Some(owned) => Cow::Owned(owned),
        None => Cow::Borrowed(input),
    }
}

fn is_scp_token_delimiter(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '\'' | '"' | '`' | '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';'
        )
}

fn maybe_redact_scp_token(token: &str) -> Option<String> {
    // Trim trailing sentence punctuation (`.`) before inspecting SCP format.
    let mut trimmed_len = token.len();
    while trimmed_len > 0 && token.as_bytes()[trimmed_len - 1] == b'.' {
        trimmed_len -= 1;
    }
    let core = &token[..trimmed_len];
    let suffix = &token[trimmed_len..];

    if !core.contains("://")
        && let Some(at_pos) = core.rfind('@')
    {
        let userinfo = &core[..at_pos];
        let host_and_path = &core[at_pos + 1..];
        if let Some(colon) = host_and_path.find(':') {
            let host = &host_and_path[..colon];
            let path = &host_and_path[colon + 1..];
            let host_valid = !host.is_empty()
                && host.contains('.')
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
            if host_valid
                && !path.is_empty()
                && !userinfo.is_empty()
                && (userinfo.contains(':') || looks_like_secret_token(userinfo))
            {
                let mut redacted = redact_url_secrets(core);
                redacted.push_str(suffix);
                return Some(redacted);
            }
        }
    }

    None
}

/// Consumes a secret value (unquoted or quoted with `'`, `"`, or `` ` ``) from the start of
/// `tail`, appending the redacted representation into `out` and returning the byte count consumed.
fn redact_value_into(tail: &str, out: &mut String, extra_delims: &[char]) -> usize {
    if tail.starts_with("[REDACTED]") {
        out.push_str("[REDACTED]");
        return "[REDACTED]".len();
    }

    let Some(first) = tail.chars().next() else {
        return 0;
    };

    if matches!(first, '"' | '\'' | '`') {
        let quote_byte = first as u8;
        let bytes = tail.as_bytes();
        let mut i = 1;
        let mut escaped = false;
        while i < bytes.len() {
            let b = bytes[i];
            if escaped {
                escaped = false;
                i += 1;
                continue;
            }
            if b == b'\\' {
                escaped = true;
                i += 1;
                continue;
            }
            if b == quote_byte {
                let inner = &tail[1..i];
                out.push(first);
                if !inner.is_empty() {
                    out.push_str("[REDACTED]");
                }
                out.push(first);
                return i + 1;
            }
            if b == b'\r' || b == b'\n' {
                break;
            }
            i += 1;
        }
        // Unclosed quote: redact up to newline/end.
        let inner = &tail[1..i];
        out.push(first);
        if !inner.is_empty() {
            out.push_str("[REDACTED]");
        }
        return i;
    }

    let val_len = tail
        .find(|c: char| {
            c.is_whitespace()
                || matches!(c, '\'' | '"' | '`' | ',' | ';' | ')' | ']' | '}')
                || extra_delims.contains(&c)
        })
        .unwrap_or(tail.len());
    if val_len > 0 {
        out.push_str("[REDACTED]");
    }
    val_len
}

fn is_word_boundary_before(s: &str, idx: usize) -> bool {
    idx == 0 || {
        let prev = s.as_bytes()[idx - 1];
        !(prev.is_ascii_alphanumeric() || prev == b'_')
    }
}

fn count_leading_hspaces(s: &str) -> usize {
    s.bytes().take_while(|b| *b == b' ' || *b == b'\t').count()
}

fn redact_auth_headers(input: &str) -> Cow<'_, str> {
    let after_auth_hdr = redact_authorization_header_values(input);
    chain_cow(after_auth_hdr, redact_inline_auth_schemes)
}

fn redact_authorization_header_values(input: &str) -> Cow<'_, str> {
    const HEADER: &str = "authorization:";
    const SCHEMES: &[&str] = &["bearer", "basic", "token", "oauth", "digest", "apikey"];

    if !input.contains(':') {
        return Cow::Borrowed(input);
    }
    let Some(first_rel) = find_ascii_case_insensitive(input, HEADER) else {
        return Cow::Borrowed(input);
    };

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    let mut next_rel = Some(first_rel);

    while cursor < input.len() {
        let Some(rel) = next_rel else {
            out.push_str(&input[cursor..]);
            break;
        };
        let abs = cursor + rel;
        if !is_word_boundary_before(input, abs) {
            out.push_str(&input[cursor..abs + HEADER.len()]);
            cursor = abs + HEADER.len();
            next_rel = find_ascii_case_insensitive(&input[cursor..], HEADER);
            continue;
        }

        let after_colon = abs + HEADER.len();
        let ws_len = count_leading_hspaces(&input[after_colon..]);
        let val_start = after_colon + ws_len;
        out.push_str(&input[cursor..val_start]);

        let tail = &input[val_start..];
        let mut matched_scheme = None;
        for scheme in SCHEMES {
            if tail.len() > scheme.len()
                && tail.is_char_boundary(scheme.len())
                && tail[..scheme.len()].eq_ignore_ascii_case(scheme)
            {
                let after_scheme = &tail[scheme.len()..];
                let scheme_ws = count_leading_hspaces(after_scheme);
                if scheme_ws > 0 {
                    matched_scheme = Some(scheme.len() + scheme_ws);
                    break;
                }
            }
        }

        if let Some(scheme_prefix_len) = matched_scheme {
            out.push_str(&tail[..scheme_prefix_len]);
            let consumed = redact_value_into(&tail[scheme_prefix_len..], &mut out, &[]);
            cursor = val_start + scheme_prefix_len + consumed;
        } else {
            let consumed = redact_value_into(tail, &mut out, &[]);
            cursor = val_start + consumed;
        }
        next_rel = find_ascii_case_insensitive(&input[cursor..], HEADER);
    }

    Cow::Owned(out)
}

fn redact_inline_auth_schemes(input: &str) -> Cow<'_, str> {
    let mut result = Cow::Borrowed(input);
    for scheme in ["bearer", "basic"] {
        let Some(first_rel) = find_ascii_case_insensitive(&result, scheme) else {
            continue;
        };
        let mut out = String::with_capacity(result.len());
        let mut cursor = 0;
        let mut next_rel = Some(first_rel);
        while cursor < result.len() {
            let Some(rel) = next_rel else {
                out.push_str(&result[cursor..]);
                break;
            };
            let abs = cursor + rel;
            let after_scheme = abs + scheme.len();
            let ws_len = count_leading_hspaces(&result[after_scheme..]);
            if !is_word_boundary_before(&result, abs) || ws_len == 0 {
                out.push_str(&result[cursor..after_scheme]);
                cursor = after_scheme;
                next_rel = find_ascii_case_insensitive(&result[cursor..], scheme);
                continue;
            }
            let val_start = after_scheme + ws_len;
            out.push_str(&result[cursor..val_start]);
            let consumed = redact_value_into(&result[val_start..], &mut out, &[]);
            cursor = val_start + consumed;
            next_rel = find_ascii_case_insensitive(&result[cursor..], scheme);
        }
        result = Cow::Owned(out);
    }
    result
}

fn redact_json_secrets(input: &str) -> Cow<'_, str> {
    const QUOTED_JSON_KEYS: &[&str] = &[
        "\"access_token\"",
        "\"refresh_token\"",
        "\"id_token\"",
        "\"client_secret\"",
        "\"private_key\"",
        "\"password\"",
        "\"passwd\"",
        "\"api_key\"",
        "\"apikey\"",
        "\"secret\"",
        "\"token\"",
        "\"authorization\"",
    ];

    if !input.contains('"') || !input.contains(':') {
        return Cow::Borrowed(input);
    }

    let mut result = Cow::Borrowed(input);
    for quoted_key in QUOTED_JSON_KEYS {
        let Some(first_rel) = find_ascii_case_insensitive(&result, quoted_key) else {
            continue;
        };
        let mut out = String::with_capacity(result.len());
        let mut cursor = 0;
        let mut next_rel = Some(first_rel);
        while cursor < result.len() {
            let Some(rel) = next_rel else {
                out.push_str(&result[cursor..]);
                break;
            };
            let abs = cursor + rel;
            let after_key = abs + quoted_key.len();
            let rest = &result[after_key..];
            let ws1 = rest
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                .count();
            if !rest[ws1..].starts_with(':') {
                out.push_str(&result[cursor..after_key]);
                cursor = after_key;
                next_rel = find_ascii_case_insensitive(&result[cursor..], quoted_key);
                continue;
            }
            let after_colon = &rest[ws1 + 1..];
            let ws2 = after_colon
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                .count();
            let val_start = after_key + ws1 + 1 + ws2;
            out.push_str(&result[cursor..val_start]);
            if result[val_start..].starts_with('"') {
                let consumed = redact_value_into(&result[val_start..], &mut out, &[]);
                cursor = val_start + consumed;
            } else {
                cursor = val_start;
            }
            next_rel = find_ascii_case_insensitive(&result[cursor..], quoted_key);
        }
        result = Cow::Owned(out);
    }
    result
}

fn redact_known_tokens(input: &str) -> Cow<'_, str> {
    let mut result = Cow::Borrowed(input);
    for prefix in TOKEN_PREFIXES {
        let Some(first_rel) = result.find(prefix) else {
            continue;
        };
        let mut out = String::with_capacity(result.len());
        let mut cursor = 0;
        let mut next_rel = Some(first_rel);
        while cursor < result.len() {
            let Some(rel) = next_rel else {
                out.push_str(&result[cursor..]);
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
            next_rel = result[cursor..].find(prefix);
        }
        result = Cow::Owned(out);
    }
    result
}

fn redact_kv_secrets(input: &str) -> Cow<'_, str> {
    const KEYS: &[&str] = &[
        "access_token",
        "refresh_token",
        "id_token",
        "client_secret",
        "private_key",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "secret",
        "token",
    ];

    if !input.contains('=') {
        return Cow::Borrowed(input);
    }

    let mut result = Cow::Borrowed(input);
    for key in KEYS {
        let Some(first_rel) = find_ascii_case_insensitive(&result, key) else {
            continue;
        };
        let mut out = String::with_capacity(result.len());
        let mut cursor = 0;
        let mut next_rel = Some(first_rel);
        while cursor < result.len() {
            let Some(rel) = next_rel else {
                out.push_str(&result[cursor..]);
                break;
            };
            let abs = cursor + rel;
            let after_key = abs + key.len();
            if !is_word_boundary_before(&result, abs) {
                out.push_str(&result[cursor..after_key]);
                cursor = after_key;
                next_rel = find_ascii_case_insensitive(&result[cursor..], key);
                continue;
            }
            let ws1 = count_leading_hspaces(&result[after_key..]);
            let eq_pos = after_key + ws1;
            if !result[eq_pos..].starts_with('=') {
                out.push_str(&result[cursor..after_key]);
                cursor = after_key;
                next_rel = find_ascii_case_insensitive(&result[cursor..], key);
                continue;
            }
            let after_eq = eq_pos + 1;
            let ws2 = count_leading_hspaces(&result[after_eq..]);
            let val_start = after_eq + ws2;
            out.push_str(&result[cursor..val_start]);
            let consumed = redact_value_into(&result[val_start..], &mut out, &['&']);
            cursor = val_start + consumed;
            next_rel = find_ascii_case_insensitive(&result[cursor..], key);
        }
        result = Cow::Owned(out);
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

    #[test]
    fn redacts_quoted_values_json_fields_token_scheme_case_variants_and_scp_urls() {
        // Quoted KV secrets (including escaped quotes)
        let quoted = r#"config password="my\"s3cr3t" token='xyz_secret_1' api_key = `key_999`"#;
        let safe_q = redact_sensitive_text(quoted);
        assert!(!safe_q.contains("s3cr3t"), "leaked password: {safe_q}");
        assert!(!safe_q.contains("xyz_secret_1"), "leaked token: {safe_q}");
        assert!(!safe_q.contains("key_999"), "leaked api_key: {safe_q}");
        assert!(safe_q.contains(r#"password="[REDACTED]""#), "{safe_q}");
        assert!(safe_q.contains("token='[REDACTED]'"), "{safe_q}");
        assert!(safe_q.contains("api_key = `[REDACTED]`"), "{safe_q}");

        // JSON response payload secrets
        let json = r#"{"access_token": "tok_live_abc", "refresh_token":"ref_xyz", "client_secret": "cs_999", "ok": true, "empty": ""}"#;
        let safe_json = redact_sensitive_text(json);
        assert!(!safe_json.contains("tok_live_abc"), "{safe_json}");
        assert!(!safe_json.contains("ref_xyz"), "{safe_json}");
        assert!(!safe_json.contains("cs_999"), "{safe_json}");
        assert!(
            safe_json.contains(r#""access_token": "[REDACTED]""#),
            "{safe_json}"
        );
        assert!(safe_json.contains(r#""ok": true"#), "{safe_json}");

        // Uppercase BEARER / BASIC, quoted Bearer, and GitHub `Authorization: token ...` scheme
        let headers = r#"Header Authorization: token classic_tok_42; BEARER "quoted_bearer_99"; BASIC dXNlcjpwYXNz=="; authorization: TOKEN upper_tok_77"#;
        let safe_hdr = redact_sensitive_text(headers);
        assert!(!safe_hdr.contains("classic_tok_42"), "{safe_hdr}");
        assert!(!safe_hdr.contains("quoted_bearer_99"), "{safe_hdr}");
        assert!(!safe_hdr.contains("dXNlcjpwYXNz"), "{safe_hdr}");
        assert!(!safe_hdr.contains("upper_tok_77"), "{safe_hdr}");
        assert!(
            safe_hdr.contains("Authorization: token [REDACTED]"),
            "{safe_hdr}"
        );
        assert!(safe_hdr.contains(r#"BEARER "[REDACTED]""#), "{safe_hdr}");
        assert!(safe_hdr.contains("BASIC [REDACTED]"), "{safe_hdr}");

        // Free-text SCP URL with embedded password vs benign SSH remote & email
        let scp = "fatal: failed for git:leakpass123@github.com:org/repo.git (contact alice@example.com or git@github.com:org/repo.git)";
        let safe_scp = redact_sensitive_text(scp);
        assert!(!safe_scp.contains("leakpass123"), "{safe_scp}");
        assert!(safe_scp.contains("github.com:org/repo.git"), "{safe_scp}");
        assert!(safe_scp.contains("alice@example.com"), "{safe_scp}");
        assert!(
            safe_scp.contains("git@github.com:org/repo.git"),
            "{safe_scp}"
        );

        // Idempotency check (must never produce `[REDACTED]]`)
        let twice = redact_sensitive_text(&safe_hdr);
        assert_eq!(twice, safe_hdr);
        assert!(!twice.contains("[REDACTED]]"));
    }

    #[test]
    fn redact_sensitive_text_cow_borrows_clean_input_without_allocation() {
        let clean = "feat(ui): update sidebar branch drawer layout on main";
        let result = redact_sensitive_text_cow(clean);
        assert!(
            matches!(result, Cow::Borrowed(_)),
            "clean input should borrow without allocating"
        );
        assert_eq!(result.as_ref(), clean);

        let dirty = "fatal: Bearer super_secret_token_12345";
        let redacted = redact_sensitive_text_cow(dirty);
        assert!(matches!(redacted, Cow::Owned(_)));
        assert!(!redacted.contains("super_secret_token_12345"));
    }
}
