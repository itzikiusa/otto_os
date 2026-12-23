//! Streaming API-client transports: a single WebSocket the UI opens to the
//! daemon (`GET /ws/api-client/stream`, bearer in the `otto-bearer`
//! subprotocol only — no `?token=`) which then bridges to an
//! upstream **SSE** (`text/event-stream`) or **WebSocket** endpoint. Running
//! the upstream connection in the daemon (like the HTTP proxy) dodges webview
//! CORS/CSP and keeps secrets server-side.
//!
//! Wire protocol (JSON text frames):
//!   UI → daemon : {action:"open", kind:"sse"|"websocket", url, method?, headers?, body?}
//!                 {action:"send", data}            (websocket only)
//!                 {action:"close"}
//!   daemon → UI : {type:"open", detail}
//!                 {type:"event", event, data, id}  (sse)
//!                 {type:"message", dir:"in"|"out", data, binary}  (websocket)
//!                 {type:"error", message}
//!                 {type:"closed", detail}

use crate::fast_routing::{get, FastRouter};
use crate::state::ServerCtx;
use otto_apiclient::engine::prepare_stream_leased;
use otto_apiclient::sse::{parse_sse_event, SseFramer};
use otto_core::{
    api::ExecuteApiReq,
    domain::{Capability, Feature, WorkspaceRole},
    Id,
};
use otto_state::GrantsRepo;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct StreamQuery {
    workspace_id: Id,
}

#[derive(Deserialize)]
struct OpenSpec {
    action: String,
    kind: String,
    request: ExecuteApiReq,
}

/// Root-level WS router: authenticate AND authorize before upgrading.
pub fn ws_router(ctx: ServerCtx) -> Router {
    FastRouter::new()
        .route("/ws/api-client/stream", get(stream_ws))
        .with_state(ctx)
}

async fn stream_ws(
    ws: WebSocketUpgrade,
    Query(q): Query<StreamQuery>,
    State(ctx): State<ServerCtx>,
    headers: axum::http::HeaderMap,
) -> Response {
    // The bearer travels only in the `otto-bearer` subprotocol (token out of
    // the URL — S11-11); the legacy `?token=` fallback is gone (S11-312).
    let ws = ws.protocols([crate::ws_events::BEARER_SUBPROTOCOL]);
    let token = match crate::ws_events::token_from_subprotocol(&headers) {
        Some(t) => t,
        None => return (StatusCode::UNAUTHORIZED, "missing token").into_response(),
    };
    let auth = match ctx.authenticator.authenticate(&token).await {
        Ok(auth) => auth,
        Err(_) => return (StatusCode::UNAUTHORIZED, "invalid token").into_response(),
    };
    // Share / MCP-restricted tokens and read-only agent sessions never stream.
    if let Err(e) = crate::feature_guard::root_route_gate(
        crate::feature_guard::RootRoute::ApiStream,
        &auth,
        Some(&ctx.pool),
    )
    .await
    {
        return (StatusCode::FORBIDDEN, e.public_message()).into_response();
    }
    let user = &auth.effective_user;
    if auth.scope.is_some()
        || auth.mcp_only
        || ctx
            .roles
            .check(user, &q.workspace_id, WorkspaceRole::Editor)
            .await
            .is_err()
        || !matches!(GrantsRepo::new(ctx.pool.clone()).capability_of(user, Feature::ApiClient).await,
            Ok(cap) if cap >= Capability::Edit)
    {
        return (
            StatusCode::FORBIDDEN,
            "API Client edit access is required in this workspace",
        )
            .into_response();
    }
    let actor = user.id.clone();
    // A managed agent credential may open streams but can never confirm a
    // new-host secret send or a production cluster (see
    // `prepare_stream_leased`).
    let confirm_allowed = auth.managed_session_id.is_none();
    ws.max_message_size(1024 * 1024)
        .max_frame_size(1024 * 1024)
        .on_upgrade(move |socket| serve(socket, ctx, q.workspace_id, actor, confirm_allowed))
}

async fn send_json(socket: &mut WebSocket, v: Value) -> Result<(), axum::Error> {
    socket.send(Message::Text(v.to_string().into())).await
}

fn is_close_action(text: &str) -> bool {
    #[derive(Deserialize)]
    struct ActionProbe<'a> {
        action: &'a str,
    }
    serde_json::from_str::<ActionProbe<'_>>(text).is_ok_and(|p| p.action == "close")
}

