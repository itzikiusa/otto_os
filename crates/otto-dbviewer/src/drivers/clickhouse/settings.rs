//! The optional ClickHouse settings an HTTP request carries, and the memo
//! that drops them for a profile that refuses them (C-030).

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use otto_core::Result;

use super::Conn;
use crate::tls::TlsFiles;
use crate::types::{self, ResolvedConfig};

impl Conn {
    /// The ClickHouse settings a request carries (all optional; a profile
    /// that refuses them gets none, see [`Self::send`]).
    pub(super) fn with_settings(
        &self,
        mut req: reqwest::RequestBuilder,
        reads: bool,
        server_secs: Option<u64>,
    ) -> reqwest::RequestBuilder {
        if self.map_arrays {
            req = req.query(&[
                ("output_format_json_map_as_array_of_tuples", "1"),
                ("output_format_json_named_tuples_as_objects", "0"),
            ]);
        }
        // Do not depend on server/profile defaults for browser-safe JSON numbers.
        req = req.query(&[
            ("output_format_json_quote_64bit_integers", "1"),
            ("output_format_json_quote_decimals", "1"),
            // NaN / ±inf as strings, not null (JSON has no literal for them).
            ("output_format_json_quote_denormals", "1"),
        ]);
        if let Some(tz) = &self.timezone {
            // ClickHouse 23.4+ honours session_timezone as a request setting.
            req = req.query(&[("session_timezone", tz.as_str())]);
        }
        if let Some(cap) = self.result_row_cap {
            // Server-side row cap: the server stops producing rows at (about —
            // block granularity) `cap` instead of streaming the whole result.
            req = req.query(&[
                ("max_result_rows", cap.to_string().as_str()),
                ("result_overflow_mode", "break"),
            ]);
        }
        if reads {
            // The node running a read cancels it when Otto hangs up, so Stop
            // and the row cap work behind a load balancer whose KILL lands on
            // another replica (C-098).
            req = req.query(&[("cancel_http_readonly_queries_on_client_close", "1")]);
        }
        // `max_execution_time` is a ClickHouse per-query setting (seconds,
        // integer; 0 = unlimited — the guard in `run_tracked` ensures only
        // positive tab timeouts reach here). Every read carries one: a query
        // with no server-side bound kept burning the cluster after the UI had
        // already reported the timeout (retries piled up more).
        if let Some(secs) = server_secs {
            req = req.query(&[("max_execution_time", secs.to_string().as_str())]);
        }
        req
    }
}

/// A profile refused one of Otto's request settings (C-030): `readonly=1`
/// rejects any changed setting (Code 164 "Cannot modify '<x>' setting"), a
/// settings constraint answers Code 452. `readonly` itself is handled by
/// [`Conn::send_checked`].
pub(super) fn is_request_setting_refused(message: &str) -> bool {
    (message.contains("Code: 164.")
        && message.contains("Cannot modify '")
        && !message.contains("Cannot modify 'readonly'"))
        || message.contains("Code: 452.")
}

/// The shared per-cache-key flag of one memo map.
pub(super) fn memo(
    map: &std::sync::Mutex<HashMap<String, Arc<AtomicBool>>>,
    key: &str,
) -> Arc<AtomicBool> {
    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(map.entry(key.to_string()).or_default())
}

/// ClickHouse 23.1+ ships both `output_format_json_map_as_array_of_tuples` and
/// `output_format_json_named_tuples_as_objects`, so once `schema_root` or
/// `test` observes `version()`, we can seed `map_arrays = true` without paying
/// a separate `SELECT count() FROM system.settings` RTT on the first user query.
/// Older or unparseable versions fall back to the live settings probe.
pub(super) fn version_supports_map_arrays(version: &str) -> bool {
    let mut parts = version.trim().split('.');
    let Some(major) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
        return false;
    };
    let Some(minor) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
        return false;
    };
    (major, minor) >= (23, 1)
}

/// Key for the ClickHouse native (`klickhouse`) client cache. Batch runs set
/// `__ch_session` and need a batch-isolated native TCP connection even though
/// `ResolvedConfig::cache_key()` strips `__ch_session*` for HTTP reuse.
pub(super) fn native_session_key(cfg: &crate::types::ResolvedConfig) -> String {
    let base = cfg.cache_key();
    match cfg.param_str("__ch_session") {
        Some(sid) => format!("{base}\0session:{sid}"),
        None => base,
    }
}

/// True when `key` is either the base native key or a batch session sub-key
/// belonging to `cache_key`.
pub(super) fn matches_native_key(key: &str, cache_key: &str) -> bool {
    key == cache_key
        || key
            .strip_prefix(cache_key)
            .is_some_and(|rest| rest.starts_with("\0session:"))
}

/// IPv6 literals need brackets in both HTTP URLs and native socket addresses.
pub(super) fn host_port(host: &str, port: u16) -> String {
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn shared_default_client() -> Result<reqwest::Client> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c.clone());
    }
    let built = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(types::upstream)?;
    Ok(CLIENT.get_or_init(|| built).clone())
}

/// Build a fresh `reqwest::Client` from the resolved config, materializing any
/// inline CA for custom-CA TLS. Never called directly by the driver methods —
/// they go through [`super::ClickhouseDriver::client`] for caching.
pub(super) fn build_client(cfg: &ResolvedConfig) -> Result<reqwest::Client> {
    let uses_default_tls = !cfg.tls.enabled() || (cfg.tls.verify && cfg.tls.ca_cert.is_none());
    if cfg.param_str("__tunnel_host").is_none() && uses_default_tls {
        return shared_default_client();
    }
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(tunnel_host) = cfg.param_str("__tunnel_host") {
        let local = std::net::SocketAddr::from(([127, 0, 0, 1], cfg.port));
        builder = builder.no_proxy().resolve(&tunnel_host, local);
    }
    if cfg.tls.enabled() {
        let files = TlsFiles::materialize(&cfg.tls)?;
        if let Some(ca_path) = files.ca {
            let ca_bytes = std::fs::read(&ca_path).map_err(types::upstream)?;
            let cert = reqwest::Certificate::from_pem(&ca_bytes).map_err(types::upstream)?;
            builder = builder.add_root_certificate(cert);
        }
        if !cfg.tls.verify {
            builder = builder.danger_accept_invalid_certs(true);
        }
    }
    builder.build().map_err(types::upstream)
}

/// Read a tiny ClickHouse HTTP probe response (`SELECT count() ... FORMAT TSV`)
/// with a strict byte cap so a rogue/misconfigured server cannot trigger an
/// unbounded allocation.
pub(super) async fn read_probe_bytes_capped(
    mut resp: reqwest::Response,
    cap: usize,
) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length() {
        if len > cap as u64 {
            return Err(super::response_cap_error());
        }
    }
    let mut buf = Vec::with_capacity(cap.min(64));
    while let Some(chunk) = resp.chunk().await.map_err(super::req_err)? {
        if buf.len().saturating_add(chunk.len()) > cap {
            return Err(super::response_cap_error());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}
