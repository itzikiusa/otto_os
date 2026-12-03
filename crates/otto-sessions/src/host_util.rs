//! Pure host/authority parsing and allowlist predicates shared with the
//! daemon's DNS-rebinding `host_guard` middleware.

use std::borrow::Cow;

pub fn parse_host_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|h| h.trim().trim_end_matches('.').to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect()
}

/// Zero-alloc fast path for already-lowercase hosts (`127.0.0.1:7700`, `localhost:5173`).
pub fn host_cow(authority: &str) -> Cow<'_, str> {
    let a = authority.trim();
    let host = if a.starts_with('[') {
        a.find(']').map_or(a, |end| &a[..=end])
    } else {
        a.rsplit_once(':')
            .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
            .map_or(a, |(h, _)| h)
    }
    .trim_end_matches('.');
    if host.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(host.to_ascii_lowercase())
    } else {
        Cow::Borrowed(host)
    }
}

pub fn host_of(authority: &str) -> String {
    host_cow(authority).into_owned()
}

pub fn is_ip_literal(host: &str) -> bool {
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return inner.parse::<std::net::Ipv6Addr>().is_ok();
    }
    host.parse::<std::net::Ipv4Addr>().is_ok()
}

pub fn is_loopback_name(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "[::1]"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Whether a `*.ts.net` name is trusted: any, unless `extra` pins specific ones.
pub fn tailscale_name_allowed(host: &str, extra: &[String]) -> bool {
    if !host.ends_with(".ts.net") {
        return false;
    }
    let pinned: Vec<&String> = extra.iter().filter(|h| h.ends_with(".ts.net")).collect();
    pinned.is_empty() || pinned.iter().any(|p| p.as_str() == host)
}

/// Pure verdict for a (port-stripped, lower-cased) host, given the trusted `.local` names.
pub fn host_allowed_in(host: &str, extra: &[String], own_local: &[String]) -> bool {
    is_ip_literal(host)
        || is_loopback_name(host)
        || own_local.iter().any(|h| h == host)
        || tailscale_name_allowed(host, extra)
        || extra.iter().any(|h| h == host)
}

/// Which forwarded-client header (if any) the host guard trusts on a loopback
/// request that named a non-loopback DNS host (S8-301 / S8-309).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientIpTrust {
    Default,
    Off,
    Header(String),
}

impl ClientIpTrust {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(|v| v.trim().to_ascii_lowercase()) {
            None => Self::Default,
            Some(v) if v.is_empty() || v == "none" || v == "off" => Self::Off,
            Some(v) => match axum::http::HeaderName::from_bytes(v.as_bytes()) {
                Ok(_) => Self::Header(v),
                Err(_) => Self::Off,
            },
        }
    }

    pub fn header_for(&self, host: &str, share_host: Option<&str>) -> Option<&str> {
        match self {
            Self::Off => None,
            Self::Header(h) => Some(h.as_str()),
            Self::Default => (share_host == Some(host) && !host.ends_with(".ts.net"))
                .then_some("cf-connecting-ip"),
        }
    }
}

/// Zero-alloc ASCII case-insensitive substring check (`needle_lower` must be ASCII lowercase).
pub fn contains_ascii_icase(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let Some(&first) = needle_lower.first() else {
        return true;
    };
    if needle_lower.len() > haystack.len() {
        return false;
    }
    let upper = first.to_ascii_uppercase();
    haystack
        .windows(needle_lower.len())
        .any(|w| (w[0] == first || w[0] == upper) && w.eq_ignore_ascii_case(needle_lower))
}

/// Weak ETag validator derived from file size + mtime nanoseconds.
pub fn file_etag(meta: &std::fs::Metadata) -> String {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!("W/\"{:x}-{:x}\"", meta.len(), mtime)
}

/// True when `If-None-Match` carries a tag matching `tag`.
pub fn etag_matches(headers: &axum::http::HeaderMap, tag: &str) -> bool {
    headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == tag))
}
