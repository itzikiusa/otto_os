//! `GET /ws/events` — event stream WebSocket (see docs/contracts/ws.md).
//!
//! Validate the `["otto-bearer", "<token>"]` subprotocol before upgrade (S11-312).
//! Session events require workspace Viewer plus owner, workspace Admin, or root.
//! Notices are authenticated, notifications owner-scoped, and pings every 30 s.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use futures_util::{FutureExt, SinkExt, StreamExt};
use otto_core::auth::AuthContext;
#[cfg(test)]
use otto_core::auth::RoleChecker;
use otto_core::domain::{User, WorkspaceRole};
use otto_core::event::Event;
use otto_core::{Error, Id};
use serde::Deserialize;
use tokio::sync::{mpsc, watch};

use crate::error::ApiError;
use crate::feature_guard::HasGrants;
use crate::state::ServerCtx;

/// First browser subprotocol, echoed on a successful upgrade.
pub(crate) const BEARER_SUBPROTOCOL: &str = "otto-bearer";

const PING_INTERVAL: Duration = Duration::from_secs(30);
const INBOUND_DEADLINE: Duration = Duration::from_secs(2 * PING_INTERVAL.as_secs());
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const CTRL_QUEUE_CAP: usize = 32;
const EVENT_QUEUE_CAP: usize = 128;
const WRITER_BATCH_MAX: usize = 16;

enum QueueBoundary {
    Subscribe(String),
    Resync(u64),
}

enum WriterControl {
    Frame(Message),
    Replace(QueueBoundary, mpsc::Receiver<Message>),
}

impl WriterControl {
    fn into_frame(
        self,
        events: &mut mpsc::Receiver<Message>,
        pending: &mut Option<Self>,
    ) -> Message {
        match self {
            Self::Frame(frame) => frame,
            Self::Replace(boundary, fresh) => {
                let text = match boundary {
                    QueueBoundary::Subscribe(ack) => match events.try_recv() {
                        Ok(old) => {
                            *pending = Some(Self::Replace(QueueBoundary::Subscribe(ack), fresh));
                            return old;
                        }
                        Err(_) => ack,
                    },
                    QueueBoundary::Resync(skipped) => {
                        resync_frame(skipped.saturating_add(events.len() as u64))
                    }
                };
                *events = fresh;
                Message::Text(text.into())
            }
        }
    }
}

fn replace_queue(
    ctrl: &mpsc::Sender<WriterControl>,
    events: &mut mpsc::Sender<Message>,
    boundary: QueueBoundary,
) -> bool {
    let (tx, rx) = mpsc::channel(EVENT_QUEUE_CAP);
    if ctrl.try_send(WriterControl::Replace(boundary, rx)).is_err() {
        return false;
    }
    *events = tx;
    true
}

fn schedule_resync(
    fanout: &mut crate::ws_fanout::FanSubscription,
    ctrl: &mpsc::Sender<WriterControl>,
    events: &mut mpsc::Sender<Message>,
    mut skipped: u64,
) -> bool {
    use crate::ws_fanout::FanItem;
    // Drain the backlog while keeping the installed topic filter.
    for _ in 0..512 {
        let missed = match tokio::task::unconstrained(fanout.recv()).now_or_never() {
            Some(Some(FanItem::Event(_))) => 1,
            Some(Some(FanItem::Lagged(n))) => n,
            _ => return replace_queue(ctrl, events, QueueBoundary::Resync(skipped)),
        };
        skipped = skipped.saturating_add(missed);
    }
    false
}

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

