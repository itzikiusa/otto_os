//! The outward "Otto as an MCP server" — **Streamable HTTP transport** engine.
//!
//! This is the piece that makes Otto's `otto.*` tools reachable **over HTTP, not
//! only locally**: an external MCP client (Claude Code, Cursor, mcp-remote, …)
//! points directly at `POST {base}/api/v1/mcp/http` with an
//! `Authorization: Bearer <mcp-token>` header
//! and speaks newline-free JSON-RPC 2.0 (one request/response per HTTP round
//! trip — the MCP "Streamable HTTP" transport). No local `ottod mcp-server`
//! subprocess is required; over the loopback listener this works for same-machine
//! clients, and over the opt-in TLS `network_listener` it works for remote ones.
//!
//! Authentication and authorization are the daemon's normal chokepoints: the
//! bearer token is resolved by `auth_middleware` into an [`AuthContext`], the
//! `feature_guard` confines a `kind='mcp'` token to exactly this route (+ the
//! legacy invoke/status routes), and the **per-token `McpScope`** carried on
//! that context decides which tools `tools/list` shows and `tools/call` runs —
//! so different tokens (and different users) get different accesses through the
//! one transport. Every `tools/call` funnels through [`OutwardTools::call`] —
//! in `otto-server` that is `mcp_outward::governed_invoke`, the same governed
//! choke point the stdio bridge uses, so enable/approval/audit are identical on
//! both paths. This module owns only the protocol framing.

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use otto_core::auth::AuthContext;
use otto_core::Error;
use serde_json::{json, Value};

use crate::client_verify::{
    derive_client_instance_id, ClientIdentity, ClientProbeOutcome, ClientTransport,
    ClientVerificationTracker,
};
use crate::outward::{tool_category, tool_is_dangerous};

/// What the JSON-RPC transport needs from the server: the caller's visible
/// tool list and the governed call. Implemented by `otto-server` over its
/// `ServerCtx`.
#[async_trait]
pub trait OutwardTools: Send + Sync {
    /// `tools/list` — the `otto.*` specs this caller's token may see.
    async fn list(&self, auth: &AuthContext) -> Vec<Value>;
    /// `tools/call` — the governed envelope (`{decision, executed, content, …}`).
    async fn call(&self, auth: &AuthContext, tool: &str, args: &Value) -> Result<Value, Error>;
}

/// The protocol version we advertise when a client does not request one (or
/// requests one we do not support); a supported requested `protocolVersion`
/// is echoed (see [`negotiate_protocol_version`]).
const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";

/// `GET /api/v1/mcp/http` — we do not offer a standalone server→client SSE
/// stream (every response rides its request's POST), so per the MCP spec we
/// answer `405 Method Not Allowed`. Returning a clean 405 (rather than a 403)
/// keeps well-behaved Streamable-HTTP clients from treating the endpoint as
/// broken when they probe for an event stream.
pub fn get_response() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(json!({
            "jsonrpc": "2.0",
            "error": { "code": -32000, "message": "this MCP server does not offer a standalone SSE stream; POST JSON-RPC requests instead" },
            "id": Value::Null
        })),
    )
        .into_response()
}

/// `POST /api/v1/mcp/http` — handle one JSON-RPC message (or a batch). The caller
/// is already authenticated (`auth_middleware`) and confined (`feature_guard`);
/// the [`AuthContext`] carries the per-token scope used for `tools/list` and
/// `tools/call`. `server_version` is reported as `serverInfo.version`.
pub async fn post_response<T: OutwardTools + ?Sized>(
    tools: &T,
    auth: &AuthContext,
    body: &Value,
    server_version: &str,
) -> Response {
    post_response_tracked(tools, auth, body, server_version, None, None).await
}

