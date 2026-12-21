//! `GET /ws/events` — event stream WebSocket (see docs/contracts/ws.md).
//!
//! Validate the `["otto-bearer", "<token>"]` subprotocol before upgrade (S11-312).
//! Session events require workspace Viewer plus owner, workspace Admin, or root.
//! Notices are authenticated, notifications owner-scoped, and pings every 30 s.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
#[cfg(test)]
use futures_util::SinkExt;
use futures_util::StreamExt;
use otto_core::auth::AuthContext;
#[cfg(test)]
use otto_core::auth::RoleChecker;
use otto_core::domain::{User, WorkspaceRole};
use otto_core::event::Event;
use otto_core::{Error, Id};
use otto_events::protocol::{
    is_diagnostics_snapshot_request, parse_boot_id, parse_reconnect_complete,
    parse_subscribe_request, parse_view_memory_sample, replace_queue, run_writer, schedule_resync,
    scope_of, QueueBoundary, Scope, WriterControl, CTRL_QUEUE_CAP, EVENT_QUEUE_CAP,
    MAX_RESTORED_SESSIONS,
};
#[cfg(test)]
use otto_events::protocol::{resync_frame, MAX_TOPICS, MAX_TOPIC_LEN};
use serde::Deserialize;
use tokio::sync::{mpsc, watch};

use crate::error::ApiError;
use crate::feature_guard::HasGrants;
use crate::state::ServerCtx;

/// First browser subprotocol, echoed on a successful upgrade.
pub(crate) const BEARER_SUBPROTOCOL: &str = "otto-bearer";

/// Current HTTP/WS contract version served by this daemon (OT-38.10).
pub const DAEMON_API_VERSION: u32 = crate::routes::meta::API_VERSION;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct EventsWsQuery {
    #[serde(default)]
    pub client_version: Option<String>,
    #[serde(default)]
    pub client_api_version: Option<u32>,
    #[serde(default, alias = "since_seq")]
    pub since_bus_seq: Option<u64>,
    #[serde(default)]
    pub boot_id: Option<String>,
    #[serde(default)]
    pub restored_sessions: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ClientVersionHeader {
    client_version: Option<String>,
    client_api_version: Option<u32>,
    since_bus_seq: Option<u64>,
    boot_id: Option<String>,
    restored_sessions: Vec<String>,
}

/// Structured mismatch notice emitted to remote web clients when their UI or
/// API version diverges from the running daemon (OT-38.10).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VersionMismatchNotice {
    pub client_version: Option<String>,
    pub daemon_version: String,
    pub client_api_version: Option<u32>,
    pub daemon_api_version: u32,
    pub severity: &'static str,
    pub detail: String,
    pub action: &'static str,
}

/// Evaluate whether a remote web client's version or API contract version
/// mismatches this daemon (OT-38.10).
pub fn evaluate_client_version(
    client_version: Option<&str>,
    client_api_version: Option<u32>,
    daemon_version: &str,
    daemon_api_version: u32,
) -> Option<VersionMismatchNotice> {
    if let Some(c_api) = client_api_version {
        if c_api != daemon_api_version {
            return Some(VersionMismatchNotice {
                client_version: client_version.map(String::from),
                daemon_version: daemon_version.to_string(),
                client_api_version: Some(c_api),
                daemon_api_version,
                severity: "breaking",
                detail: format!(
                    "Remote web client API v{c_api} is incompatible with daemon API v{daemon_api_version}."
                ),
                action: "Hard-reload the browser tab to load the matching web client.",
            });
        }
    }
    if let Some(c_ver) = client_version.filter(|s| !s.trim().is_empty()) {
        if c_ver.trim() != daemon_version.trim() {
            return Some(VersionMismatchNotice {
                client_version: Some(c_ver.trim().to_string()),
                daemon_version: daemon_version.to_string(),
                client_api_version,
                daemon_api_version,
                severity: "minor",
                detail: format!(
                    "Remote web client v{} differs from daemon v{daemon_version}.",
                    c_ver.trim()
                ),
                action: "Reload the page to sync UI assets with the running daemon.",
            });
        }
    }
    None
}

fn version_mismatch_frame(notice: &VersionMismatchNotice) -> String {
    serde_json::json!({
        "type": "version_mismatch",
        "client_version": notice.client_version,
        "daemon_version": notice.daemon_version,
        "client_api_version": notice.client_api_version,
        "daemon_api_version": notice.daemon_api_version,
        "severity": notice.severity,
        "detail": notice.detail,
        "action": notice.action,
    })
    .to_string()
}

fn reconnect_timing_frame(
    reconnect_ms: u64,
    restored_sessions: &[String],
    replay_frames: u64,
    required_snapshot: bool,
) -> String {
    serde_json::json!({
        "type": "reconnect_timing",
        "reconnect_ms": reconnect_ms,
        "restored_sessions": restored_sessions,
        "replay_frames": replay_frames,
        "required_snapshot": required_snapshot,
    })
    .to_string()
}

fn client_version_from_handshake(
    headers: &HeaderMap,
    query: &EventsWsQuery,
) -> ClientVersionHeader {
    let client_version = headers
        .get("x-otto-client-version")
        .and_then(|v| v.to_str().ok())
        .or(query.client_version.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .map(String::from);
    let client_api_version = headers
        .get("x-otto-client-api-version")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .or(query.client_api_version);
    let restored_sessions = query
        .restored_sessions
        .as_deref()
        .map(|csv| {
            csv.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .take(MAX_RESTORED_SESSIONS)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    ClientVersionHeader {
        client_version,
        client_api_version,
        since_bus_seq: query.since_bus_seq,
        boot_id: query.boot_id.as_deref().and_then(parse_boot_id),
        restored_sessions,
    }
}

const PING_INTERVAL: Duration = Duration::from_secs(30);
const INBOUND_DEADLINE: Duration = Duration::from_secs(2 * PING_INTERVAL.as_secs());

#[cfg(test)]
async fn send_within<S>(sink: &mut S, frame: Message, budget: Duration) -> bool
where
    S: futures_util::Sink<Message> + Unpin,
{
    matches!(
        tokio::time::timeout(budget, sink.send(frame)).await,
        Ok(Ok(()))
    )
}

fn inbound_expired(since_inbound: Duration) -> bool {
    since_inbound > INBOUND_DEADLINE
}

pub async fn events_ws(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    Query(q): Query<EventsWsQuery>,
    State(ctx): State<ServerCtx>,
) -> Response {
    let Some(token) = token_from_subprotocol(&headers) else {
        return ApiError(Error::Unauthorized).into_response();
    };
    let authenticated_generation = otto_rbac::tokens::revocation_generation();
    let Ok(auth) = ctx.authenticator.authenticate(&token).await else {
        return ApiError(Error::Unauthorized).into_response();
    };
    if scope_denied(&auth) {
        return ApiError(Error::Forbidden(
            "share-scoped tokens cannot subscribe to the event stream".into(),
        ))
        .into_response();
    }
    if let Err(e) = crate::feature_guard::root_route_gate(
        crate::feature_guard::RootRoute::Events,
        &auth,
        Some(&ctx.pool),
    )
    .await
    {
        return ApiError(e).into_response();
    }
    let ui_capable = crate::ui_bridge::is_human(&auth);
    let user = auth.effective_user;
    let client_header = client_version_from_handshake(&headers, &q);
    let max_frame = crate::ui_bridge::MAX_CLIENT_FRAME;
    ws.max_message_size(max_frame)
        .max_frame_size(max_frame)
        .protocols([BEARER_SUBPROTOCOL])
        .on_upgrade(move |socket| {
            handle_events(
                socket,
                ctx,
                user,
                ui_capable,
                token,
                authenticated_generation,
                client_header,
            )
        })
}

/// Extract the bearer token from `Sec-WebSocket-Protocol: otto-bearer, <token>`.
pub(crate) fn token_from_subprotocol(headers: &HeaderMap) -> Option<String> {
    let raw = headers
        .get(axum::http::header::SEC_WEBSOCKET_PROTOCOL)?
        .to_str()
        .ok()?;
    let mut parts = raw.split(',').map(str::trim);
    if parts.next()? != BEARER_SUBPROTOCOL {
        return None;
    }
    let token = parts.next()?;
    (!token.is_empty()).then(|| token.to_string())
}

/// Scoped (`kind='share'`) tokens are never allowed on `/ws/events`.
fn scope_denied(auth: &AuthContext) -> bool {
    auth.is_scoped()
}

/// Periodic credential check for user disable and token expiry (S8-03).
const EVENTS_REAUTH_INTERVAL: Duration = Duration::from_secs(60);

const REVOCATION_POLL: Duration = Duration::from_secs(1);

/// WebSocket close code sent when the socket's credential stopped verifying
/// (docs/contracts/ws.md): the client must not silently reconnect with it.
pub(crate) const CLOSE_AUTH_REVOKED: u16 = 4401;

/// Revalidate the token and its user. A transient store error leaves the
/// generation or deadline unacknowledged so the socket retries next tick.
async fn still_authorized(ctx: &ServerCtx, token: &str, user: &User) -> Option<bool> {
    match ctx.authenticator.authenticate(token).await {
        Ok(auth) => Some(
            auth.effective_user.id == user.id
                && auth.effective_user.is_root == user.is_root
                && !scope_denied(&auth),
        ),
        Err(Error::Internal(_)) => None,
        Err(_) => Some(false),
    }
}

/// Shared revocation watch: one 1 s atomic observer feeds every open socket so
/// N tabs don't run N per-second timers; retires when the last socket closes.
fn subscribe_revocations() -> watch::Receiver<u64> {
    static WATCH: std::sync::OnceLock<
        std::sync::Mutex<Option<std::sync::Weak<watch::Sender<u64>>>>,
    > = std::sync::OnceLock::new();
    let lock = WATCH.get_or_init(|| std::sync::Mutex::new(None));
    let mut slot = lock.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(tx) = slot.as_ref().and_then(std::sync::Weak::upgrade) {
        return tx.subscribe();
    }
    let (tx, rx) = watch::channel(otto_rbac::tokens::revocation_generation());
    let tx = std::sync::Arc::new(tx);
    *slot = Some(std::sync::Arc::downgrade(&tx));
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(REVOCATION_POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        loop {
            tick.tick().await;
            let g = otto_rbac::tokens::revocation_generation();
            if *tx.borrow() != g {
                let _ = tx.send(g);
            }
            if tx.is_closed() {
                let mut slot = lock.lock().unwrap_or_else(|p| p.into_inner());
                if tx.is_closed() {
                    *slot = None;
                    break;
                }
            }
        }
    });
    rx
}

// The shell repeats its version when subscriptions change. Report one
// mismatch per transition, using the same running build as GET /meta.
fn changed_mismatch<'a>(
    previous: &'a mut Option<VersionMismatchNotice>,
    daemon: &str,
    client: Option<&str>,
    api: Option<u32>,
) -> Option<&'a VersionMismatchNotice> {
    if client.is_none() && api.is_none() {
        return None;
    }
    let next = evaluate_client_version(client, api, daemon, DAEMON_API_VERSION);
    if *previous == next {
        return None;
    }
    *previous = next;
    previous.as_ref()
}

