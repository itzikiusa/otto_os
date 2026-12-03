//! Pure HTTP telemetry helpers: W3C `traceparent` parsing, untimed route
//! classification, long-poll opt-out marks, and memoized route-template
//! normalization.

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock, RwLock,
};

/// Accept only version 00, nonzero trace/span IDs and valid trace flags.
pub fn parent(value: &str) -> Option<(String, String)> {
    let parts: Vec<_> = value.split('-').collect();
    if parts.len() != 4
        || parts[0] != "00"
        || parts[3].len() != 2
        || !parts[3]
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return None;
    }
    let id = |s: &str, n: usize| {
        s.len() == n
            && s.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            && s.bytes().any(|c| c != b'0')
    };
    (id(parts[1], 32) && id(parts[2], 16)).then(|| (parts[1].into(), parts[2].into()))
}

/// Derive the component label from a static route template (never a URL ID).
pub fn route_component(route: &str) -> &str {
    let mut parts = route
        .trim_start_matches("/api/v1/")
        .trim_start_matches('/')
        .split('/');
    let first = parts.next().unwrap_or("server");
    let name = if first == "workspaces" {
        let _workspace_parameter = parts.next();
        parts.next().unwrap_or(first)
    } else {
        first
    };
    match name {
        "sessions" => "agents",
        "runtime-sessions" => "threads",
        "repos" => "git",
        "connections" | "db" => "database",
        "k8s" => "kubernetes",
        "api-client" => "api",
        "" => "server",
        value if value.starts_with('{') => "server",
        value => value,
    }
}

/// Routes whose wall time is not request latency (S9-06): telemetry reads,
/// health probes, long-polls, and WebSocket upgrades.
pub fn untimed_route(route: &str, upgrade_hdr: Option<&str>) -> bool {
    const LONG_POLLS: &[&str] = &[
        "/api/v1/sessions/{id}/wait",
        "/api/v1/runtime-sessions/{id}/peers/{peer}/reply",
    ];
    route.contains("/telemetry/")
        || route.ends_with("/health")
        || route == "/api/v1/ingest/claude"
        || LONG_POLLS.contains(&route)
        || route.contains("/ws/")
        || upgrade_hdr.is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

/// Request extension attached to every timed request so long-poll handlers
/// (e.g. MCP `wait_session`) can discard their span on completion or abort.
#[derive(Clone, Default)]
pub struct UntimedMark(Arc<AtomicBool>);

impl UntimedMark {
    pub fn mark(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn marked(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Whether an `otto.*` tool parks like a LONG_POLLS route.
pub fn long_poll_tool(tool: &str) -> bool {
    matches!(
        tool.strip_prefix("otto.").unwrap_or(tool),
        "wait_session" | "thread_read"
    )
}

/// Whether a JSON-RPC body (one message or a batch) calls a long-poll tool.
pub fn jsonrpc_calls_long_poll(body: &serde_json::Value) -> bool {
    let calls = |m: &serde_json::Value| {
        m.get("method").and_then(|v| v.as_str()) == Some("tools/call")
            && m.pointer("/params/name")
                .and_then(|v| v.as_str())
                .is_some_and(long_poll_tool)
    };
    match body {
        serde_json::Value::Array(batch) => batch.iter().any(calls),
        one => calls(one),
    }
}

/// Memoized `(span_name, component)` for an HTTP `(method, route_template)`
/// pair so the hot middleware path never allocates/lowercases per request.
pub fn http_route_meta(method: &str, route: &str) -> (Arc<str>, Arc<str>) {
    type Entry = (String, Arc<str>, Arc<str>);
    static CACHE: OnceLock<RwLock<HashMap<String, Vec<Entry>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Ok(guard) = cache.read() {
        if let Some(entries) = guard.get(route) {
            if let Some((_, name, comp)) = entries.iter().find(|(m, _, _)| m == method) {
                return (Arc::clone(name), Arc::clone(comp));
            }
        }
    }
    let mut name = format!(
        "http.{}.{}",
        method.to_ascii_lowercase(),
        route
            .trim_start_matches("/api/v1/")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c.to_ascii_lowercase()
                } else {
                    '.'
                }
            })
            .collect::<String>()
    );
    if name.len() > 96 {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        name.hash(&mut hash);
        name.truncate(78);
        name.push_str(&format!(".{:016x}", hash.finish()));
    }
    let name: Arc<str> = Arc::from(name);
    let comp: Arc<str> = Arc::from(route_component(route));
    if let Ok(mut guard) = cache.write() {
        if guard.len() > 2048 {
            guard.clear();
        }
        let entries = guard.entry(route.to_owned()).or_default();
        if !entries.iter().any(|(m, _, _)| m == method) {
            entries.push((method.to_owned(), Arc::clone(&name), Arc::clone(&comp)));
        }
    }
    (name, comp)
}

/// Records one HTTP request span exactly once: on completion with the response
/// status, or on drop (client abort / cancelled future) as `cancelled`.
pub struct RequestSpan<S: crate::SpanSink> {
    pub service: Arc<S>,
    pub span: Option<crate::SpanRecord>,
    pub started: std::time::Instant,
    pub untimed: UntimedMark,
}

impl<S: crate::SpanSink> RequestSpan<S> {
    pub fn finish(&mut self, status: u16) {
        let Some(mut span) = self.span.take() else {
            return;
        };
        if self.untimed.marked() {
            return;
        }
        span.duration_ms = self.started.elapsed().as_secs_f64() * 1000.0;
        span.status = match status {
            499 => "cancelled",
            500..=599 => "error",
            s if s < 500 => "ok",
            _ => "error",
        }
        .into();
        span.attributes
            .insert("http.response.status_code".into(), status.into());
        self.service.record(span);
    }
}

impl<S: crate::SpanSink> Drop for RequestSpan<S> {
    fn drop(&mut self) {
        self.finish(499);
    }
}