async fn serve(mut socket: WebSocket, ctx: ServerCtx, wid: Id, actor: Id, confirm_allowed: bool) {
    // First UI frame carries the open spec; bound the wait so idle/stalled
    // sockets cannot hold server tasks open indefinitely.
    let first = match tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            match socket.recv().await {
                Some(Ok(Message::Text(t))) => return Some(t.as_str().to_string()),
                Some(Ok(Message::Close(_))) | None => return None,
                Some(Ok(_)) => continue,
                Some(Err(_)) => return None,
            }
        }
    })
    .await
    {
        Ok(Some(t)) => t,
        Ok(None) => return,
        Err(_) => {
            let _ = send_json(
                &mut socket,
                json!({"type":"error","message":"timed out waiting for open frame"}),
            )
            .await;
            return;
        }
    };
    let spec: OpenSpec = match serde_json::from_str(&first) {
        Ok(s) => s,
        Err(e) => {
            let _ = send_json(
                &mut socket,
                json!({"type":"error","message":format!("bad open spec: {e}")}),
            )
            .await;
            return;
        }
    };
    if spec.action != "open" {
        let _ = send_json(
            &mut socket,
            json!({"type":"error","message":"first frame must be an 'open'"}),
        )
        .await;
        return;
    }
    match spec.kind.as_str() {
        "sse" => serve_sse(socket, spec, &ctx, &wid, &actor, confirm_allowed).await,
        "websocket" | "ws" => {
            serve_websocket(socket, spec, &ctx, &wid, &actor, confirm_allowed).await
        }
        other => {
            let _ = send_json(
                &mut socket,
                json!({"type":"error","message":format!("unknown kind: {other}")}),
            )
            .await;
        }
    }
}

// ── SSE upstream ────────────────────────────────────────────────────────────

async fn serve_sse(
    mut socket: WebSocket,
    spec: OpenSpec,
    ctx: &ServerCtx,
    wid: &Id,
    actor: &Id,
    confirm_allowed: bool,
) {
    // The request's timeout bounds the wait for the response HEAD only — the
    // event stream itself may run for as long as the user keeps it open.
    let head_timeout = otto_apiclient::engine::effective_timeout(spec.request.timeout_ms);
    let connecting = async {
        let (req, route) =
            prepare_stream_leased(ctx, wid, &spec.request, actor, confirm_allowed).await?;
        let sending = req.header("Accept", "text/event-stream").send();
        match tokio::time::timeout(head_timeout, sending).await {
            Ok(Ok(resp)) => Ok((resp, route)),
            Ok(Err(e)) => Err(route.explain(e.without_url().to_string()).await),
            Err(_) => Err(format!(
                "no response from the server within {} ms",
                head_timeout.as_millis()
            )),
        }
    };
    let result = tokio::select! {
        result = connecting => result,
        _ = socket.recv() => return,
    };
    // The route stays open as long as the stream does.
    let (resp, _route) = match result {
        Ok(opened) => opened,
        Err(message) => {
            let _ = send_json(&mut socket, json!({"type":"error","message":message})).await;
            return;
        }
    };
    let status = resp.status();
    if send_json(
        &mut socket,
        json!({"type":"open","detail":format!("{status} — streaming events")}),
    )
    .await
    .is_err()
    {
        return;
    }

    let mut stream = resp.bytes_stream();
    let mut framer = SseFramer::default();
    loop {
        tokio::select! {
            chunk = stream.next() => match chunk {
                Some(Ok(bytes)) => {
                    if framer.pending() + bytes.len() > 1024 * 1024 {
                        let _ = send_json(&mut socket, json!({"type":"error","message":"SSE event exceeds 1 MiB"})).await;
                        return;
                    }
                    for block in framer.push(&bytes) {
                        if let Some(ev) = parse_sse_event(&block) {
                            if send_json(&mut socket, ev).await.is_err() {
                                return;
                            }
                        }
                    }
                }
                Some(Err(e)) => {
                    let _ = send_json(&mut socket, json!({"type":"error","message":e.without_url().to_string()})).await;
                    break;
                }
                None => break,
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(t))) => { if is_close_action(t.as_str()) { break; } }
                Some(Ok(Message::Close(_))) | None => return,
                _ => {}
            },
        }
    }
    let _ = send_json(
        &mut socket,
        json!({"type":"closed","detail":"stream ended"}),
    )
    .await;
    let _ = socket.send(Message::Close(None)).await;
}

// ── WebSocket upstream ──────────────────────────────────────────────────────