async fn handle_events(
    socket: WebSocket,
    ctx: ServerCtx,
    user: User,
    ui_capable: bool,
    token: String,
    authenticated_generation: u64,
    client_header: ClientVersionHeader,
) {
    let mut events =
        crate::ws_fanout::subscribe_filtered(&ctx.events, user.id.clone(), user.is_root);
    let mut ui = ui_capable.then(|| ctx.ui_bridge.register(&user.id));
    let (sink, mut stream) = socket.split();
    let (ctrl_tx, ctrl_rx) = mpsc::channel(CTRL_QUEUE_CAP);
    let (mut ev_tx, ev_rx) = mpsc::channel(EVENT_QUEUE_CAP);
    let writer = tokio::spawn(run_writer(sink, ctrl_rx, ev_rx));
    let mut last_mismatch = None;
    if let Some(notice) = changed_mismatch(
        &mut last_mismatch,
        &ctx.version,
        client_header.client_version.as_deref(),
        client_header.client_api_version,
    ) {
        let _ = ctrl_tx.try_send(WriterControl::Frame(Message::Text(
            version_mismatch_frame(notice).into(),
        )));
    }
    let mut topics: Option<HashSet<String>> = None;
    let mut ping = tokio::time::interval(PING_INTERVAL);
    ping.tick().await;
    let mut last_inbound = std::time::Instant::now();
    let mut caches = AuthCaches::new(std::time::Instant::now());
    let mut rev_rx = subscribe_revocations();
    let mut reauth = tokio::time::interval(EVENTS_REAUTH_INTERVAL);
    reauth.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    reauth.tick().await;
    let mut seen_generation = authenticated_generation;
    let mut retry_reauth = otto_rbac::tokens::revocation_generation() != seen_generation;
    let mut last_sent_seq: u64 = 0;

    // When the client supplies `since_bus_seq` on the handshake URL, run
    // reconnect replay BEFORE entering the live select loop so replay is
    // strictly ordered ahead of any live delivery (OT-38.25).
    if let Some(since_seq) = client_header.since_bus_seq {
        let reconnect_started = std::time::Instant::now();
        if let Some(outcome) = replay_or_resync(
            &ctx,
            &user,
            &topics,
            &mut caches,
            &mut events,
            &ctrl_tx,
            &mut ev_tx,
            &mut last_sent_seq,
            since_seq,
            client_header.boot_id.as_deref(),
        )
        .await
        {
            let reconnect_ms = reconnect_started.elapsed().as_millis() as u64;
            let now_s = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            crate::ws_fanout::record_reconnect_timing(crate::ws_fanout::ReconnectTimingSample {
                session_ids: client_header.restored_sessions.clone(),
                reconnect_ms,
                replay_frames: outcome.replayed_frames,
                required_snapshot: outcome.required_snapshot,
                recorded_at: now_s,
            });
            if !client_header.restored_sessions.is_empty() {
                let _ = ctrl_tx.try_send(WriterControl::Frame(Message::Text(
                    reconnect_timing_frame(
                        reconnect_ms,
                        &client_header.restored_sessions,
                        outcome.replayed_frames,
                        outcome.required_snapshot,
                    )
                    .into(),
                )));
            }
        } else {
            drop(ev_tx);
            drop(ctrl_tx);
            writer.abort();
            if let Some((conn, _)) = &ui {
                ctx.ui_bridge.unregister(conn);
            }
            return;
        }
    }

    loop {
        if retry_reauth {
            let generation = otto_rbac::tokens::revocation_generation();
            if let Some(authorized) = still_authorized(&ctx, &token, &user).await {
                seen_generation = generation;
                retry_reauth = false;
                if !authorized {
                    let _ = ctrl_tx.try_send(WriterControl::Frame(Message::Close(Some(
                        axum::extract::ws::CloseFrame {
                            code: CLOSE_AUTH_REVOKED,
                            reason: "credential revoked".into(),
                        },
                    ))));
                    break;
                }
            }
        }
        let skipped = tokio::select! {
                    changed = rev_rx.changed() => {
                        if changed.is_ok() && *rev_rx.borrow_and_update() != seen_generation {
                            retry_reauth = true;
                        }
                        0
                    }
                    _ = reauth.tick() => { retry_reauth = true; 0 }
                    _ = tokio::time::sleep(REVOCATION_POLL), if retry_reauth => 0,
                    event = events.recv() => match event {
                        Some(crate::ws_fanout::FanItem::Event(frame)) => {
                            if frame.seq > 0 && frame.seq <= last_sent_seq {
                                continue;
                            }
                            let event = &frame.event;
                            if topics.as_ref().is_some_and(|t| !t.contains(event.type_name())) {
                                continue;
                            }
                            caches.expire(std::time::Instant::now());
                            let ok = allowed(&ctx, &user, event, &mut caches).await;
                            caches.forget(event);
                            if !ok {
                                continue;
                            }
                            let Some(text) = frame.text_with_seq() else { continue };
                            match ev_tx.try_send(Message::Text(text)) {
                                Ok(()) => {
                                    if frame.seq > last_sent_seq {
                                        last_sent_seq = frame.seq;
                                    }
                                    continue;
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => break,
                                Err(mpsc::error::TrySendError::Full(_)) => 1,
                            }
                        }
                        Some(crate::ws_fanout::FanItem::Lagged(skipped)) => skipped,
                        None => break,
                    },
                    _ = ping.tick() => {
                        if inbound_expired(last_inbound.elapsed()) {
                            tracing::debug!("events ws: no client frame within the liveness deadline — closing");
                            break;
                        }
                        if ctrl_tx.try_send(WriterControl::Frame(Message::Ping(Bytes::new()))).is_err() {
                            break;
                        }
                        0
                    }
                    frame = async { ui.as_mut()?.1.recv().await }, if ui.is_some() => {
                        let Some(text) = frame else { break };
                        if ctrl_tx.try_send(WriterControl::Frame(Message::Text(text.into()))).is_err() {
                            break;
                        }
                        0
                    },
                    incoming = stream.next() => match incoming {
                        Some(Ok(Message::Text(text))) => {
                            last_inbound = std::time::Instant::now();
                            if let Some(sub) = parse_subscribe_request(text.as_str()) {
                                let reconnect_started = std::time::Instant::now();
                                if let Some(notice) = changed_mismatch(
            &mut last_mismatch, &ctx.version, sub.client_version.as_deref(), sub.client_api_version,
        ) {
            let _ = ctrl_tx.try_send(WriterControl::Frame(Message::Text(
                version_mismatch_frame(notice).into(),
            )));
        }
                let ack = subscribe_ack(sub.topics.as_ref(), events.latest_seq());
                                topics = sub.topics;
                                events.set_topics(topics.clone());
                                if !replace_queue(&ctrl_tx, &mut ev_tx, QueueBoundary::Subscribe(ack)) {
                                    break;
                                }
                                if let Some(since_seq) = sub.since_seq {
                                    let Some(outcome) = replay_or_resync(
                                        &ctx,
                                        &user,
                                        &topics,
                                        &mut caches,
                                        &mut events,
                                        &ctrl_tx,
                                        &mut ev_tx,
                                        &mut last_sent_seq,
                                        since_seq,
                                        sub.boot_id.as_deref(),
                                    )
                                    .await
                                    else {
                                        break;
                                    };
                                    let reconnect_ms = reconnect_started.elapsed().as_millis() as u64;
                                    let now_s = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.as_secs() as i64)
                                        .unwrap_or(0);
                                    crate::ws_fanout::record_reconnect_timing(
                                        crate::ws_fanout::ReconnectTimingSample {
                                            session_ids: sub.restored_sessions.clone(),
                                            reconnect_ms,
                                            replay_frames: outcome.replayed_frames,
                                            required_snapshot: outcome.required_snapshot,
                                            recorded_at: now_s,
                                        },
                                    );
                                    if !sub.restored_sessions.is_empty() {
                                        let _ = ctrl_tx.try_send(WriterControl::Frame(Message::Text(
                                            reconnect_timing_frame(
                                                reconnect_ms,
                                                &sub.restored_sessions,
                                                outcome.replayed_frames,
                                                outcome.required_snapshot,
                                            )
                                            .into(),
                                        )));
                                    }
                                }
                                continue;
                            }
                            if let Some(since_seq) = parse_resume(text.as_str()) {
                                let reconnect_started = std::time::Instant::now();
                                let Some(outcome) = replay_or_resync(
                                    &ctx,
                                    &user,
                                    &topics,
                                    &mut caches,
                                    &mut events,
                                    &ctrl_tx,
                                    &mut ev_tx,
                                    &mut last_sent_seq,
                                    since_seq,
                                    None,
                                )
                                .await
                                else {
                                    break;
                                };
                                let reconnect_ms = reconnect_started.elapsed().as_millis() as u64;
                                let now_s = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs() as i64)
                                    .unwrap_or(0);
                                crate::ws_fanout::record_reconnect_timing(
                                    crate::ws_fanout::ReconnectTimingSample {
                                        session_ids: Vec::new(),
                                        reconnect_ms,
                                        replay_frames: outcome.replayed_frames,
                                        required_snapshot: outcome.required_snapshot,
                                        recorded_at: now_s,
                                    },
                                );
                                continue;
                            }
                            if let Some(done) = parse_reconnect_complete(text.as_str()) {
                                let now_s = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs() as i64)
                                    .unwrap_or(0);
                                crate::ws_fanout::record_reconnect_timing(
                                    crate::ws_fanout::ReconnectTimingSample {
                                        session_ids: done.restored_sessions.clone(),
                                        reconnect_ms: done.total_ms,
                                        replay_frames: done.replay_frames,
                                        required_snapshot: done.required_snapshot,
                                        recorded_at: now_s,
                                    },
                                );
                                let _ = ctrl_tx.try_send(WriterControl::Frame(Message::Text(
                                    reconnect_timing_frame(
                                        done.total_ms,
                                        &done.restored_sessions,
                                        done.replay_frames,
                                        done.required_snapshot,
                                    )
                                    .into(),
                                )));
                                continue;
                            }
                            if let Some(sample) = parse_view_memory_sample(text.as_str()) {
                                if let Some(tel) = ctx.telemetry.as_ref() {
                                    tel.record_view_memory(&sample.view_id, &sample.route, sample.rss_mb);
                                }
                                continue;
                            }
                            if is_diagnostics_snapshot_request(text.as_str()) {
                                let frame = diagnostics_snapshot_frame(&ctx, ui_capable && user.is_root);
                                let _ = ctrl_tx.try_send(WriterControl::Frame(Message::Text(frame.into())));
                                continue;
                            }
                            if let Some((conn, _)) = &ui {
                                ctx.ui_bridge.on_client_frame(conn, text.as_str());
                            }
                            continue;
                        }
                        Some(Ok(_)) => { last_inbound = std::time::Instant::now(); 0 }
                        _ => break,
                    },
                };
        if skipped > 0 {
            if !schedule_resync(&mut events, &ctrl_tx, &mut ev_tx, skipped) {
                break;
            }
            last_sent_seq = last_sent_seq.max(events.latest_seq());
        }
    }
    drop(ev_tx);
    drop(ctrl_tx);
    let mut writer = writer;
    if tokio::time::timeout(Duration::from_secs(2), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
    if let Some((conn, _)) = &ui {
        ctx.ui_bridge.unregister(conn);
    }
}

