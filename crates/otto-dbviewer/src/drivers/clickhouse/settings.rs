//! The optional ClickHouse settings an HTTP request carries, and the memo
//! that drops them for a profile that refuses them (C-030).

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::Conn;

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
