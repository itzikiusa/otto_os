//! Application timings: route templates only, with W3C parent propagation.
use axum::{
    extract::{MatchedPath, Request, State},
    middleware::Next,
    response::Response,
};
pub use otto_telemetry::context::measure;
use otto_telemetry::http::RequestSpan;
pub use otto_telemetry::http::{jsonrpc_calls_long_poll, long_poll_tool, parent, UntimedMark};
use otto_telemetry::{SpanRecord, TelemetryService};
use std::{sync::Arc, time::Instant};

#[cfg(test)]
fn component(route: &str) -> &str {
    otto_telemetry::route_component(route)
}

fn untimed(route: &str, headers: &axum::http::HeaderMap) -> bool {
    let upgrade = headers
        .get(axum::http::header::UPGRADE)
        .and_then(|v| v.to_str().ok());
    otto_telemetry::http::untimed_route(route, upgrade)
}

fn cached_route_header(route: &str) -> Option<axum::http::HeaderValue> {
    use std::collections::HashMap;
    use std::sync::{OnceLock, RwLock};
    type RouteHdrCache = HashMap<String, Option<axum::http::HeaderValue>>;
    static HDRS: OnceLock<RwLock<RouteHdrCache>> = OnceLock::new();
    let cache = HDRS.get_or_init(Default::default);
    if let Some(hit) = cache.read().ok().and_then(|g| g.get(route).cloned()) {
        return hit;
    }
    let val = route.parse().ok();
    if let Ok(mut g) = cache.write() {
        if g.len() > 2048 {
            g.clear();
        }
        g.insert(route.to_owned(), val.clone());
    }
    val
}

pub async fn middleware(
    State(service): State<Option<Arc<TelemetryService>>>,
    mut req: Request,
    next: Next,
) -> Response {
    let Some(service) = service.as_ref().filter(|s| s.enabled()) else {
        return next.run(req).await;
    };
    let (route, name, comp, route_hdr) = {
        let Some(matched) = req.extensions().get::<MatchedPath>() else {
            return next.run(req).await;
        };
        let r = matched.as_str();
        if untimed(r, req.headers()) {
            return next.run(req).await;
        }
        let (n, c) = otto_telemetry::http_route_meta(req.method().as_str(), r);
        (r.to_owned(), n, c, cached_route_header(r))
    };
    let mut span = if let Some((trace, parent)) = req
        .headers()
        .get("traceparent")
        .and_then(|v| v.to_str().ok())
        .and_then(parent)
    {
        SpanRecord::child(name.as_ref(), comp.as_ref(), trace, parent)
    } else {
        SpanRecord::new(name.as_ref(), comp.as_ref(), 0.0)
    };
    span.kind = "server".into();
    span.attributes
        .insert("http.request.method".into(), req.method().as_str().into());
    span.attributes.insert("http.route".into(), route.into());
    let traceparent = format!("00-{}-{}-01", span.trace_id, span.span_id);
    let (trace_id, span_id, span_component) = (
        span.trace_id.clone(),
        span.span_id.clone(),
        span.component.clone(),
    );
    let untimed = UntimedMark::default();
    req.extensions_mut().insert(untimed.clone());
    let mut guard = RequestSpan {
        service: Arc::clone(service),
        span: Some(span),
        started: Instant::now(),
        untimed,
    };
    let sink: Arc<dyn otto_telemetry::SpanSink> = service.clone();
    let mut response =
        otto_telemetry::context::scope_with(sink, trace_id, span_id, span_component, next.run(req))
            .await;
    guard.finish(response.status().as_u16());
    if let Ok(value) = traceparent.parse() {
        response.headers_mut().insert("traceparent", value);
    }
    if let Some(value) = route_hdr {
        response.headers_mut().insert(ROUTE_HEADER, value);
    }
    response
}