/// Build the live diagnostics snapshot frame delivered to desktop diagnostics
/// panels over `/ws/events` (OT-38.21, OT-38.22, OT-38.23, OT-38.24, OT-38.28).
fn diagnostics_snapshot_frame(ctx: &ServerCtx, global_access: bool) -> String {
    // The global ring contains session IDs from multiple owners.
    let reconnect_samples = if global_access {
        crate::ws_fanout::recent_reconnect_timings()
    } else {
        Vec::new()
    };
    let (cpu_split, view_memory, upgrade_latency, storage_split) = if global_access {
        match ctx.telemetry.as_ref() {
            Some(tel) => (
                tel.latest_cpu_workload_split(),
                tel.view_memory_growth(),
                tel.upgrade_latency_comparison(),
                Some(tel.storage_timing_split()),
            ),
            None => (None, Vec::new(), None, None),
        }
    } else {
        (None, Vec::new(), None, None)
    };
    serde_json::json!({
        "type": "diagnostics_snapshot",
        "boot_id": crate::transport::boot_id(),
        "cpu_split": cpu_split,
        "view_memory": view_memory,
        "upgrade_latency": upgrade_latency,
        "storage_split": storage_split,
        "reconnect_samples": reconnect_samples,
    })
    .to_string()
}

#[cfg(test)]
fn parse_subscribe(text: &str) -> Option<Option<HashSet<String>>> {
    parse_subscribe_request(text).map(|r| r.topics)
}