async fn serve_websocket(
    mut socket: WebSocket,
    spec: OpenSpec,
    ctx: &ServerCtx,
    wid: &Id,
    actor: &Id,
    confirm_allowed: bool,
) {
    use base64::engine::general_purpose::STANDARD as B64;
    use base64::Engine;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue};
    use tokio_tungstenite::tungstenite::Message as TMsg;

    let connecting = async {
        if spec.request.verify_ssl == Some(false)
            || spec.request.ssh_connection_id.is_some()
            || !spec.request.body.is_empty()
            || spec.request.method.to_uppercase() != "GET"
        {
            return Err("WebSocket supports GET headers, query and auth; TLS verification must be enabled, SSH and request bodies are unavailable".to_string());
        }
        let (prepared, route) =
            prepare_stream_leased(ctx, wid, &spec.request, actor, confirm_allowed).await?;
        let prepared = prepared.build().map_err(|e| e.without_url().to_string())?;
        let mut request = prepared
            .url()
            .as_str()
            .into_client_request()
            .map_err(|e| e.to_string())?;
        for (name, value) in prepared.headers() {
            let name =
                HeaderName::from_bytes(name.as_str().as_bytes()).map_err(|e| e.to_string())?;
            let value = HeaderValue::from_bytes(value.as_bytes()).map_err(|e| e.to_string())?;
            request.headers_mut().insert(name, value);
        }
        let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(Some(1024 * 1024))
            .max_frame_size(Some(1024 * 1024));
        // SSRF guard, DNS-rebinding safe: resolve + vet the host ONCE and dial
        // exactly the vetted address (tungstenite's own connect would resolve
        // the name again, after `prepare_stream`'s pre-flight check). The
        // workspace allow-local opt-in lets private addresses through, as for
        // HTTP — never cloud metadata or the daemon's own port. A cluster route
        // has one address, its forwarded port; the URL still names the host.
        let addrs = match route.cluster_addr() {
            Some(addr) => vec![addr],
            None => {
                let allow_local = otto_apiclient::engine::workspace_allows_local(ctx, wid).await;
                otto_netguard::resolve_checked_for(prepared.url().as_str(), allow_local)
                    .await?
                    .1
            }
        };
        let socket = tokio::net::TcpStream::connect(addrs.as_slice())
            .await
            .map_err(|_| "WebSocket connection failed; check the server URL".to_string())?;
        let _ = socket.set_nodelay(true);
        match tokio_tungstenite::client_async_tls_with_config(request, socket, Some(config), None).await {
            Ok((upstream, _)) => Ok((upstream, route)),
            Err(_) => Err(route.explain("WebSocket handshake failed; check the server URL, TLS certificate and authorization".to_string()).await),
        }
    };
    let result = tokio::select! {
        result = tokio::time::timeout(otto_apiclient::engine::effective_timeout(spec.request.timeout_ms), connecting) =>
            result.unwrap_or_else(|_| Err("WebSocket connection timed out".into())),
        _ = socket.recv() => return,
    };
    let (upstream, _route) = match result {
        Ok(opened) => opened,
        Err(message) => {
            let _ = send_json(&mut socket, json!({"type":"error","message":message})).await;
            return;
        }
    };
    if send_json(&mut socket, json!({"type":"open","detail":"connected"}))
        .await
        .is_err()
    {
        return;
    }
    let (mut up_tx, mut up_rx) = upstream.split();

    loop {
        tokio::select! {
            up = up_rx.next() => match up {
                Some(Ok(TMsg::Text(t))) => {
                    if send_json(&mut socket, json!({"type":"message","dir":"in","data":t.as_str(),"binary":false})).await.is_err() { break; }
                }
                Some(Ok(TMsg::Binary(b))) => {
                    if send_json(&mut socket, json!({"type":"message","dir":"in","data":B64.encode(&b),"binary":true})).await.is_err() { break; }
                }
                Some(Ok(TMsg::Close(_))) | None => break,
                Some(Ok(_)) => {}
                Some(Err(e)) => {
                    let _ = send_json(&mut socket, json!({"type":"error","message":e.to_string()})).await;
                    break;
                }
            },
            cli = socket.recv() => match cli {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
                    match v.get("action").and_then(|a| a.as_str()) {
                        Some("send") => {
                            let data = v.get("data").and_then(|d| d.as_str()).unwrap_or("").to_string();
                            if up_tx.send(TMsg::Text(data.clone().into())).await.is_err() {
                                let _ = send_json(&mut socket, json!({"type":"error","message":"upstream send failed"})).await;
                                break;
                            }
                            let _ = send_json(&mut socket, json!({"type":"message","dir":"out","data":data,"binary":false})).await;
                        }
                        Some("close") => break,
                        _ => {}
                    }
                }
                Some(Ok(Message::Close(_))) | None => break,
                _ => {}
            },
        }
    }
    let _ = up_tx.send(TMsg::Close(None)).await;
    let _ = send_json(
        &mut socket,
        json!({"type":"closed","detail":"disconnected"}),
    )
    .await;
    let _ = socket.send(Message::Close(None)).await;
}
