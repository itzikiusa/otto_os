//! SSRF-hardened outbound HTTP helpers backed by `otto-netguard`.
//!
//! Remote providers default to `otto_netguard::guarded_client_builder()` (blocks
//! loopback, RFC1918, CGNAT, link-local, cloud metadata). Local GPU / Kokoro
//! servers require explicit Admin opt-in (`allow_local_network = true`), which
//! uses `otto_netguard::allow_local_client_builder()` (always blocking cloud
//! metadata `169.254.169.254` and Otto's own listener port). Credentials over
//! non-loopback plain HTTP are always refused (`require_tls_or_loopback`).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use otto_core::{Error, Result};

/// Bounded LRU cache of SSRF-guarded HTTP clients keyed by `(allow_local_network, timeout_ms)`.
/// Reusing `reqwest::Client` avoids rebuilding TLS root stores and dropping
/// keep-alive connection pools on every 3D / TTS provider request.
const CLIENT_CACHE_MAX: usize = 16;

#[derive(Default)]
struct HttpClientPool {
    tick: u64,
    entries: HashMap<(bool, u128), (u64, reqwest::Client)>,
}

impl HttpClientPool {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn get(&mut self, key: &(bool, u128)) -> Option<reqwest::Client> {
        let tick = self.next_tick();
        if let Some((used, c)) = self.entries.get_mut(key) {
            *used = tick;
            Some(c.clone())
        } else {
            None
        }
    }

    fn insert(&mut self, key: (bool, u128), client: reqwest::Client) -> reqwest::Client {
        let tick = self.next_tick();
        if let Some((used, existing)) = self.entries.get_mut(&key) {
            *used = tick;
            return existing.clone();
        }
        if self.entries.len() >= CLIENT_CACHE_MAX {
            if let Some(lru) = self
                .entries
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(k, _)| *k)
            {
                self.entries.remove(&lru);
            }
        }
        self.entries.insert(key, (tick, client.clone()));
        client
    }
}

static HTTP_CLIENT_CACHE: OnceLock<Mutex<HttpClientPool>> = OnceLock::new();

/// Validate a configured provider endpoint URL before saving or calling it.
pub fn validate_endpoint_url(
    raw: &str,
    has_credentials: bool,
    allow_local_network: bool,
) -> Result<reqwest::Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::Invalid("endpoint_url cannot be empty".into()));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| Error::Invalid(format!("invalid endpoint_url: {e}")))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(Error::Invalid(format!(
                "endpoint_url scheme '{other}' is not allowed (use http or https)"
            )));
        }
    }
    if has_credentials {
        otto_netguard::require_tls_or_loopback(trimmed).map_err(Error::Invalid)?;
    }
    let guard = otto_netguard::Guard::for_fetch(false, allow_local_network);
    if !guard.hop_allowed(&parsed) {
        return Err(Error::Invalid(format!(
            "endpoint_url '{}' is blocked by SSRF policy (enable allow_local_network for LAN/localhost servers)",
            parsed.as_str()
        )));
    }
    Ok(parsed)
}

/// Return a cached SSRF-guarded `reqwest::Client` respecting `allow_local_network`
/// and `timeout`.
pub fn build_http_client(allow_local_network: bool, timeout: Duration) -> Result<reqwest::Client> {
    let key = (allow_local_network, timeout.as_millis());
    let cache = HTTP_CLIENT_CACHE.get_or_init(|| Mutex::new(HttpClientPool::default()));
    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = guard.get(&key) {
            return Ok(c);
        }
    }
    let builder = if allow_local_network {
        otto_netguard::allow_local_client_builder()
    } else {
        otto_netguard::guarded_client_builder()
    };
    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        let Some(prev) = attempt.previous().last() else {
            return attempt.error("missing redirect origin");
        };
        let next = attempt.url();
        let downgrade = prev.scheme() == "https" && next.scheme() != "https";
        let same_origin = prev.scheme() == next.scheme()
            && prev.host_str() == next.host_str()
            && prev.port_or_known_default() == next.port_or_known_default();
        if downgrade || !same_origin {
            return attempt.error("cross-origin or scheme-downgrade redirect blocked");
        }
        attempt.follow()
    });
    let client = builder
        .redirect(redirect)
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(15))
        .user_agent("Otto-Media/1.0")
        .build()
        .map_err(|e| Error::Internal(format!("build guarded HTTP client: {e}")))?;
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    Ok(guard.insert(key, client))
}

/// Read an HTTP response body up to `max_bytes`, aborting early if exceeded.
pub async fn read_bounded_bytes(resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(Error::PayloadTooLarge(format!(
                "upstream response ({len} bytes) exceeds the {max_bytes}-byte limit"
            )));
        }
    }
    let prealloc = resp
        .content_length()
        .map(|n| n.min(max_bytes as u64).min(4 * 1024 * 1024) as usize)
        .unwrap_or(0);
    let mut out = Vec::with_capacity(prealloc);
    let mut resp = resp;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| Error::Upstream(format!("reading upstream body: {e}")))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(Error::PayloadTooLarge(format!(
                "upstream response exceeded the {max_bytes}-byte limit"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Attach an optional API key to a request builder using the configured header
/// (defaulting to `Authorization: Bearer <key>`).
pub fn apply_auth_header(
    mut req: reqwest::RequestBuilder,
    api_key: Option<&str>,
    auth_header: Option<&str>,
) -> reqwest::RequestBuilder {
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        let header = auth_header
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .unwrap_or("Authorization");
        if header.eq_ignore_ascii_case("authorization") {
            let val = if key
                .as_bytes()
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"bearer "))
            {
                key.to_string()
            } else {
                format!("Bearer {key}")
            };
            req = req.header("Authorization", val);
        } else {
            req = req.header(header, key);
        }
    }
    req
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_metadata_and_private_unless_opted_in() {
        assert!(
            validate_endpoint_url("http://169.254.169.254/latest/meta-data/", false, false)
                .is_err()
        );
        assert!(
            validate_endpoint_url("http://169.254.169.254/latest/meta-data/", false, true).is_err()
        );
        assert!(validate_endpoint_url("http://127.0.0.1:8080/generate", false, false).is_err());
        assert!(validate_endpoint_url("http://127.0.0.1:8080/generate", false, true).is_ok());
        assert!(validate_endpoint_url("http://127.0.0.1:8080/generate", true, true).is_ok());
        // Credentials over non-loopback plain HTTP are always rejected.
        assert!(validate_endpoint_url("http://192.168.1.50:8080/generate", true, true).is_err());
        assert!(validate_endpoint_url("https://api.example.com/v1/3d", true, false).is_ok());
        assert!(validate_endpoint_url("file:///etc/passwd", false, true).is_err());
    }

    #[test]
    fn http_client_pool_lru_evicts_only_oldest_entry() {
        let mut pool = HttpClientPool::default();
        let template = reqwest::Client::new();
        for i in 0..CLIENT_CACHE_MAX {
            pool.insert((false, i as u128), template.clone());
        }
        // Touch key 0 so key 1 becomes the LRU entry.
        assert!(pool.get(&(false, 0)).is_some());
        pool.insert((false, 999), template);
        assert_eq!(pool.entries.len(), CLIENT_CACHE_MAX);
        assert!(
            !pool.entries.contains_key(&(false, 1)),
            "key 1 should be evicted"
        );
        assert!(
            pool.entries.contains_key(&(false, 0)),
            "touched key 0 stays warm"
        );
        assert!(pool.entries.contains_key(&(false, 999)), "new key inserted");
    }
}