/// [`post_response`] with optional per-client post-upgrade verification
/// tracking (OT-24.01). When `tracker` is provided, every `initialize`,
/// `tools/list`, `ping`, and read-only `tools/call` updates that client's
/// independent verification status against the active daemon generation.
pub async fn post_response_tracked<T: OutwardTools + ?Sized>(
    tools: &T,
    auth: &AuthContext,
    body: &Value,
    server_version: &str,
    tracker: Option<&ClientVerificationTracker>,
    client_hint: Option<&ClientIdentity>,
) -> Response {
    // A JSON-RPC batch is an array of messages; a single message is an object.
    if let Some(arr) = body.as_array() {
        // An empty batch is itself an invalid request (one error, not 202).
        if arr.is_empty() {
            return Json(rpc_err(None, -32600, "invalid request: empty batch")).into_response();
        }
        let mut out = Vec::new();
        for msg in arr {
            if let Some(resp) =
                handle_one(tools, auth, msg, server_version, tracker, client_hint).await
            {
                out.push(resp);
            }
        }
        // A batch of pure notifications yields no responses → 202 Accepted.
        if out.is_empty() {
            return StatusCode::ACCEPTED.into_response();
        }
        return Json(Value::Array(out)).into_response();
    }
    match handle_one(tools, auth, body, server_version, tracker, client_hint).await {
        Some(resp) => Json(resp).into_response(),
        // A notification (no `id`) gets no body — 202 Accepted per the transport.
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Actively probe an outward MCP client path using `initialize`, `tools/list`,
/// and a harmless `ping` (never mutating) over [`OutwardTools`], returning a
/// [`ClientProbeOutcome`] suitable for [`ClientVerificationTracker::apply_probe_outcome`].
pub async fn probe_outward_client<T: OutwardTools + ?Sized>(
    tools: &T,
    auth: &AuthContext,
    server_version: &str,
) -> ClientProbeOutcome {
    let start = std::time::Instant::now();
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": DEFAULT_PROTOCOL_VERSION }
    });
    let Some(init_resp) = handle_one(tools, auth, &init_req, server_version, None, None).await
    else {
        return ClientProbeOutcome::failed("initialize returned no response");
    };
    let Some(proto) = init_resp
        .pointer("/result/protocolVersion")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return ClientProbeOutcome::failed("initialize response missing protocolVersion");
    };
    let list_req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    let list_resp = handle_one(tools, auth, &list_req, server_version, None, None).await;
    let catalog_count = list_resp
        .as_ref()
        .and_then(|r| r.pointer("/result/tools"))
        .and_then(Value::as_array)
        .map(|a| a.len());
    let ping_req = json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" });
    let ping_ok = handle_one(tools, auth, &ping_req, server_version, None, None)
        .await
        .is_some_and(|r| r.get("result").is_some() && r.get("error").is_none());
    let elapsed = start.elapsed().as_millis() as u64;
    ClientProbeOutcome {
        handshake_ok: true,
        protocol_version: Some(proto),
        catalog_ok: catalog_count.is_some(),
        catalog_tool_count: catalog_count,
        read_ok: ping_ok,
        read_tool_name: ping_ok.then(|| "ping".to_string()),
        latency_ms: Some(elapsed),
        error: None,
    }
}

/// The answer to a body that is not JSON at all: a JSON-RPC parse error
/// (`-32700`, id null) with HTTP 400.
pub fn parse_error_response(detail: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(rpc_err(None, -32700, format!("parse error: {detail}"))),
    )
        .into_response()
}