fn parse_resume(text: &str) -> Option<u64> {
    #[derive(Deserialize)]
    struct Resume {
        #[serde(rename = "type")]
        kind: String,
        #[serde(alias = "since_seq")]
        since_bus_seq: u64,
    }
    let r: Resume = serde_json::from_str(text).ok()?;
    (r.kind == "resume").then_some(r.since_bus_seq)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReplayOutcome {
    replayed_frames: u64,
    required_snapshot: bool,
}

#[allow(clippy::too_many_arguments)]
async fn replay_or_resync(
    ctx: &ServerCtx,
    user: &User,
    topics: &Option<HashSet<String>>,
    caches: &mut AuthCaches,
    events: &mut crate::ws_fanout::FanSubscription,
    ctrl_tx: &mpsc::Sender<WriterControl>,
    ev_tx: &mut mpsc::Sender<Message>,
    last_sent_seq: &mut u64,
    since_seq: u64,
    prior_boot: Option<&str>,
) -> Option<ReplayOutcome> {
    // If live delivery already raced ahead of the client's resume cursor
    // (`since_seq < *last_sent_seq`), frames in `(since_seq, *last_sent_seq)`
    // cannot be spliced in-order without risking gaps. Force a snapshot resync
    // so the client reconciles cleanly instead of silently suppressing them
    // (OT-38.25).
    // A prior daemon can have the same numeric cursor. Never replay
    // unrelated events when the connection belongs to a different boot.
    let boot_changed = prior_boot.is_some_and(|id| id != crate::transport::boot_id());
    if boot_changed || (*last_sent_seq > 0 && since_seq < *last_sent_seq) {
        let latest_seq = (*last_sent_seq).max(events.latest_seq());
        let skipped = if boot_changed {
            0
        } else {
            latest_seq.saturating_sub(since_seq).max(1)
        };
        let ok = replace_queue(
            ctrl_tx,
            ev_tx,
            QueueBoundary::Resync {
                skipped,
                latest_seq,
            },
        );
        if ok {
            *last_sent_seq = latest_seq;
            return Some(ReplayOutcome {
                replayed_frames: 0,
                required_snapshot: true,
            });
        }
        return None;
    }

    match events.replay_since(since_seq) {
        crate::ws_fanout::ReplayResult::Replayed { frames, latest_seq } => {
            let mut replayed_frames = 0u64;
            for frame in frames {
                if frame.seq > 0 && frame.seq <= *last_sent_seq {
                    continue;
                }
                if topics
                    .as_ref()
                    .is_some_and(|t| !t.contains(frame.event.type_name()))
                {
                    continue;
                }
                caches.expire(std::time::Instant::now());
                let ok = allowed(ctx, user, &frame.event, caches).await;
                caches.forget(&frame.event);
                if !ok {
                    continue;
                }
                let Some(text) = frame.text_with_seq() else {
                    continue;
                };
                match ev_tx.try_send(Message::Text(text)) {
                    Ok(()) => {
                        replayed_frames = replayed_frames.saturating_add(1);
                        if frame.seq > *last_sent_seq {
                            *last_sent_seq = frame.seq;
                        }
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => return None,
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        let ok = schedule_resync(events, ctrl_tx, ev_tx, 1);
                        if ok {
                            *last_sent_seq = (*last_sent_seq).max(events.latest_seq());
                            return Some(ReplayOutcome {
                                replayed_frames,
                                required_snapshot: true,
                            });
                        }
                        return None;
                    }
                }
            }
            *last_sent_seq = (*last_sent_seq).max(latest_seq);
            Some(ReplayOutcome {
                replayed_frames,
                required_snapshot: false,
            })
        }
        crate::ws_fanout::ReplayResult::Missed {
            skipped,
            latest_seq,
            ..
        } => {
            let ok = replace_queue(
                ctrl_tx,
                ev_tx,
                QueueBoundary::Resync {
                    skipped,
                    latest_seq,
                },
            );
            if ok {
                *last_sent_seq = (*last_sent_seq).max(latest_seq);
                Some(ReplayOutcome {
                    replayed_frames: 0,
                    required_snapshot: true,
                })
            } else {
                None
            }
        }
    }
}

fn subscribe_ack(filter: Option<&HashSet<String>>, latest_seq: u64) -> String {
    otto_events::protocol::subscribe_ack(filter, latest_seq, crate::transport::boot_id())
}

const AUTH_CACHE_TTL: Duration = Duration::from_secs(60);
const OWNER_CACHE_CAP: usize = 4096;

/// Bounded LRU cache for immutable session owners (`session_id -> Option<owner_id>`),
/// evicting only the least-recently-used entries instead of flushing all 4,096 at once.
struct OwnerCache {
    cap: usize,
    tick: u64,
    map: HashMap<Id, (Option<Id>, u64)>,
    order: VecDeque<(Id, u64)>,
}

impl OwnerCache {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            tick: 0,
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn compact(&mut self) {
        if self.order.len() > self.cap.saturating_mul(2) {
            self.order
                .retain(|(k, t)| self.map.get(k).is_some_and(|(_, cur)| *cur == *t));
        }
    }

    fn get(&mut self, id: &Id) -> Option<Option<Id>> {
        let entry = self.map.get_mut(id)?;
        self.tick = self.tick.wrapping_add(1);
        entry.1 = self.tick;
        let owner = entry.0.clone();
        self.order.push_back((id.clone(), self.tick));
        self.compact();
        Some(owner)
    }

    fn insert(&mut self, id: Id, owner: Option<Id>) {
        self.tick = self.tick.wrapping_add(1);
        let t = self.tick;
        self.map.insert(id.clone(), (owner, t));
        self.order.push_back((id, t));
        while self.map.len() > self.cap {
            let Some((old_id, old_t)) = self.order.pop_front() else {
                break;
            };
            if self.map.get(&old_id).is_some_and(|(_, cur)| *cur == old_t) {
                self.map.remove(&old_id);
            }
        }
        self.compact();
    }

    fn remove(&mut self, id: &Id) {
        self.map.remove(id);
    }

    #[cfg(test)]
    fn contains_key(&self, id: &str) -> bool {
        self.map.contains_key(id)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }
}

/// The per-connection authorization caches `allowed` reads.
struct AuthCaches {
    /// Actual `WorkspaceRole` per workspace (replaces separate viewer/admin caches).
    roles: HashMap<Id, Option<WorkspaceRole>>,
    /// Session owner (`created_by`, immutable) per session_id with LRU eviction.
    owner: OwnerCache,
    refreshed: std::time::Instant,
}

impl AuthCaches {
    fn new(now: std::time::Instant) -> Self {
        Self {
            roles: HashMap::new(),
            owner: OwnerCache::new(OWNER_CACHE_CAP),
            refreshed: now,
        }
    }

    /// Drop cached roles older than [`AUTH_CACHE_TTL`] so a membership change
    /// takes effect on open sockets.
    fn expire(&mut self, now: std::time::Instant) {
        if now.saturating_duration_since(self.refreshed) >= AUTH_CACHE_TTL {
            self.roles.clear();
            self.refreshed = now;
        }
    }

    /// Forget a removed session's owner (it can emit nothing further).
    fn forget(&mut self, event: &Event) {
        if let Event::SessionRemoved { session_id, .. } = event {
            self.owner.remove(session_id);
        }
    }
}

async fn allowed(ctx: &ServerCtx, user: &User, event: &Event, caches: &mut AuthCaches) -> bool {
    let (workspace_id, session) = match scope_of(event) {
        Scope::Everyone => return true,
        Scope::User(target) => {
            return match target {
                None => true,
                Some(target) => user.is_root || &user.id == target,
            };
        }
        Scope::Owner(target) => return &user.id == target,
        Scope::Workspace(workspace_id) => (workspace_id, None),
        Scope::Session {
            workspace_id,
            session_id,
            owner,
        } => (workspace_id, Some((session_id, owner))),
    };

    if user.is_root {
        return true;
    }

    let role = match caches.roles.get(workspace_id) {
        Some(role) => *role,
        None => {
            let q_start = std::time::Instant::now();
            let role = ctx
                .workspaces
                .role_of(user, workspace_id)
                .await
                .ok()
                .flatten();
            if let Some(tel) = ctx.telemetry.as_ref() {
                tel.record_storage_timing(
                    "ws_events.workspace_role.query_exec",
                    otto_telemetry::diagnostics::StorageTimingKind::QueryExecution,
                    q_start.elapsed().as_secs_f64() * 1000.0,
                );
            }
            caches.roles.insert(workspace_id.clone(), role);
            role
        }
    };
    let Some(role) = role else {
        return false;
    };

    let Some((session_id, owner)) = session else {
        return otto_flows::can_view_event(event, user, ctx.grants()).await;
    };
    let owner = match owner {
        Some(owner) => owner.clone(),
        None => match resolve_owner(ctx, session_id, &mut caches.owner).await {
            Some(owner) => owner,
            None => return false,
        },
    };
    owner == user.id || role == WorkspaceRole::Admin
}

/// Resolve and cache a session's immutable `created_by` owner using a narrow
/// single-column query instead of decoding the full session row.
async fn resolve_owner(ctx: &ServerCtx, session_id: &Id, cache: &mut OwnerCache) -> Option<Id> {
    if let Some(owner) = cache.get(session_id) {
        return owner;
    }
    let owner: Option<Id> = sqlx::query_scalar("SELECT created_by FROM sessions WHERE id = ?")
        .bind(session_id)
        .fetch_optional(&ctx.pool)
        .await
        .ok()
        .flatten();
    cache.insert(session_id.clone(), owner.clone());
    owner
}

#[cfg(test)]
async fn workspace_viewer(
    roles: &dyn RoleChecker,
    user: &User,
    workspace_id: &Id,
    cache: &mut HashMap<Id, bool>,
) -> bool {
    if let Some(&ok) = cache.get(workspace_id) {
        return ok;
    }
    let ok = roles
        .check(user, workspace_id, WorkspaceRole::Viewer)
        .await
        .is_ok();
    cache.insert(workspace_id.clone(), ok);
    ok
}

#[cfg(test)]
async fn session_owner_admin_or_root(
    roles: &dyn RoleChecker,
    user: &User,
    workspace_id: &Id,
    owner: &Id,
) -> bool {
    user.is_root
        || owner == &user.id
        || roles
            .check(user, workspace_id, WorkspaceRole::Admin)
            .await
            .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::auth::{BoxFuture, RoleChecker};
    use otto_core::domain::{
        AgentTask, Session, SessionKind, SessionStatus as DomainSessionStatus, TrailEvent,
        TrailKind, TrailLevel, TrailSource, User, WorkspaceRole,
    };
    use otto_core::{Error, Result};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn subscribe_frame_parses_caps_and_clears() {
        let set =
            parse_subscribe(r#"{"type":"subscribe","topics":["session_status","notification"]}"#)
                .expect("valid frame")
                .expect("a filter");
        assert!(set.contains("session_status") && set.contains("notification"));
        assert_eq!(set.len(), 2);
        // An empty list clears the filter (all events again).
        assert_eq!(
            parse_subscribe(r#"{"type":"subscribe","topics":[]}"#),
            Some(None)
        );
        // Not a subscribe frame / malformed / over the caps → ignored.
        assert_eq!(parse_subscribe(r#"{"type":"hello","topics":["x"]}"#), None);
        assert_eq!(parse_subscribe("not json"), None);
        let many: Vec<String> = (0..=MAX_TOPICS).map(|i| format!("t{i}")).collect();
        let frame = serde_json::json!({"type":"subscribe","topics":many}).to_string();
        assert_eq!(parse_subscribe(&frame), None);
        let long = "x".repeat(MAX_TOPIC_LEN + 1);
        let frame = serde_json::json!({"type":"subscribe","topics":[long]}).to_string();
        assert_eq!(parse_subscribe(&frame), None);
    }

    #[test]
    fn subscribe_ack_carries_sorted_topics_boot_id_and_latest_seq() {
        let set: std::collections::HashSet<String> = ["notification", "mcp_approval_changed"]
            .map(String::from)
            .into();
        let v: serde_json::Value = serde_json::from_str(&subscribe_ack(Some(&set), 17)).unwrap();
        assert_eq!(v["type"], "subscribe_ack");
        assert_eq!(
            v["topics"],
            serde_json::json!(["mcp_approval_changed", "notification"])
        );
        assert_eq!(v["boot_id"], crate::transport::boot_id());
        assert_eq!(v["latest_bus_seq"], 17);
        let v: serde_json::Value = serde_json::from_str(&subscribe_ack(None, 0)).unwrap();
        assert!(v["topics"].is_null());
        assert_eq!(v["latest_bus_seq"], 0);
    }

    #[test]
    fn subscribe_and_resume_frames_parse_since_seq() {
        let req = parse_subscribe_request(
            r#"{"type":"subscribe","topics":["notice"],"since_bus_seq":42}"#,
        )
        .expect("valid subscribe with since_bus_seq");
        assert_eq!(req.since_seq, Some(42));
        assert!(req.topics.unwrap().contains("notice"));
        assert_eq!(
            parse_resume(r#"{"type":"resume","since_bus_seq":99}"#),
            Some(99)
        );
        assert_eq!(parse_resume(r#"{"type":"other","since_bus_seq":99}"#), None);
    }

    #[test]
    fn transport_invalidation_events_are_scoped() {
        let ws: Id = "ws1".into();
        let scoped = Event::McpApprovalChanged {
            approval_id: Some("a".into()),
            workspace_id: Some(ws.clone()),
            status: "pending".into(),
        };
        assert!(matches!(scope_of(&scoped), Scope::Workspace(w) if w == &ws));
        let global = Event::McpApprovalChanged {
            approval_id: None,
            workspace_id: None,
            status: "expired".into(),
        };
        assert!(matches!(scope_of(&global), Scope::Everyone));
        let access = Event::ResourceAccessChanged {
            kind: None,
            resource_id: None,
        };
        assert!(matches!(scope_of(&access), Scope::Everyone));
        let uid: Id = "u1".into();
        let notes = Event::NotificationsChanged {
            user_id: uid.clone(),
        };
        assert!(matches!(scope_of(&notes), Scope::Owner(u) if u == &uid));
    }

    #[test]
    fn resync_frame_shape() {
        let v: serde_json::Value = serde_json::from_str(&resync_frame(42, 128)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "type": "resync",
                "missed_events": true,
                "boot_id": crate::transport::boot_id(),
                "skipped": 42,
                "latest_bus_seq": 128,
            })
        );
    }

    #[tokio::test]
    async fn resync_discards_queued_frames_and_precedes_fresh_events() {
        let (ctrl_tx, ctrl_rx) = mpsc::channel(CTRL_QUEUE_CAP);
        let (mut ev_tx, ev_rx) = mpsc::channel(EVENT_QUEUE_CAP);
        for _ in 0..EVENT_QUEUE_CAP {
            ev_tx.try_send(Message::Text("stale".into())).unwrap();
        }
        assert!(replace_queue(
            &ctrl_tx,
            &mut ev_tx,
            QueueBoundary::Resync {
                skipped: 1,
                latest_seq: 99,
            }
        ));
        ev_tx.try_send(Message::Text("fresh".into())).unwrap();

        let (sent_tx, mut sent_rx) = mpsc::unbounded_channel();
        let sink = Box::pin(futures_util::sink::unfold(
            sent_tx,
            |tx, frame| async move {
                tx.send(frame).map_err(|_| ())?;
                Ok::<_, ()>(tx)
            },
        ));
        let writer = tokio::spawn(run_writer(sink, ctrl_rx, ev_rx));
        let resync = resync_frame(1 + EVENT_QUEUE_CAP as u64, 99);
        for expected in [resync, "fresh".into()] {
            let received = tokio::time::timeout(Duration::from_secs(2), sent_rx.recv())
                .await
                .unwrap();
            assert_eq!(received, Some(Message::Text(expected.into())));
        }
        drop(ctrl_tx);
        drop(ev_tx);
        writer.await.unwrap();
        assert!(sent_rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn resync_survives_backlog_larger_than_512_without_dropping_socket() {
        let (ctrl_tx, ctrl_rx) = mpsc::channel(CTRL_QUEUE_CAP);
        let (mut ev_tx, ev_rx) = mpsc::channel(EVENT_QUEUE_CAP);
        let (bus, _keep) = tokio::sync::broadcast::channel(1024);
        let mut fanout = crate::ws_fanout::subscribe_filtered(&bus, "user".into(), false);
        for i in 0..640 {
            let _ = bus.send(Event::Notice {
                level: "info".into(),
                title: format!("burst-{i}"),
                body: String::new(),
            });
        }
        // Let the hub pump ingest the burst into the subscriber queue + lag counter.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while fanout.latest_seq() < 640 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            schedule_resync(&mut fanout, &ctrl_tx, &mut ev_tx, 1),
            "burst > 512 must emit resync instead of silently dropping the socket"
        );
        let (sent_tx, mut sent_rx) = mpsc::unbounded_channel();
        let sink = Box::pin(futures_util::sink::unfold(
            sent_tx,
            |tx, frame| async move {
                tx.send(frame).map_err(|_| ())?;
                Ok::<_, ()>(tx)
            },
        ));
        let writer = tokio::spawn(run_writer(sink, ctrl_rx, ev_rx));
        let frame = tokio::time::timeout(Duration::from_secs(2), sent_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let Message::Text(text) = frame else {
            panic!("expected resync text frame");
        };
        let parsed: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(parsed["type"], "resync");
        assert_eq!(parsed["missed_events"], true);
        assert!(parsed["skipped"].as_u64().unwrap() >= 640);
        assert!(parsed["latest_bus_seq"].as_u64().unwrap() >= 640);
        drop(ctrl_tx);
        drop(ev_tx);
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn different_boot_forces_snapshot_and_non_root_gets_no_global_diagnostics() {
        let tmp = tempfile::TempDir::new().unwrap();
        let pool = crate::test_support::mem_pool().await;
        let ctx = ServerCtx::for_tests(&pool, tmp.path().to_path_buf()).await;
        let alice = user("alice", false);
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel(CTRL_QUEUE_CAP);
        let (mut ev_tx, _ev_rx) = mpsc::channel(EVENT_QUEUE_CAP);
        let (bus, _keep) = tokio::sync::broadcast::channel(1024);
        let mut events = crate::ws_fanout::subscribe_filtered(&bus, alice.id.clone(), false);
        let mut last = 0;
        let result = replay_or_resync(
            &ctx,
            &alice,
            &None,
            &mut AuthCaches::new(std::time::Instant::now()),
            &mut events,
            &ctrl_tx,
            &mut ev_tx,
            &mut last,
            0,
            Some("previous-boot"),
        )
        .await
        .unwrap();
        assert!(result.required_snapshot);
        assert_eq!(result.replayed_frames, 0);
        assert!(matches!(
            ctrl_rx.try_recv(),
            Ok(WriterControl::Replace(
                QueueBoundary::Resync { skipped: 0, .. },
                _
            ))
        ));
        let frame: serde_json::Value =
            serde_json::from_str(&diagnostics_snapshot_frame(&ctx, alice.is_root)).unwrap();
        assert_eq!(frame["boot_id"], crate::transport::boot_id());
        assert_eq!(frame["reconnect_samples"], serde_json::json!([]));
        assert_eq!(frame["view_memory"], serde_json::json!([]));
        assert!(frame["cpu_split"].is_null());
        assert!(frame["storage_split"].is_null());
        assert!(frame["upgrade_latency"].is_null());
    }

    #[tokio::test]
    async fn replay_or_resync_replays_in_window_and_emits_resync_after_window() {
        let tmp = tempfile::TempDir::new().unwrap();
        let pool = crate::test_support::mem_pool().await;
        let ctx = ServerCtx::for_tests(&pool, tmp.path().to_path_buf()).await;
        let alice = user("alice", false);
        let mut caches = AuthCaches::new(std::time::Instant::now());
        let (ctrl_tx, ctrl_rx) = mpsc::channel(CTRL_QUEUE_CAP);
        let (mut ev_tx, ev_rx) = mpsc::channel(EVENT_QUEUE_CAP);
        let (bus, _keep) = tokio::sync::broadcast::channel(1024);
        let mut fanout = crate::ws_fanout::subscribe_filtered(&bus, alice.id.clone(), false);

        for i in 1..=4 {
            let _ = bus.send(Event::Notice {
                level: "info".into(),
                title: format!("msg-{i}"),
                body: String::new(),
            });
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while fanout.latest_seq() < 4 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // In-window resume from seq 2 replays only seq 3 and seq 4 (no duplicates).
        let mut last_sent_seq = 2;
        assert!(replay_or_resync(
            &ctx,
            &alice,
            &None,
            &mut caches,
            &mut fanout,
            &ctrl_tx,
            &mut ev_tx,
            &mut last_sent_seq,
            2,
            None,
        )
        .await
        .is_some());
        assert_eq!(last_sent_seq, 4);

        // Overflow past the replay window, then resume from seq 2 → resync frame.
        let overflow = crate::ws_fanout::REPLAY_RING_CAPACITY + 20;
        for i in 0..overflow {
            let _ = bus.send(Event::Notice {
                level: "info".into(),
                title: format!("evict-{i}"),
                body: String::new(),
            });
        }
        let target = 4 + overflow as u64;
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while fanout.latest_seq() < target && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(replay_or_resync(
            &ctx,
            &alice,
            &None,
            &mut caches,
            &mut fanout,
            &ctrl_tx,
            &mut ev_tx,
            &mut last_sent_seq,
            2,
            None,
        )
        .await
        .is_some());
        assert_eq!(last_sent_seq, target);

        let (sent_tx, mut sent_rx) = mpsc::unbounded_channel();
        let sink = Box::pin(futures_util::sink::unfold(
            sent_tx,
            |tx, frame| async move {
                tx.send(frame).map_err(|_| ())?;
                Ok::<_, ()>(tx)
            },
        ));
        let writer = tokio::spawn(run_writer(sink, ctrl_rx, ev_rx));
        let frame = tokio::time::timeout(Duration::from_secs(2), sent_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let Message::Text(text) = frame else {
            panic!("expected resync text frame");
        };
        let parsed: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(parsed["type"], "resync");
        assert_eq!(parsed["missed_events"], true);
        assert_eq!(parsed["latest_bus_seq"].as_u64(), Some(target));
        assert!(parsed["skipped"].as_u64().unwrap() >= target - 2);
        drop(ctrl_tx);
        drop(ev_tx);
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn early_live_event_before_resume_triggers_snapshot_resync_instead_of_dropping() {
        let tmp = tempfile::TempDir::new().unwrap();
        let pool = crate::test_support::mem_pool().await;
        let ctx = ServerCtx::for_tests(&pool, tmp.path().to_path_buf()).await;
        let alice = user("alice", false);
        let mut caches = AuthCaches::new(std::time::Instant::now());
        let (ctrl_tx, ctrl_rx) = mpsc::channel(CTRL_QUEUE_CAP);
        let (mut ev_tx, ev_rx) = mpsc::channel(EVENT_QUEUE_CAP);
        let (bus, _keep) = tokio::sync::broadcast::channel(64);
        let mut fanout = crate::ws_fanout::subscribe_filtered(&bus, alice.id.clone(), false);

        for i in 1..=8 {
            let _ = bus.send(Event::Notice {
                level: "info".into(),
                title: format!("ev-{i}"),
                body: String::new(),
            });
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while fanout.latest_seq() < 8 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // Simulate live frame 8 already having been delivered before `subscribe(since_bus_seq: 5)`.
        let mut last_sent_seq = 8;
        let outcome = replay_or_resync(
            &ctx,
            &alice,
            &None,
            &mut caches,
            &mut fanout,
            &ctrl_tx,
            &mut ev_tx,
            &mut last_sent_seq,
            5,
            None,
        )
        .await
        .expect("resync outcome");
        assert!(
            outcome.required_snapshot,
            "early live event racing ahead of since_bus_seq must request snapshot resync"
        );
        assert_eq!(outcome.replayed_frames, 0);

        let (sent_tx, mut sent_rx) = mpsc::unbounded_channel();
        let sink = Box::pin(futures_util::sink::unfold(
            sent_tx,
            |tx, frame| async move {
                tx.send(frame).map_err(|_| ())?;
                Ok::<_, ()>(tx)
            },
        ));
        let writer = tokio::spawn(run_writer(sink, ctrl_rx, ev_rx));
        let frame = tokio::time::timeout(Duration::from_secs(2), sent_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let Message::Text(text) = frame else {
            panic!("expected resync text frame");
        };
        let parsed: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(parsed["type"], "resync");
        assert_eq!(parsed["latest_bus_seq"].as_u64(), Some(8));
        assert!(parsed["skipped"].as_u64().unwrap() >= 3);
        drop(ctrl_tx);
        drop(ev_tx);
        writer.await.unwrap();
    }

    #[test]
    fn handshake_query_and_reconnect_complete_parsing() {
        let headers = HeaderMap::new();
        let q = EventsWsQuery {
            client_version: Some("0.8.5".into()),
            client_api_version: Some(2),
            since_bus_seq: Some(42),
            boot_id: Some(" boot-z ".into()),
            restored_sessions: Some("s1, s2, ".into()),
        };
        let parsed = client_version_from_handshake(&headers, &q);
        assert_eq!(parsed.client_version.as_deref(), Some("0.8.5"));
        assert_eq!(parsed.client_api_version, Some(2));
        assert_eq!(parsed.since_bus_seq, Some(42));
        assert_eq!(parsed.boot_id.as_deref(), Some("boot-z"));
        assert_eq!(parsed.restored_sessions, vec!["s1", "s2"]);

        let done = parse_reconnect_complete(
            r#"{"type":"reconnect_complete","restored_sessions":["s1","s2"],"total_ms":415,"replay_frames":3,"required_snapshot":true}"#,
        )
        .expect("reconnect_complete");
        assert_eq!(done.total_ms, 415);
        assert_eq!(done.replay_frames, 3);
        assert!(done.required_snapshot);
        assert_eq!(done.restored_sessions, vec!["s1", "s2"]);
    }

    #[tokio::test]
    async fn subscribe_ack_follows_preceding_events_even_after_a_resync() {
        let (ctrl_tx, ctrl_rx) = mpsc::channel(CTRL_QUEUE_CAP);
        let (mut ev_tx, ev_rx) = mpsc::channel(EVENT_QUEUE_CAP);
        let (bus, _) = tokio::sync::broadcast::channel(8);
        let mut fanout = crate::ws_fanout::subscribe_filtered(&bus, "user".into(), false);
        let topics = HashSet::from(["notice".to_string()]);
        fanout.set_topics(Some(topics.clone()));

        ev_tx.try_send(Message::Text("stale".into())).unwrap();
        assert!(schedule_resync(&mut fanout, &ctrl_tx, &mut ev_tx, 1));
        let _ = bus.send(Event::NotificationsChanged {
            user_id: "user".into(),
        });
        let _ = bus.send(Event::Notice {
            level: "info".into(),
            title: "filtered".into(),
            body: String::new(),
        });
        let received = tokio::time::timeout(Duration::from_secs(2), fanout.recv())
            .await
            .unwrap();
        assert!(matches!(received, Some(crate::ws_fanout::FanItem::Event(f))
            if matches!(f.event, Event::Notice { .. })));

        ev_tx.try_send(Message::Text("before".into())).unwrap();
        let ack = subscribe_ack(Some(&topics), fanout.latest_seq());
        assert!(replace_queue(
            &ctrl_tx,
            &mut ev_tx,
            QueueBoundary::Subscribe(ack.clone())
        ));
        ev_tx.try_send(Message::Text("after".into())).unwrap();
        let (sent_tx, mut sent_rx) = mpsc::unbounded_channel();
        let sink = Box::pin(futures_util::sink::unfold(
            sent_tx,
            |tx, frame| async move {
                tx.send(frame).map_err(|_| ())?;
                Ok::<_, ()>(tx)
            },
        ));
        let writer = tokio::spawn(run_writer(sink, ctrl_rx, ev_rx));
        for expected in [resync_frame(2, 0), "before".into(), ack, "after".into()] {
            let received = tokio::time::timeout(Duration::from_secs(2), sent_rx.recv())
                .await
                .unwrap();
            assert_eq!(received, Some(Message::Text(expected.into())));
        }
        drop(ctrl_tx);
        drop(ev_tx);
        writer.await.unwrap();
        assert!(sent_rx.recv().await.is_none());
    }

    fn user(id: &str, is_root: bool) -> User {
        User {
            id: id.into(),
            username: id.into(),
            display_name: id.into(),
            is_root,
            disabled: false,
            created_at: chrono::Utc::now(),
        }
    }

    fn session(id: &str, ws: &str, created_by: &str) -> Session {
        Session {
            id: id.into(),
            workspace_id: ws.into(),
            kind: SessionKind::Agent,
            provider: "shell".into(),
            title: "t".into(),
            status: DomainSessionStatus::Running,
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: created_by.into(),
            created_at: chrono::Utc::now(),
            last_active_at: chrono::Utc::now(),
            archived: false,
            meta: serde_json::Value::Null,
        }
    }

    /// A stub [`RoleChecker`] granting exactly one `(user, ws)` a role, counting
    /// every call so cache behavior can be asserted. Root is *not* special-cased
    /// here — the decision helper owns the root branch.
    struct StubRoles {
        ok_user: &'static str,
        ok_ws: &'static str,
        granted: WorkspaceRole,
        calls: Arc<AtomicUsize>,
    }

    impl StubRoles {
        fn new(ok_user: &'static str, ok_ws: &'static str, granted: WorkspaceRole) -> Self {
            Self {
                ok_user,
                ok_ws,
                granted,
                calls: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl RoleChecker for StubRoles {
        fn check<'a>(
            &'a self,
            u: &'a User,
            workspace_id: &'a Id,
            min: WorkspaceRole,
        ) -> BoxFuture<'a, Result<()>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if u.id == self.ok_user && workspace_id == self.ok_ws && self.granted >= min {
                    Ok(())
                } else {
                    Err(Error::Forbidden("stub: insufficient role".into()))
                }
            })
        }
    }

    // ---- session_owner_admin_or_root (the #L10 policy core) ----------------

    #[tokio::test]
    async fn owner_receives_own_session_events() {
        // alice owns the session but has no role at all in the workspace.
        let roles = StubRoles::new("nobody", "ws1", WorkspaceRole::Viewer);
        assert!(
            session_owner_admin_or_root(
                &roles,
                &user("alice", false),
                &"ws1".into(),
                &"alice".into()
            )
            .await
        );
    }

    #[tokio::test]
    async fn non_owner_editor_is_denied_session_events() {
        // bob (user B) is a workspace Editor but NOT the session owner -> denied.
        // This is the leak (#L10): a workspace viewer/editor must NOT see another
        // user's session events.
        let roles = StubRoles::new("bob", "ws1", WorkspaceRole::Editor);
        assert!(
            !session_owner_admin_or_root(
                &roles,
                &user("bob", false),
                &"ws1".into(),
                &"alice".into()
            )
            .await
        );
    }

    #[tokio::test]
    async fn workspace_admin_non_owner_receives_session_events() {
        // carol is a workspace Admin (not the owner) -> allowed.
        let roles = StubRoles::new("carol", "ws1", WorkspaceRole::Admin);
        assert!(
            session_owner_admin_or_root(
                &roles,
                &user("carol", false),
                &"ws1".into(),
                &"alice".into()
            )
            .await
        );
    }

    #[tokio::test]
    async fn root_receives_session_events_without_role_rows() {
        // The stub grants nothing to root; the helper's own root branch wins.
        let roles = StubRoles::new("nobody", "nowhere", WorkspaceRole::Viewer);
        assert!(
            session_owner_admin_or_root(
                &roles,
                &user("root", true),
                &"ws1".into(),
                &"alice".into()
            )
            .await
        );
    }

    #[tokio::test]
    async fn owner_and_root_short_circuit_before_admin_db_check() {
        // Neither owner nor root should hit the RoleChecker (mirrors
        // session_owner_or_admin's short-circuit and keeps the hot path cheap).
        let roles = StubRoles::new("nobody", "nowhere", WorkspaceRole::Admin);
        assert!(
            session_owner_admin_or_root(
                &roles,
                &user("alice", false),
                &"ws1".into(),
                &"alice".into()
            )
            .await
        );
        assert!(
            session_owner_admin_or_root(
                &roles,
                &user("root", true),
                &"ws1".into(),
                &"alice".into()
            )
            .await
        );
        assert_eq!(
            roles.calls.load(Ordering::SeqCst),
            0,
            "no admin check for owner/root"
        );
    }

    // ---- workspace_viewer cache -------------------------------------------

    #[tokio::test]
    async fn workspace_viewer_caches_one_check_per_workspace() {
        let roles = StubRoles::new("bob", "ws1", WorkspaceRole::Viewer);
        let bob = user("bob", false);
        let mut cache = HashMap::new();
        assert!(workspace_viewer(&roles, &bob, &"ws1".into(), &mut cache).await);
        assert!(workspace_viewer(&roles, &bob, &"ws1".into(), &mut cache).await);
        assert!(workspace_viewer(&roles, &bob, &"ws1".into(), &mut cache).await);
        assert_eq!(
            roles.calls.load(Ordering::SeqCst),
            1,
            "viewer membership resolved once and cached for the connection"
        );
    }

    // ---- scope_of routing -------------------------------------------------

    fn trail() -> TrailEvent {
        TrailEvent {
            id: "tr1".into(),
            session_id: "s1".into(),
            workspace_id: "ws1".into(),
            ts: chrono::Utc::now(),
            source: TrailSource::Agent,
            kind: TrailKind::Note,
            level: TrailLevel::Info,
            summary: "hi".into(),
            detail: None,
        }
    }

    /// Every session-family variant must classify as `Scope::Session` carrying
    /// `session_id` + `workspace_id`; the lookup ones leave `owner == None`,
    /// `SessionCreated` carries the owner inline.
    #[test]
    fn session_family_events_route_to_session_scope() {
        let lookups = [
            Event::SessionStatus {
                session_id: "s1".into(),
                workspace_id: "ws1".into(),
                status: DomainSessionStatus::Running,
            },
            Event::SessionMetaUpdated {
                session_id: "s1".into(),
                workspace_id: "ws1".into(),
                meta: serde_json::Value::Null,
            },
            // "Needs you" is as session-private as the status it accompanies.
            Event::SessionAttention {
                session_id: "s1".into(),
                workspace_id: "ws1".into(),
                reason: "turn_end".into(),
            },
            Event::TrailAppended {
                session_id: "s1".into(),
                workspace_id: "ws1".into(),
                event: trail(),
            },
            Event::TasksUpdated {
                session_id: "s1".into(),
                workspace_id: "ws1".into(),
                tasks: Vec::<AgentTask>::new(),
            },
            Event::TranscriptAppended {
                session_id: "s1".into(),
                workspace_id: "ws1".into(),
                cursor: "0".into(),
                turns: Vec::new().into(),
            },
            Event::TranscriptLive {
                session_id: "s1".into(),
                workspace_id: "ws1".into(),
                text: "".into(),
                input: "".into(),
                status: "".into(),
                branch: None,
            },
            Event::ArtifactAdded {
                session_id: "s1".into(),
                workspace_id: "ws1".into(),
                artifact: serde_json::Value::Null,
            },
        ];
        for ev in &lookups {
            match scope_of(ev) {
                Scope::Session {
                    workspace_id,
                    session_id,
                    owner,
                } => {
                    assert_eq!(workspace_id, "ws1");
                    assert_eq!(session_id, "s1");
                    assert!(owner.is_none(), "lookup events carry no inline owner");
                }
                _ => panic!("expected Scope::Session for {ev:?}"),
            }
        }

        // SessionCreated carries the owner inline (no lookup needed).
        let created = Event::SessionCreated {
            session: session("s1", "ws1", "alice"),
        };
        match scope_of(&created) {
            Scope::Session { owner, .. } => assert_eq!(owner, Some(&"alice".to_string())),
            _ => panic!("expected Scope::Session for SessionCreated"),
        }
        // SessionRemoved too: its row is already deleted when it is sent.
        let removed = Event::SessionRemoved {
            session_id: "s1".into(),
            workspace_id: "ws1".into(),
            owner_id: "alice".into(),
        };
        match scope_of(&removed) {
            Scope::Session {
                owner,
                session_id,
                workspace_id,
            } => {
                assert_eq!(owner, Some(&"alice".to_string()));
                assert_eq!((session_id.as_str(), workspace_id.as_str()), ("s1", "ws1"));
            }
            _ => panic!("expected Scope::Session for SessionRemoved"),
        }
        // Structured runtime events: owner-only (+ admin/root), owner inline.
        let runtime = Event::AgentRuntimeEvent {
            workspace_id: "ws1".into(),
            session_id: "rs1".into(),
            owner_id: "alice".into(),
            event: std::sync::Arc::new(otto_core::agent_runtime::RuntimeEvent {
                session_id: "rs1".into(),
                sequence: 1,
                ts: chrono::Utc::now(),
                body: otto_core::agent_runtime::RuntimeEventBody::CommandOutputDelta {
                    item_id: "i1".into(),
                    chunk: "x".into(),
                },
            }),
        };
        match scope_of(&runtime) {
            Scope::Session {
                owner, session_id, ..
            } => {
                assert_eq!(owner, Some(&"alice".to_string()));
                assert_eq!(session_id, "rs1");
            }
            _ => panic!("expected Scope::Session for AgentRuntimeEvent"),
        }
    }

    // ---- scope_denied: share tokens get NO event stream (Task 1.7) --------

    fn ctx_with_scope(scope: Option<otto_core::auth::SessionScope>) -> AuthContext {
        let u = user("guest", false);
        AuthContext {
            real_user: u.clone(),
            effective_user: u,
            scope,
            mcp_only: false,
            mcp_scope: None,
            mcp_internal: false,
            mcp_session_id: None,
            managed_session_id: None,
            device_id: None,
        }
    }

    /// A scoped (share-link) token is refused on `/ws/events` (pre-upgrade): the
    /// stream is workspace-wide and would leak every sibling session.
    #[test]
    fn scoped_token_denied_on_events_stream() {
        let denied = ctx_with_scope(Some(otto_core::auth::SessionScope {
            session_id: "S1".into(),
            role: WorkspaceRole::Viewer,
            otp_pending: false,
        }));
        assert!(
            scope_denied(&denied),
            "a viewer share must be denied /ws/events"
        );
        let denied = ctx_with_scope(Some(otto_core::auth::SessionScope {
            session_id: "S1".into(),
            role: WorkspaceRole::Editor,
            otp_pending: false,
        }));
        assert!(
            scope_denied(&denied),
            "an editor share must be denied /ws/events too"
        );
    }

    /// A normal (unscoped) token is unaffected — it proceeds to the per-event
    /// `allowed()` filter as before.
    #[test]
    fn unscoped_token_allowed_onto_events_stream() {
        assert!(
            !scope_denied(&ctx_with_scope(None)),
            "a normal/impersonation token must NOT be denied at the scope gate"
        );
    }

    /// Non-session events keep their prior scope (regression guard for the
    /// "leave these alone" constraint).
    #[test]
    fn non_session_events_keep_prior_scope() {
        assert!(matches!(
            scope_of(&Event::Notice {
                level: "info".into(),
                title: "t".into(),
                body: "b".into()
            }),
            Scope::Everyone
        ));
        assert!(matches!(
            scope_of(&Event::ImprovementRunStarted {
                workspace_id: "ws1".into(),
                run_id: "r1".into(),
            }),
            Scope::Workspace(_)
        ));
    }

    /// Owner-scoped events never go workspace-wide or global.
    #[test]
    fn owner_events_are_owner_scoped() {
        let evs = [
            // Agent UI control asks only the session owner.
            Event::UiControlRequested {
                user_id: "alice".into(),
                workspace_id: "ws1".into(),
                session_id: "s1".into(),
                session_title: "t".into(),
                module: "connections".into(),
                command: "db_run_query".into(),
            },
        ];
        for ev in &evs {
            assert!(
                matches!(scope_of(ev), Scope::Owner(u) if u == "alice"),
                "expected Scope::Owner(alice) for {ev:?}"
            );
        }
    }

    /// Design Hall graph events are workspace-member scoped (like the canvas /
    /// mockup live-edit events they supersede), never global.
    #[test]
    fn design_events_are_workspace_scoped() {
        for ev in [
            Event::DesignArtifactUpdated {
                workspace_id: "ws1".into(),
                artifact_id: "a1".into(),
                format: "html".into(),
                change: "content".into(),
                version_id: Some("v1".into()),
                content: Some("<p>x</p>".into()),
            },
            Event::DesignLinkUpdated {
                workspace_id: "ws1".into(),
                artifact_id: "a1".into(),
                link_id: None,
                target_artifact_id: None,
                target_version_id: None,
                reason: "extracted".into(),
            },
            Event::DesignLearningUpdate {
                workspace_id: "ws1".into(),
                kind: "shipped".into(),
                signal_id: None,
                artifact_id: None,
            },
            Event::DesignAssistUpdated {
                workspace_id: "ws1".into(),
                artifact_id: "a1".into(),
                turn_id: "t1".into(),
                status: "done".into(),
                mode: "refine".into(),
                branch: "main".into(),
                session_id: None,
                version_id: Some("v2".into()),
                error: None,
            },
            Event::DesignVariantsReady {
                workspace_id: "ws1".into(),
                artifact_id: "a1".into(),
                run_id: "r1".into(),
                base_version_id: None,
                version_ids: vec![],
                failed: 0,
            },
        ] {
            assert!(
                matches!(scope_of(&ev), Scope::Workspace(w) if w == "ws1"),
                "{ev:?}"
            );
        }
    }

    /// Perf P3 / H08 / H09: cached roles expire after the TTL (a demoted member
    /// stops receiving events), a removed session's owner is evicted, and the
    /// owner cache stays bounded via LRU eviction rather than a full clear.
    #[test]
    fn auth_caches_expire_roles_and_evict_removed_sessions() {
        let t0 = std::time::Instant::now();
        let mut c = AuthCaches::new(t0);
        c.roles.insert("w".into(), Some(WorkspaceRole::Admin));
        c.owner.insert("s1".into(), Some("u".into()));
        c.owner.insert("s2".into(), Some("u".into()));
        c.expire(t0 + Duration::from_secs(5));
        assert!(c.roles.contains_key("w"));
        c.expire(t0 + AUTH_CACHE_TTL);
        assert!(c.roles.is_empty());
        c.forget(&Event::SessionRemoved {
            session_id: "s1".into(),
            workspace_id: "w".into(),
            owner_id: "u".into(),
        });
        assert!(!c.owner.contains_key("s1") && c.owner.contains_key("s2"));
        // Touch s2 so it stays hottest, then fill past OWNER_CACHE_CAP:
        // LRU eviction keeps s2 and bounds the total to OWNER_CACHE_CAP.
        let _ = c.owner.get(&"s2".into());
        for i in 0..OWNER_CACHE_CAP {
            c.owner.insert(format!("x{i}"), None);
        }
        assert_eq!(c.owner.len(), OWNER_CACHE_CAP, "owner cache is LRU-bounded");
        assert!(c.owner.contains_key(&format!("x{}", OWNER_CACHE_CAP - 1)));
        for i in 0..OWNER_CACHE_CAP * 3 {
            let _ = c.owner.get(&format!("x{}", i & 1));
        }
        assert!(c.owner.order.len() <= OWNER_CACHE_CAP * 2);
    }

    /// `session_removed` is sent after the row is deleted, so the owner must
    /// come from the event: a non-root, non-admin OWNER still receives it (their
    /// other windows close the tab), while a non-owner member still does not.
    #[tokio::test]
    async fn removed_session_reaches_its_non_admin_owner_after_the_row_is_gone() {
        let tmp = tempfile::TempDir::new().unwrap();
        let pool = crate::test_support::mem_pool().await;
        let ctx = ServerCtx::for_tests(&pool, tmp.path().to_path_buf()).await;
        let users = otto_state::UsersRepo::new(pool.clone());
        let root = users.create("root", "x", "Root", true).await.unwrap();
        let alice = users.create("alice", "x", "Alice", false).await.unwrap();
        let bob = users.create("bob", "x", "Bob", false).await.unwrap();
        let path = tmp.path().to_string_lossy().to_string();
        let ws = ctx.workspaces.create("A", &path, &root.id).await.unwrap();
        ctx.workspaces
            .set_member(&ws.id, &alice.id, WorkspaceRole::Editor)
            .await
            .unwrap();
        ctx.workspaces
            .set_member(&ws.id, &bob.id, WorkspaceRole::Editor)
            .await
            .unwrap();
        // No `sessions` row with this id exists (it was just deleted).
        let ev = Event::SessionRemoved {
            session_id: "gone".into(),
            workspace_id: ws.id.clone(),
            owner_id: alice.id.clone(),
        };
        // A fresh socket's caches per recipient: nothing about "gone" cached.
        for (u, expect, why) in [
            (&alice, true, "the owner gets the removal"),
            (&bob, false, "a non-owner editor still does not"),
            (&root, true, "root always does"),
        ] {
            let mut c = AuthCaches::new(std::time::Instant::now());
            let got = allowed(&ctx, u, &ev, &mut c).await;
            assert_eq!(got, expect, "{why}");
        }
    }

    /// A sink that never becomes ready — a dead peer's full send buffer.
    struct StuckSink;
    impl futures_util::Sink<Message> for StuckSink {
        type Error = ();
        fn poll_ready(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::result::Result<(), ()>> {
            std::task::Poll::Pending
        }
        fn start_send(self: std::pin::Pin<&mut Self>, _: Message) -> std::result::Result<(), ()> {
            Ok(())
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::result::Result<(), ()>> {
            std::task::Poll::Pending
        }
        fn poll_close(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::result::Result<(), ()>> {
            std::task::Poll::Pending
        }
    }

    #[tokio::test]
    async fn a_stuck_send_gives_up_instead_of_blocking_the_loop() {
        let started = std::time::Instant::now();
        let sent = send_within(
            &mut StuckSink,
            Message::Ping(Bytes::new()),
            Duration::from_millis(50),
        )
        .await;
        assert!(!sent);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_pong_every_ping_interval_keeps_an_idle_socket_open() {
        // A browser auto-answers each Ping, so the gap seen at a tick is about
        // one interval: never closed. Two silent intervals is a dead peer.
        assert!(!inbound_expired(PING_INTERVAL));
        assert!(!inbound_expired(INBOUND_DEADLINE));
        assert!(inbound_expired(INBOUND_DEADLINE + Duration::from_secs(1)));
    }

    #[test]
    fn repeat_subscriptions_report_only_new_mismatches() {
        let mut last = None;
        let running = "0.8.6-rc.4";
        let api = DAEMON_API_VERSION;
        assert!(changed_mismatch(&mut last, running, Some(running), Some(api)).is_none());
        let outdated = Some("0.7.0");
        assert_eq!(
            changed_mismatch(&mut last, running, outdated, Some(api))
                .unwrap()
                .daemon_version,
            running
        );
        assert!(changed_mismatch(&mut last, running, None, None).is_none());
        assert!(changed_mismatch(&mut last, running, outdated, Some(api)).is_none());
        assert_eq!(
            changed_mismatch(&mut last, running, outdated, Some(api + 1))
                .unwrap()
                .severity,
            "breaking"
        );
        assert!(changed_mismatch(&mut last, running, Some(running), Some(api)).is_none());
        assert!(last.is_none());
    }

    #[test]
    fn reports_remote_web_client_version_and_api_mismatches() {
        assert!(evaluate_client_version(Some("0.8.6"), Some(1), "0.8.6", 1).is_none());

        let minor =
            evaluate_client_version(Some("0.8.4"), Some(1), "0.8.6", 1).expect("version skew");
        assert_eq!(minor.severity, "minor");
        assert!(minor.detail.contains("v0.8.4"), "{}", minor.detail);
        let frame = version_mismatch_frame(&minor);
        assert!(frame.contains("\"type\":\"version_mismatch\""), "{frame}");

        let breaking =
            evaluate_client_version(Some("0.8.6"), Some(2), "0.8.6", 1).expect("API skew");
        assert_eq!(breaking.severity, "breaking");
        assert!(breaking.detail.contains("API v2"), "{}", breaking.detail);
    }

    #[test]
    fn subscribe_request_parses_client_version_and_restored_sessions_for_reconnect_timing() {
        let parsed = parse_subscribe_request(
            r#"{"type":"subscribe","topics":["session_status"],"since_seq":42,"client_version":"0.8.5","client_api_version":1,"restored_sessions":["s-1","s-2"]}"#,
        )
        .expect("valid subscribe with reconnect metadata");
        assert_eq!(parsed.since_seq, Some(42));
        assert_eq!(parsed.client_version.as_deref(), Some("0.8.5"));
        assert_eq!(parsed.client_api_version, Some(1));
        assert_eq!(parsed.restored_sessions, vec!["s-1", "s-2"]);

        let frame = reconnect_timing_frame(88, &parsed.restored_sessions, 5, false);
        assert!(frame.contains("\"type\":\"reconnect_timing\""), "{frame}");
        assert!(frame.contains("\"reconnect_ms\":88"), "{frame}");
    }

    #[test]
    fn parses_view_memory_sample_diagnostics_request_and_boot_scoped_resync_ot38_23_25() {
        let sample = parse_view_memory_sample(
            r#"{"type":"view_memory_sample","view_id":"main","route":"/threads/t-1","rss_mb":142.5}"#,
        )
        .expect("valid view_memory_sample");
        assert_eq!(sample.view_id, "main");
        assert_eq!(sample.route, "/threads/t-1");
        assert!((sample.rss_mb - 142.5).abs() < 0.01);
        assert!(parse_view_memory_sample(
            r#"{"type":"view_memory_sample","view_id":"","route":"/","rss_mb":10}"#
        )
        .is_none());

        assert!(is_diagnostics_snapshot_request(
            r#"{"type":"diagnostics_snapshot"}"#
        ));
        assert!(!is_diagnostics_snapshot_request(r#"{"type":"ping"}"#));

        let resync = resync_frame(3, 12);
        assert!(resync.contains("\"boot_id\""), "{resync}");
        assert!(resync.contains("\"latest_bus_seq\":12"), "{resync}");

        let sub = parse_subscribe_request(
            r#"{"type":"subscribe","topics":["notice"],"since_bus_seq":100,"boot_id":"boot-old"}"#,
        )
        .expect("subscribe with boot_id");
        assert_eq!(sub.boot_id.as_deref(), Some("boot-old"));
    }
}
