//! Container environment secret classification and masking.
//!
//! Single authoritative secret classifier shared across backend responses and
//! the Containers UI (the UI relies on `EnvEntry.secret` / `EnvEntry.masked`).

use crate::types::EnvEntry;

const MASKED_PLACEHOLDER: &str = "••••••••";

/// Zero-alloc ASCII case-insensitive substring check (`needle` must be uppercase ASCII).
#[inline]
fn contains_ascii_upper_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if haystack.len() < needle.len() {
        return false;
    }
    let first = needle[0];
    let rest = &needle[1..];
    let limit = haystack.len() - needle.len();
    for i in 0..=limit {
        if haystack[i].to_ascii_uppercase() == first
            && haystack[i + 1..i + needle.len()]
                .iter()
                .zip(rest)
                .all(|(&h, &n)| h.to_ascii_uppercase() == n)
        {
            return true;
        }
    }
    false
}

#[inline]
fn ends_with_ascii_upper_ci(haystack: &[u8], suffix: &[u8]) -> bool {
    haystack.len() >= suffix.len()
        && haystack[haystack.len() - suffix.len()..]
            .iter()
            .zip(suffix)
            .all(|(&h, &n)| h.to_ascii_uppercase() == n)
}

/// Detect environment variables whose key or value indicates a secret.
pub fn is_secret_env(key: &str, value: &str) -> bool {
    let kb = key.as_bytes();
    const SUBSTRINGS: &[&[u8]] = &[
        b"SECRET",
        b"TOKEN",
        b"PASSWORD",
        b"PASSWD",
        b"PASSPHRASE",
        b"API_KEY",
        b"APIKEY",
        b"PRIVATE_KEY",
        b"ACCESS_KEY",
        b"AUTH",
        b"CREDENTIAL",
        b"CREDS",
        b"DATABASE_URL",
        b"REDIS_URL",
        b"MONGO_URI",
        b"DSN",
        b"CONN_STR",
        b"CONNECTION_STRING",
        b"SIGNING_KEY",
        b"ENCRYPTION_KEY",
        b"MASTER_KEY",
        b"CLIENT_SECRET",
        b"WEBHOOK",
        b"COOKIE",
        b"SESSION_KEY",
        b"JWT",
        b"BEARER",
        b"CERT_KEY",
        b"PRIVATE",
    ];
    if SUBSTRINGS
        .iter()
        .any(|pat| contains_ascii_upper_ci(kb, pat))
    {
        return true;
    }
    if ends_with_ascii_upper_ci(kb, b"_KEY")
        || ends_with_ascii_upper_ci(kb, b"_PWD")
        || ends_with_ascii_upper_ci(kb, b"_PASS")
        || key.eq_ignore_ascii_case("KEY")
        || key.eq_ignore_ascii_case("PWD")
    {
        return true;
    }
    let v = value.trim();
    if v.starts_with("ghp_")
        || v.starts_with("gho_")
        || v.starts_with("github_pat_")
        || v.starts_with("sk-")
        || v.starts_with("xoxb-")
        || v.starts_with("xoxp-")
        || v.starts_with("AKIA")
        || v.starts_with("Bearer ")
        || v.contains("BEGIN PRIVATE KEY")
        || v.contains("BEGIN RSA PRIVATE KEY")
        || value_has_inline_url_credentials(v)
    {
        return true;
    }
    false
}

/// Detect URLs embedding inline `user:pass@host` credentials (e.g.
/// `postgres://u:p@host/db`, `redis://:secret@host:6379`, `https://u:tok@host`).
fn value_has_inline_url_credentials(value: &str) -> bool {
    let Some(scheme_end) = value.find("://") else {
        return false;
    };
    let scheme = &value[..scheme_end];
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    let after_scheme = &value[scheme_end + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if let Some((userinfo, host)) = authority.rsplit_once('@') {
        !host.is_empty() && !userinfo.is_empty() && userinfo.contains(':')
    } else {
        false
    }
}

/// Parse Docker `KEY=VALUE` entries and mask secret values when `!reveal_secrets`.
pub fn parse_env_entries(raw: &[String], reveal_secrets: bool) -> Vec<EnvEntry> {
    parse_env_entries_scoped(raw, reveal_secrets, None)
}

/// Parse Docker `KEY=VALUE` entries, unmasking either all secrets (`reveal_all`)
/// or only a single requested secret key (`reveal_key`).
pub(crate) fn parse_env_entries_scoped(
    raw: &[String],
    reveal_all: bool,
    reveal_key: Option<&str>,
) -> Vec<EnvEntry> {
    let mut entries = Vec::with_capacity(raw.len());
    for line in raw {
        let (key_str, val_str) = line.split_once('=').unwrap_or((line.as_str(), ""));
        let secret = is_secret_env(key_str, val_str);
        let should_reveal = reveal_all || reveal_key.is_some_and(|target| target == key_str);
        let masked = secret && !should_reveal;
        let display = if masked {
            MASKED_PLACEHOLDER.to_string()
        } else {
            val_str.to_string()
        };
        entries.push(EnvEntry {
            key: key_str.to_string(),
            value: display,
            secret,
            masked,
        });
    }
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    entries
}

#[cfg(test)]
mod perf_tests {
    use super::*;

    #[test]
    fn perf_guard_is_secret_env_zero_alloc_ci() {
        assert!(is_secret_env("my_api_token", "val"));
        assert!(is_secret_env("db_pass", "val"));
        assert!(is_secret_env("pwd", "val"));
        assert!(is_secret_env("APP_URL", "postgres://u:p@host/db"));
        assert!(!is_secret_env("RUST_LOG", "info"));
        assert!(!is_secret_env("NODE_ENV", "production"));
        let raw = vec![
            "RUST_LOG=info".to_string(),
            "my_secret_key=supersecret".to_string(),
        ];
        let parsed = parse_env_entries(&raw, false);
        assert_eq!(parsed.len(), 2);
        let sec = parsed.iter().find(|e| e.key == "my_secret_key").unwrap();
        assert!(sec.secret && sec.masked && sec.value == MASKED_PLACEHOLDER);
    }
}