/// Handle a single JSON-RPC message. Returns `Some(response)` for a request and
/// `None` for a notification (no `id`).
async fn handle_one<T: OutwardTools + ?Sized>(
    tools: &T,
    auth: &AuthContext,
    msg: &Value,
    server_version: &str,
    tracker: Option<&ClientVerificationTracker>,
    client_hint: Option<&ClientIdentity>,
) -> Option<Value> {
    // Not a JSON-RPC object at all (`5`, `"x"`, a nested array): an invalid
    // request answered with id null — it used to read as a notification and
    // vanish silently.
    let Some(obj) = msg.as_object() else {
        return Some(rpc_err(
            None,
            -32600,
            "invalid request: not a JSON-RPC object",
        ));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // A request without a method is invalid (not "method not found");
        // an id-less object without one is nothing we answer.
        return id.map(|id| rpc_err(Some(id), -32600, "invalid request: missing method"));
    };
    let is_notification = id.is_none();
    // A notification (no `id`) is never answered — and never EXECUTED: a
    // notification-form `tools/call` must not run a (possibly mutating) tool
    // whose result nobody can receive.
    if is_notification {
        return None;
    }
    match method {
        "initialize" => {
            let requested = negotiate_protocol_version(
                msg.get("params")
                    .and_then(|p| p.get("protocolVersion"))
                    .and_then(Value::as_str),
            );
            if let Some(t) = tracker {
                let identity = match client_hint {
                    Some(h) => h.clone(),
                    None => {
                        let name = msg
                            .pointer("/params/clientInfo/name")
                            .and_then(Value::as_str)
                            .unwrap_or("mcp-client")
                            .to_string();
                        let version = msg
                            .pointer("/params/clientInfo/version")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        let transport = if auth.mcp_internal {
                            ClientTransport::LocalStdio
                        } else {
                            ClientTransport::DirectHttp
                        };
                        let instance_id = msg
                            .pointer("/params/clientInfo/instanceId")
                            .and_then(Value::as_str)
                            .or(auth.managed_session_id.as_deref())
                            .or(auth.mcp_session_id.as_deref())
                            .or(auth.device_id.as_deref());
                        ClientIdentity {
                            client_id: derive_client_instance_id(
                                &name,
                                transport,
                                None,
                                instance_id,
                            ),
                            client_name: name,
                            client_version: version,
                            transport,
                            peer_label: None,
                        }
                    }
                };
                t.record_handshake(identity, &requested);
            }
            Some(rpc_ok(
                id,
                json!({
                    "protocolVersion": requested,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "otto", "version": server_version }
                }),
            ))
        }
        "notifications/initialized" | "initialized" => None,
        "ping" => {
            if let (Some(t), Some(hint)) = (tracker, client_hint) {
                t.record_harmless_read(&hint.client_id, "ping");
            }
            Some(rpc_ok(id, json!({})))
        }
        "tools/list" => {
            let list = tools.list(auth).await;
            if let (Some(t), Some(hint)) = (tracker, client_hint) {
                t.record_catalog_read(&hint.client_id, list.len());
            }
            Some(rpc_ok(id, json!({ "tools": list })))
        }
        "tools/call" => {
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            let Some(name) = params
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty())
                .map(str::to_string)
            else {
                // Not a governed call of tool "" (an audited denial): the
                // request itself is malformed.
                return Some(rpc_err(id, -32602, "invalid params: missing tool name"));
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            // Route through the SAME governed choke point as the stdio bridge:
            // per-token scope → global enable → approval → execute → audit.
            let result = match tools.call(auth, &name, &args).await {
                Ok(envelope) => {
                    let is_error = envelope.get("decision").and_then(Value::as_str)
                        == Some("denied")
                        || envelope.get("decision").and_then(Value::as_str) == Some("error")
                        || envelope
                            .get("is_error")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    if let (Some(t), Some(hint)) = (tracker, client_hint) {
                        if !is_error && verified_read(&name, &envelope) {
                            t.record_harmless_read(&hint.client_id, &name);
                        }
                    }
                    tool_result(&envelope, is_error)
                }
                Err(e) => tool_result(&json!({ "error": e.to_string() }), true),
            };
            Some(rpc_ok(id, result))
        }
        _ => Some(rpc_err(id, -32601, format!("method not found: {method}"))),
    }
}

/// Pending approvals and previews can return successful JSON-RPC responses
/// without executing anything. Only count known read operations. Code Mode's
/// execution wrapper can contain writes, regardless of the outer decision.
fn verified_read(name: &str, envelope: &Value) -> bool {
    let bare = name.strip_prefix("otto.").unwrap_or(name);
    envelope["executed"] == true
        && matches!(
            envelope["decision"].as_str(),
            Some("allowed" | "approved" | "auto_approved")
        )
        && (name == crate::code_mode::SEARCH
            || (tool_category(bare).is_some() && !tool_is_dangerous(bare)))
}