async fn run_writer<S>(
    mut sink: S,
    mut ctrl_rx: mpsc::Receiver<WriterControl>,
    mut ev_rx: mpsc::Receiver<Message>,
) where
    S: futures_util::Sink<Message> + Unpin,
{
    let mut pacer = crate::ws_fanout::Pacer::new();
    let mut pending: Option<WriterControl> = None;
    loop {
        let first = match pending.take() {
            Some(m) => m.into_frame(&mut ev_rx, &mut pending),
            None => tokio::select! {
                biased;
                msg = ctrl_rx.recv() => match msg {
                    Some(m) => m.into_frame(&mut ev_rx, &mut pending),
                    None => break,
                },
                Some(m) = ev_rx.recv() => m,
            },
        };
        let mut closing = matches!(first, Message::Close(_));
        let mut batch_bytes = frame_len(&first);
        let flush_ok = tokio::time::timeout(SEND_TIMEOUT, async {
            sink.feed(first).await.map_err(|_| ())?;
            for _ in 1..WRITER_BATCH_MAX {
                if closing {
                    break;
                }
                let next = pending
                    .take()
                    .or_else(|| ctrl_rx.try_recv().ok())
                    .map(|m| m.into_frame(&mut ev_rx, &mut pending))
                    .or_else(|| ev_rx.try_recv().ok());
                let Some(m) = next else { break };
                closing = matches!(m, Message::Close(_));
                batch_bytes += frame_len(&m);
                sink.feed(m).await.map_err(|_| ())?;
            }
            sink.flush().await.map_err(|_| ())
        })
        .await;
        if !matches!(flush_ok, Ok(Ok(()))) || closing {
            break;
        }
        pacer.sent(batch_bytes).await;
    }
}

fn frame_len(msg: &Message) -> usize {
    match msg {
        Message::Text(t) => t.len(),
        Message::Binary(b) => b.len(),
        _ => 0,
    }
}

fn inbound_expired(since_inbound: Duration) -> bool {
    since_inbound > INBOUND_DEADLINE
}