/// Response header carrying the matched route TEMPLATE (`/api/v1/repos/{id}/fetch`).
pub const ROUTE_HEADER: &str = "x-otto-route";

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_rejects_zero_ids_extra_data_and_versions() {
        let good = "00-1234567890abcdef1234567890abcdef-1234567890abcdef-01";
        assert!(parent(good).is_some());
        assert!(parent(&good.replace("00-", "01-")).is_none());
        assert!(parent(&format!("{good}-extra")).is_none());
        assert!(parent("00-00000000000000000000000000000000-1234567890abcdef-01").is_none());
    }
    #[tokio::test]
    async fn aborted_request_is_recorded_as_cancelled() {
        let temp = tempfile::tempdir().unwrap();
        let usage = otto_usage::UsageEngine::start(
            otto_usage::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            temp.path().join("usage"),
        )
        .await;
        let service =
            TelemetryService::start(usage.clone(), temp.path().to_path_buf(), Default::default())
                .await;
        service.enable_ingestion_for_tests();
        {
            let _guard = RequestSpan {
                service: Arc::clone(&service),
                span: Some(SpanRecord::new("http.get.repos", "git", 0.0)),
                started: Instant::now(),
                untimed: UntimedMark::default(),
            };
            // Dropped without finish(): the client went away mid-request.
        }
        let mut done = RequestSpan {
            service: Arc::clone(&service),
            span: Some(SpanRecord::new("http.get.repos", "git", 0.0)),
            started: Instant::now(),
            untimed: UntimedMark::default(),
        };
        done.finish(200);
        drop(done);
        let mut not_found = RequestSpan {
            service: Arc::clone(&service),
            span: Some(SpanRecord::new("http.get.repos", "git", 0.0)),
            started: Instant::now(),
            untimed: UntimedMark::default(),
        };
        not_found.finish(404);
        let mut failed = RequestSpan {
            service: Arc::clone(&service),
            span: Some(SpanRecord::new("http.get.repos", "git", 0.0)),
            started: Instant::now(),
            untimed: UntimedMark::default(),
        };
        failed.finish(500);
        // S9-304: a marked long-poll (MCP `wait_session`) records nothing,
        // whether it completes or the client gives up mid-wait.
        for completes in [true, false] {
            let untimed = UntimedMark::default();
            let mut wait = RequestSpan {
                service: Arc::clone(&service),
                span: Some(SpanRecord::new(
                    "http.post.mcp.otto-tools.invoke",
                    "mcp",
                    0.0,
                )),
                started: Instant::now(),
                untimed: untimed.clone(),
            };
            untimed.mark();
            if completes {
                wait.finish(200);
            }
        }
        let statuses: Vec<_> = service
            .queued_spans_for_tests()
            .into_iter()
            .map(|s| (s.status, s.attributes["http.response.status_code"].clone()))
            .collect();
        assert_eq!(
            statuses,
            [
                ("cancelled".to_string(), serde_json::json!(499)),
                ("ok".to_string(), serde_json::json!(200)),
                ("ok".to_string(), serde_json::json!(404)),
                ("error".to_string(), serde_json::json!(500)),
            ],
            "abort, 2xx/4xx and 5xx follow OTel server conventions"
        );
        service.shutdown().await;
        usage.shutdown().await;
    }
    #[test]
    fn long_polls_and_upgrades_are_not_timed() {
        let none = axum::http::HeaderMap::new();
        assert!(untimed("/api/v1/sessions/{id}/wait", &none));
        assert!(untimed(
            "/api/v1/runtime-sessions/{id}/peers/{peer}/reply",
            &none
        ));
        assert!(untimed("/api/v1/ws/events", &none));
        assert!(untimed("/api/v1/telemetry/overview", &none));
        assert!(untimed("/api/v1/ingest/claude", &none));
        assert!(untimed("/health", &none));
        let mut upgrade = axum::http::HeaderMap::new();
        upgrade.insert(axum::http::header::UPGRADE, "websocket".parse().unwrap());
        assert!(untimed("/api/v1/rooms/{id}", &upgrade));
        assert!(!untimed("/api/v1/sessions/{id}", &none));
        assert!(!untimed("/api/v1/repos/{id}/fetch", &none));
        // S9-304: the MCP tool that self-calls the long-poll route.
        assert!(long_poll_tool("otto.wait_session") && long_poll_tool("wait_session"));
        assert!(long_poll_tool("otto.thread_read") && long_poll_tool("thread_read"));
        assert!(!long_poll_tool("otto.get_session"));
        let call = |name: &str| {
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":{}}})
        };
        assert!(jsonrpc_calls_long_poll(&call("otto.wait_session")));
        assert!(jsonrpc_calls_long_poll(&serde_json::json!([
            call("otto.list_sessions"),
            call("otto.wait_session")
        ])));
        assert!(!jsonrpc_calls_long_poll(&call("otto.list_sessions")));
        assert!(!jsonrpc_calls_long_poll(
            &serde_json::json!({"method":"tools/list","params":{"name":"otto.wait_session"}})
        ));
    }
    #[test]
    fn workspace_routes_keep_the_feature_component() {
        assert_eq!(
            component("/api/v1/workspaces/{wid}/vault/notes/{id}"),
            "vault"
        );
        assert_eq!(component("/api/v1/workspaces/{wid}/sessions"), "agents");
        assert_eq!(
            component("/api/v1/workspaces/{wid}/runtime-sessions"),
            "threads"
        );
        assert_eq!(component("/api/v1/runtime-sessions/{id}/events"), "threads");
        assert_eq!(component("/api/v1/ide/projects"), "ide");
        assert_eq!(component("/api/v1/repos/{rid}/status"), "git");
        assert_eq!(component("/api/v1/workspaces"), "workspaces");
        assert_eq!(component("/api/v1/{unknown}"), "server");
    }
}