/// MCP protocol revisions this server speaks, newest first.
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The `initialize` answer's `protocolVersion`: the client's request when this
/// server supports it, else the server's default (never an unknown future
/// revision echoed back). Pure — unit-tested.
pub fn negotiate_protocol_version(requested: Option<&str>) -> String {
    requested
        .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
        .unwrap_or(DEFAULT_PROTOCOL_VERSION)
        .to_string()
}

/// Wrap a governed envelope as an MCP tool result (text content + isError).
fn tool_result(value: &Value, is_error: bool) -> Value {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    json!({ "content": [ { "type": "text", "text": text } ], "isError": is_error })
}

fn rpc_ok(id: Option<Value>, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id.unwrap_or(Value::Null), "result": result })
}

fn rpc_err(id: Option<Value>, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id.unwrap_or(Value::Null), "error": { "code": code, "message": message.into() } })
}

#[cfg(test)]
mod framing_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Tools(AtomicUsize);

    #[async_trait]
    impl OutwardTools for Tools {
        async fn list(&self, _: &AuthContext) -> Vec<Value> {
            Vec::new()
        }
        async fn call(&self, _: &AuthContext, _: &str, _: &Value) -> Result<Value, Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"decision": "allowed"}))
        }
    }

    async fn body(resp: Response) -> (StatusCode, Value) {
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[test]
    fn only_executed_known_reads_count_for_verification() {
        let ok = json!({"decision":"allowed","executed":true});
        assert!(verified_read("otto.list_workspaces", &ok));
        assert!(verified_read(crate::code_mode::SEARCH, &ok));
        for name in ["otto.create_pr", "otto.unknown", crate::code_mode::EXECUTE] {
            assert!(!verified_read(name, &ok));
        }
        assert!(!verified_read(
            "otto.list_workspaces",
            &json!({"decision":"allowed","executed":false})
        ));
        assert!(!verified_read(
            "otto.list_workspaces",
            &json!({"decision":"pending_approval","executed":true})
        ));
    }

    #[tokio::test]
    async fn a_body_that_is_not_json_is_a_parse_error() {
        let (status, v) = body(parse_error_response("expected value")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(v["error"]["code"], -32700);
        assert_eq!(v["id"], Value::Null);
    }

    #[tokio::test]
    async fn malformed_messages_get_invalid_request_errors() {
        let tools = Tools::default();
        let user = otto_core::domain::User {
            id: "u".into(),
            username: "u".into(),
            display_name: "U".into(),
            is_root: false,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        let auth = AuthContext {
            real_user: user.clone(),
            effective_user: user,
            scope: None,
            mcp_only: true,
            mcp_scope: None,
            mcp_internal: false,
            mcp_session_id: None,
            managed_session_id: None,
            device_id: None,
        };
        let (status, v) = body(post_response(&tools, &auth, &json!([]), "t").await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["error"]["code"], -32600);

        let (_, v) = body(post_response(&tools, &auth, &json!([5]), "t").await).await;
        assert_eq!(v[0]["error"]["code"], -32600);
        assert_eq!(v[0]["id"], Value::Null);

        let (_, v) =
            body(post_response(&tools, &auth, &json!({"jsonrpc": "2.0", "id": 1}), "t").await)
                .await;
        assert_eq!(v["error"]["code"], -32600);
        assert_eq!(v["id"], 1);

        let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {}});
        let (_, v) = body(post_response(&tools, &auth, &call, "t").await).await;
        assert_eq!(v["error"]["code"], -32602);
        assert_eq!(tools.0.load(Ordering::SeqCst), 0, "nothing was called");

        // A notification is still accepted silently and never executed.
        let note = json!({"jsonrpc": "2.0", "method": "tools/call", "params": {"name": "otto.x"}});
        let (status, _) = body(post_response(&tools, &auth, &note, "t").await).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(tools.0.load(Ordering::SeqCst), 0);
    }
}