pub async fn events_ws(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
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
        Ok(auth) => Some(auth.effective_user.id == user.id && !scope_denied(&auth)),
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

async fn handle_events(
    socket: WebSocket,
    ctx: ServerCtx,
    user: User,
    ui_capable: bool,
    token: String,
    authenticated_generation: u64,
) {
    let mut events =
        crate::ws_fanout::subscribe_filtered(&ctx.events, user.id.clone(), user.is_root);
    let mut ui = ui_capable.then(|| ctx.ui_bridge.register(&user.id));
    let (sink, mut stream) = socket.split();
    let (ctrl_tx, ctrl_rx) = mpsc::channel(CTRL_QUEUE_CAP);
    let (mut ev_tx, ev_rx) = mpsc::channel(EVENT_QUEUE_CAP);
    let writer = tokio::spawn(run_writer(sink, ctrl_rx, ev_rx));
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
                    let Some(text) = frame.text() else { continue };
                    match ev_tx.try_send(Message::Text(text)) {
                        Ok(()) => continue,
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
                    if let Some(filter) = parse_subscribe(text.as_str()) {
                        let ack = subscribe_ack(filter.as_ref());
                        topics = filter;
                        events.set_topics(topics.clone());
                        if !replace_queue(&ctrl_tx, &mut ev_tx, QueueBoundary::Subscribe(ack)) {
                            break;
                        }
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
        if skipped > 0 && !schedule_resync(&mut events, &ctrl_tx, &mut ev_tx, skipped) {
            break;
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

const MAX_TOPICS: usize = 64;
const MAX_TOPIC_LEN: usize = 64;

fn parse_subscribe(text: &str) -> Option<Option<HashSet<String>>> {
    #[derive(Deserialize)]
    struct Subscribe {
        #[serde(rename = "type")]
        kind: String,
        topics: Vec<String>,
    }
    let f: Subscribe = serde_json::from_str(text).ok()?;
    if f.kind != "subscribe"
        || f.topics.len() > MAX_TOPICS
        || f.topics
            .iter()
            .any(|t| t.is_empty() || t.len() > MAX_TOPIC_LEN)
    {
        return None;
    }
    Some((!f.topics.is_empty()).then(|| f.topics.into_iter().collect()))
}

fn subscribe_ack(filter: Option<&HashSet<String>>) -> String {
    let topics = filter.map(|t| {
        let mut v: Vec<&String> = t.iter().collect();
        v.sort();
        v
    });
    serde_json::json!({
        "type": "subscribe_ack",
        "topics": topics,
        "boot_id": crate::transport::boot_id(),
    })
    .to_string()
}

fn resync_frame(skipped: u64) -> String {
    serde_json::json!({ "type": "resync", "skipped": skipped }).to_string()
}

/// How a single event is scoped on the wire.
enum Scope<'a> {
    Everyone,
    User(&'a Option<Id>),
    Workspace(&'a Id),
    Session {
        workspace_id: &'a Id,
        session_id: &'a Id,
        owner: Option<&'a Id>,
    },
    Owner(&'a Id),
}

/// Classify an event into its delivery [`Scope`]. Pure (no I/O), so the routing
/// table is exercised directly by the unit tests below.
fn scope_of(event: &Event) -> Scope<'_> {
    match event {
        Event::Notice { .. } => Scope::Everyone,
        Event::Notification { user_id, .. } => Scope::User(user_id),
        // Session-family events carry `session_id` + `workspace_id`; the owner is
        // resolved lazily. `SessionCreated` carries the full `Session`, so its
        // owner (`created_by`) is known without a lookup.
        Event::SessionStatus {
            session_id,
            workspace_id,
            ..
        }
        | Event::SessionMetaUpdated {
            session_id,
            workspace_id,
            ..
        }
        | Event::TrailAppended {
            session_id,
            workspace_id,
            ..
        }
        | Event::TasksUpdated {
            session_id,
            workspace_id,
            ..
        }
        // Conversation view: transcript prose / tool output and produced
        // artifacts are session-private, exactly like the trail.
        | Event::TranscriptAppended {
            session_id,
            workspace_id,
            ..
        }
        | Event::TranscriptLive {
            session_id,
            workspace_id,
            ..
        }
        | Event::ArtifactAdded {
            session_id,
            workspace_id,
            ..
        } => Scope::Session {
            workspace_id,
            session_id,
            owner: None,
        },
        Event::SessionRenamed {
            session_id,
            workspace_id,
            ..
        }
        | Event::SessionAgents {
            session_id,
            workspace_id,
            ..
        }
        | Event::SessionAttention {
            session_id,
            workspace_id,
            ..
        } => Scope::Session {
            workspace_id,
            session_id,
            owner: None,
        },
        // No `sessions` row (runtime, or already deleted): the owner rides the event.
        Event::AgentRuntimeEvent {
            workspace_id,
            session_id,
            owner_id,
            ..
        }
        | Event::SessionRemoved {
            workspace_id,
            session_id,
            owner_id,
        } => Scope::Session {
            workspace_id,
            session_id,
            owner: Some(owner_id),
        },
        Event::SessionCreated { session } | Event::SessionArchiveChanged { session } => Scope::Session {
            workspace_id: &session.workspace_id,
            session_id: &session.id,
            owner: Some(&session.created_by),
        },
        // Improvement (self-reflection) events are workspace-scoped — gate them
        // on viewer access to that workspace, but with no owner axis.
        Event::ImprovementRunStarted { workspace_id, .. }
        | Event::ImprovementRunFinished { workspace_id, .. }
        | Event::ImprovementEditApplied { workspace_id, .. }
        | Event::ImprovementApprovalPending { workspace_id, .. }
        // Product events are workspace-scoped.
        | Event::ProductChanged { workspace_id, .. }
        | Event::PlanRun { workspace_id, .. }
        // Review, workflow, and skill-eval events are workspace-scoped too.
        | Event::ReviewChanged { workspace_id, .. }
        | Event::WorkflowRunUpdated { workspace_id, .. }
        | Event::SkillEvalUpdated { workspace_id, .. }
        | Event::SkillReviewUpdated { workspace_id, .. }
        // Live canvas-document edits + the agent-session-started signal go to the
        // scene's workspace members.
        | Event::CanvasUpdated { workspace_id, .. }
        // API-client history writes go to every member of the request's workspace.
        | Event::ApiHistoryAppended { workspace_id, .. }
        | Event::ApiRunProgress { workspace_id, .. }
        | Event::ApiClientChanged { workspace_id, .. }
        | Event::CanvasSessionStarted { workspace_id, .. }
        // A session's referenced-scenes set changed — workspace-member scoped like
        // the other canvas events (Canvas is a workspace-shared tool).
        | Event::CanvasRefsChanged { workspace_id, .. }
        // A watched repo's working tree changed: its workspace's members (the
        // REST status read applies the per-repo role check).
        | Event::RepoStatusChanged { workspace_id, .. }
        // Browser tab/annotation updates go to the workspace's members, like
        // the other canvas-family live-edit events.
        | Event::BrowserTabUpdated { workspace_id, .. }
        | Event::BrowserAnnotationAdded { workspace_id, .. }
        // A remote live session's lifecycle tick (no URL/title — owner-private
        // details stay on the per-tab REST/WS surface).
        | Event::BrowserLiveSessionUpdated { workspace_id, .. }
        // Live mockup-source edits + the mockup-agent-started signal go to the
        // story's workspace members (same delivery as canvas).
        | Event::MockupUpdated { workspace_id, .. }
        | Event::MockupSessionStarted { workspace_id, .. }
        // Design Hall graph events (artifact content/meta, link moves, captured
        // learning signals) go to the artifact's workspace members, exactly like
        // the canvas/mockup live-edit events they supersede.
        | Event::DesignArtifactUpdated { workspace_id, .. }
        | Event::DesignLinkUpdated { workspace_id, .. }
        | Event::DesignLearningUpdate { workspace_id, .. }
        // Design-assist turn states + variant-run completion: workspace
        // members, like the canvas/mockup agent-session-started signals.
        | Event::DesignAssistUpdated { workspace_id, .. }
        | Event::DesignVariantsReady { workspace_id, .. }
        | Event::DesignSourceChanged { workspace_id, .. }
        // Live DB-Assistant answer edits + the assist-agent-started signal +
        // live agent MCP DB activity go to the workspace members.
        | Event::DbAssistUpdated { workspace_id, .. }
        | Event::DbAssistSessionStarted { workspace_id, .. }
        | Event::DbMcpActivity { workspace_id, .. }
        // Findings-workflow events (status changes, agent-action started) are
        // workspace-scoped, like reviews.
        | Event::FindingUpdated { workspace_id, .. }
        | Event::FindingActionStarted { workspace_id, .. }
        // Budget-exceeded alerts are scoped to the workspace that crossed the cap
        // (it carries `workspace_id`), so they go to that workspace's members.
        | Event::BudgetExceeded { workspace_id, .. }
        | Event::ScheduledTaskRunUpdated { workspace_id, .. }
        | Event::ThreadFlowUpdated { workspace_id, .. }
        | Event::FactoryItemUpdated { workspace_id, .. }
        | Event::PersonalAgentRunUpdated { workspace_id, .. }
        | Event::PersonalAgentActivity { workspace_id, .. }
        | Event::PersonalAgentChanged { workspace_id, .. }
        | Event::AgentRoomMessage { workspace_id, .. } => Scope::Workspace(workspace_id),
        // Usage tick, self-improvement updates, and insight-ready are global
        // (no workspace axis — insights are a cross-workspace cadence report).
        // Deliver them to every authenticated client, matching the `Notice` pattern.
        Event::UsageMetricsTick { .. }
        | Event::ImprovementUpdated { .. }
        | Event::InsightReady { .. } => Scope::Everyone,
        // AWS / Kubernetes console registries are global libraries (like
        // connections); the install-job ticks are machine-wide.
        Event::AwsAccountUpdated { .. }
        | Event::AwsInstallUpdated { .. }
        | Event::K8sClusterUpdated { .. }
        | Event::K8sInstallUpdated { .. }
        // The Chromium download job is machine-wide, like the k8s installer.
        | Event::BrowserEngineInstallUpdated { .. }
        | Event::K8sMonitorCycle { .. } => Scope::Everyone,
        // MCP approval invalidations go to the approval's workspace members.
        // Workspace-less ones (and the row-less consume/expiry signals) carry
        // only an opaque id + status — no title/tool/args — so every
        // authenticated client may use them as a "refetch your list" cue; the
        // REST list applies visibility. Same for the access-changed cue.
        Event::McpApprovalChanged {
            workspace_id: Some(workspace_id),
            ..
        } => Scope::Workspace(workspace_id),
        // `resource_changed` (otto-sessions `live_resources.rs`): a per-user
        // resource reaches its actor only; one under `/workspaces/{id}/…` that
        // workspace's viewers; any other is an id-less cue for everyone.
        Event::ResourceChanged {
            user_id: Some(user_id),
            ..
        } => Scope::Owner(user_id),
        Event::ResourceChanged {
            workspace_id: Some(workspace_id),
            ..
        } => Scope::Workspace(workspace_id),
        Event::ResourceChanged { .. } => Scope::Everyone,
        Event::McpApprovalChanged {
            workspace_id: None, ..
        }
        | Event::ResourceAccessChanged { .. }
        // The connection-library cue carries no data; the list route applies
        // visibility on the refetch.
        | Event::ConnectionsChanged { .. } => Scope::Everyone,
        // Agent UI control asks ONLY the session's owner (the one person who
        // can grant it) — not workspace admins, not root.
        Event::UiControlRequested { user_id, .. }
        // A secret request is the thread owner's alone.
        | Event::SecretRequestUpdated { user_id, .. }
        // A notice-list change (read/dismiss) cues only the actor's windows.
        | Event::NotificationsChanged { user_id }
        // Folder paths of one IDE window's project: its user's alone.
        | Event::IdeFsChanged { user_id, .. }
        // A DB Watch checkpoint cue: the watch's creator alone.
        | Event::IdeDbWatchCheckpoint { user_id, .. } => Scope::Owner(user_id),
    }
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
            let role = ctx
                .workspaces
                .role_of(user, workspace_id)
                .await
                .ok()
                .flatten();
            caches.roles.insert(workspace_id.clone(), role);
            role
        }
    };
    let Some(role) = role else {
        return false;
    };

    let Some((session_id, owner)) = session else {
        let owner = async |id: &Id| resolve_owner(ctx, id, &mut caches.owner).await;
        return otto_flows::can_view_event(event, user, ctx.grants(), owner).await;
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
    fn subscribe_ack_carries_sorted_topics_and_boot_id() {
        let set: std::collections::HashSet<String> = ["notification", "mcp_approval_changed"]
            .map(String::from)
            .into();
        let v: serde_json::Value = serde_json::from_str(&subscribe_ack(Some(&set))).unwrap();
        assert_eq!(v["type"], "subscribe_ack");
        assert_eq!(
            v["topics"],
            serde_json::json!(["mcp_approval_changed", "notification"])
        );
        assert_eq!(v["boot_id"], crate::transport::boot_id());
        let v: serde_json::Value = serde_json::from_str(&subscribe_ack(None)).unwrap();
        assert!(v["topics"].is_null());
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
        let v: serde_json::Value = serde_json::from_str(&resync_frame(42)).unwrap();
        assert_eq!(v, serde_json::json!({"type": "resync", "skipped": 42}));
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
            QueueBoundary::Resync(1)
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
        let resync = resync_frame(1 + EVENT_QUEUE_CAP as u64);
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
        let ack = subscribe_ack(Some(&topics));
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
        for expected in [resync_frame(2), "before".into(), ack, "after".into()] {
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
            Event::SessionAgents {
                session_id: "s1".into(),
                workspace_id: "ws1".into(),
                working_agents: 1,
                waits_for_command: false,
            },
            Event::SessionAttention {
                session_id: "s1".into(),
                workspace_id: "ws1".into(),
                reason: "turn_end".into(),
                text: None,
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
}
