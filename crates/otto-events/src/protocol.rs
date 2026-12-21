//! Wire framing, subscription requests and ordered delivery for /ws/events.
//!
//! The host authenticates each socket and checks access to each event, including
//! replayed frames. The writer only consumes frames the host has queued.

use std::collections::HashSet;
use std::time::Duration;

use axum::extract::ws::Message;
use futures_util::SinkExt;
use otto_core::event::Event;
use otto_core::Id;
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::fanout::{FanSubscription, Pacer};

const SEND_TIMEOUT: Duration = Duration::from_secs(10);
pub const CTRL_QUEUE_CAP: usize = 32;
pub const EVENT_QUEUE_CAP: usize = 128;
const WRITER_BATCH_MAX: usize = 16;
const MAX_RESYNC_DRAIN: usize = 1024;

pub enum QueueBoundary {
    Subscribe(String),
    Resync { skipped: u64, latest_seq: u64 },
}

pub enum WriterControl {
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
                    QueueBoundary::Resync {
                        skipped,
                        latest_seq,
                    } => resync_frame(skipped.saturating_add(events.len() as u64), latest_seq),
                };
                *events = fresh;
                Message::Text(text.into())
            }
        }
    }
}

pub fn replace_queue(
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

pub fn schedule_resync(
    fanout: &mut FanSubscription,
    ctrl: &mpsc::Sender<WriterControl>,
    events: &mut mpsc::Sender<Message>,
    skipped: u64,
) -> bool {
    // Drain the backlog up to a bounded step count while keeping the installed
    // topic filter, folding any remaining queued/lagged items into `skipped`
    // and emitting an explicit `resync` frame with `latest_seq` instead of
    // silently dropping the socket on >512 bursts (OT-38.25).
    let drained = fanout.drain_backlog(MAX_RESYNC_DRAIN);
    let total_skipped = skipped.saturating_add(drained);
    let latest_seq = fanout.latest_seq();
    replace_queue(
        ctrl,
        events,
        QueueBoundary::Resync {
            skipped: total_skipped,
            latest_seq,
        },
    )
}

pub async fn run_writer<S>(
    mut sink: S,
    mut ctrl_rx: mpsc::Receiver<WriterControl>,
    mut ev_rx: mpsc::Receiver<Message>,
) where
    S: futures_util::Sink<Message> + Unpin,
{
    let mut pacer = Pacer::new();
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

pub const MAX_TOPICS: usize = 64;
pub const MAX_TOPIC_LEN: usize = 64;
pub const MAX_RESTORED_SESSIONS: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub struct SubscribeRequest {
    pub topics: Option<HashSet<String>>,
    pub since_seq: Option<u64>,
    pub boot_id: Option<String>,
    pub client_version: Option<String>,
    pub client_api_version: Option<u32>,
    pub restored_sessions: Vec<String>,
}

pub fn parse_subscribe_request(text: &str) -> Option<SubscribeRequest> {
    #[derive(Deserialize)]
    struct Subscribe {
        #[serde(rename = "type")]
        kind: String,
        topics: Vec<String>,
        #[serde(default, alias = "since_seq")]
        since_bus_seq: Option<u64>,
        #[serde(default)]
        boot_id: Option<String>,
        #[serde(default)]
        client_version: Option<String>,
        #[serde(default)]
        client_api_version: Option<u32>,
        #[serde(default)]
        restored_sessions: Vec<String>,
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
    let restored_sessions = f
        .restored_sessions
        .into_iter()
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .take(MAX_RESTORED_SESSIONS)
        .collect();
    Some(SubscribeRequest {
        topics: (!f.topics.is_empty()).then(|| f.topics.into_iter().collect()),
        since_seq: f.since_bus_seq,
        boot_id: f.boot_id.as_deref().and_then(parse_boot_id),
        client_version: f.client_version.filter(|s| !s.is_empty() && s.len() <= 64),
        client_api_version: f.client_api_version,
        restored_sessions,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReconnectCompleteReport {
    pub restored_sessions: Vec<String>,
    pub total_ms: u64,
    pub replay_frames: u64,
    pub required_snapshot: bool,
}

pub fn parse_reconnect_complete(text: &str) -> Option<ReconnectCompleteReport> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default)]
        restored_sessions: Vec<String>,
        total_ms: u64,
        #[serde(default)]
        replay_frames: u64,
        #[serde(default)]
        required_snapshot: bool,
    }
    let r: Raw = serde_json::from_str(text).ok()?;
    if r.kind != "reconnect_complete" {
        return None;
    }
    let restored_sessions = r
        .restored_sessions
        .into_iter()
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .take(MAX_RESTORED_SESSIONS)
        .collect();
    Some(ReconnectCompleteReport {
        restored_sessions,
        total_ms: r.total_ms,
        replay_frames: r.replay_frames,
        required_snapshot: r.required_snapshot,
    })
}

pub fn subscribe_ack(filter: Option<&HashSet<String>>, latest_seq: u64, boot_id: &str) -> String {
    let topics = filter.map(|t| {
        let mut v: Vec<&String> = t.iter().collect();
        v.sort();
        v
    });
    serde_json::json!({
        "type": "subscribe_ack",
        "topics": topics,
        "boot_id": boot_id,
        "latest_bus_seq": latest_seq,
    })
    .to_string()
}

#[derive(Debug, PartialEq)]
pub struct ViewMemorySampleFrame {
    pub view_id: String,
    pub route: String,
    pub rss_mb: f64,
}

pub fn parse_view_memory_sample(text: &str) -> Option<ViewMemorySampleFrame> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(rename = "type")]
        kind: String,
        view_id: String,
        route: String,
        rss_mb: f64,
    }
    let r: Raw = serde_json::from_str(text).ok()?;
    if r.kind != "view_memory_sample"
        || r.view_id.trim().is_empty()
        || r.view_id.len() > 96
        || r.route.trim().is_empty()
        || r.route.len() > 256
        || !r.rss_mb.is_finite()
        || r.rss_mb < 0.0
    {
        return None;
    }
    Some(ViewMemorySampleFrame {
        view_id: r.view_id.trim().to_string(),
        route: r.route.trim().to_string(),
        rss_mb: r.rss_mb,
    })
}

pub fn is_diagnostics_snapshot_request(text: &str) -> bool {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(rename = "type")]
        kind: String,
    }
    serde_json::from_str::<Raw>(text).is_ok_and(|r| r.kind == "diagnostics_snapshot")
}

/// Socket cursors are comparable only within this daemon generation.
pub fn boot_id() -> &'static str {
    static BOOT_ID: std::sync::LazyLock<String> = std::sync::LazyLock::new(otto_core::new_id);
    BOOT_ID.as_str()
}

pub fn parse_boot_id(value: &str) -> Option<String> {
    let id = value.trim();
    (!id.is_empty() && id.len() <= 128).then(|| id.to_owned())
}

pub fn resync_frame(skipped: u64, latest_seq: u64) -> String {
    serde_json::json!({
        "type": "resync",
        "missed_events": true,
        "boot_id": boot_id(),
        "skipped": skipped,
        "latest_bus_seq": latest_seq,
    })
    .to_string()
}

/// How a single event is scoped on the wire.
pub enum Scope<'a> {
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

/// Classify an event by the identifiers the host needs to check access.
pub fn scope_of(event: &Event) -> Scope<'_> {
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
