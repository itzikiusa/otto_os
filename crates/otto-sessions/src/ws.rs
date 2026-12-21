//! Terminal WebSocket — `GET /ws/term/{session_id}` per docs/contracts/ws.md.
//!
//! Auth: the `otto-bearer` subprotocol token (never `?token=`, S11-312)
//! validated BEFORE the upgrade via a `route_layer` middleware,
//! so the 403 path is exercisable in tests even without a real WS connection.
//! Owners (session creator), workspace Admins, and root may attach. Editors and
//! Viewers who are not the owner are rejected (#L9).  Input/resize capability
//! is determined post-auth by whether the caller holds at least Editor role in
//! the session's workspace.
//!
//! A **scoped (share-link) token** is a separate path (mobile plan Task 1.6): it
//! bypasses the owner-or-admin gate (the scope IS the authority) but may attach
//! ONLY to its one pinned session — the path `session_id` must equal the scope's
//! `session_id` (else 403, no upgrade) — and its write capability is the share's
//! capped role (`Editor` may input/resize; a `Viewer` share is read-only).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use bytes::Bytes;
use futures_util::{stream::SplitStream, SinkExt, StreamExt};
use otto_core::api::Problem;
use otto_core::auth::{session_owner_or_admin, AuthUser, TokenAuthenticator};
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use otto_pty::PtyHandle;
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc, watch, Semaphore};

use crate::grid::{grid_frame_with_label, next_grid, take_grid_frame_with_label};
use crate::manager::ViewerGrid;
use crate::session_p5::{InputOrigin, ReattachOffer, WriterLeaseInfo};
use crate::share_throttle;

use crate::http::SessionsCtx;

/// Interval for server-initiated pings (keeps idle sockets alive).
const PING_INTERVAL: Duration = Duration::from_secs(30);

/// No client frame at all for this long = a half-open peer (a remote viewer
/// that lost its network without a FIN): drop it instead of holding the PTY
/// subscription until TCP gives up. Browsers answer every Ping with a Pong on
/// their own (no JS involved), so a healthy idle tab is never closed.
const INBOUND_DEADLINE: Duration = Duration::from_secs(2 * PING_INTERVAL.as_secs());

/// Longest one frame may wait in the send path. A send into a dead peer's
/// full kernel buffer would otherwise block the writer task until closed.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const WS_CTRL_QUEUE_CAP: usize = 32;
const WS_OUT_QUEUE_CAP: usize = 64;

enum WriterItem {
    Frame(Message),
    StartCredit(String),
    Snapshot {
        gen: u64,
        status: Option<&'static str>,
        grid: Option<String>,
        snap: Snap,
    },
}

async fn send_sink<S>(sink: &mut S, frame: Message) -> std::result::Result<(), ()>
where
    S: futures_util::Sink<Message> + Unpin,
{
    match tokio::time::timeout(SEND_TIMEOUT, sink.send(frame)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

/// One live-output frame on its way to the writer: the snapshot generation it
/// was queued under and whether its bytes were charged to a credit window.
struct OutFrame {
    gen: u64,
    bytes: Bytes,
    credited: bool,
}

/// Credited bytes the writer threw away (a snapshot superseded them) and so
/// never reached the client. The client acks only what it receives, so the
/// socket loop must hand these back to its [`CreditGate`] or the window leaks
/// a little per resync until the viewer freezes (R2 P0). `notify` wakes the
/// loop: once the client is idle no ack would ever arrive to do it.
#[derive(Default)]
struct CreditRefund {
    bytes: std::sync::atomic::AtomicU64,
    notify: tokio::sync::Notify,
}

impl CreditRefund {
    fn add(&self, n: u64) {
        self.bytes.fetch_add(n, Ordering::AcqRel);
        self.notify.notify_one();
    }

    fn take(&self) -> u64 {
        self.bytes.swap(0, Ordering::AcqRel)
    }
}

async fn run_ws_writer<S>(
    mut sink: S,
    mut ctrl_rx: mpsc::Receiver<WriterItem>,
    mut out_rx: mpsc::Receiver<OutFrame>,
    refund: Arc<CreditRefund>,
) where
    S: futures_util::Sink<Message> + Unpin,
{
    let mut min_gen = 0u64;
    let mut pending = None;
    'writer: loop {
        tokio::select! {
            biased;
            item = ctrl_rx.recv() => match item {
                Some(WriterItem::Frame(msg)) => {
                    let closing = matches!(msg, Message::Close(_));
                    if send_sink(&mut sink, msg).await.is_err() || closing {
                        break;
                    }
                }
                Some(WriterItem::StartCredit(grant)) => {
                    // The grant is the byte-counting boundary on the wire.
                    // Flush queued legacy frames before the client starts
                    // acknowledging bytes, retaining the first credited one.
                    while let Ok(frame) = out_rx.try_recv() {
                        if frame.credited {
                            pending = Some(frame);
                            break;
                        }
                        if frame.gen >= min_gen
                            && send_sink(&mut sink, Message::Binary(frame.bytes)).await.is_err()
                        {
                            break 'writer;
                        }
                    }
                    if send_sink(&mut sink, Message::Text(grant.into())).await.is_err() {
                        break;
                    }
                }
                Some(WriterItem::Snapshot { gen, status, grid, snap }) => {
                    min_gen = min_gen.max(gen);
                    if let Some(st) = status {
                        if send_sink(&mut sink, Message::Text(st.into())).await.is_err() {
                            break;
                        }
                    }
                    if let Some(g) = grid {
                        if send_sink(&mut sink, Message::Text(g.into())).await.is_err() {
                            break;
                        }
                    }
                    if snap.send_to_sink(&mut sink).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            chunk = async {
                match pending.take() {
                    Some(frame) => Some(frame),
                    None => out_rx.recv().await,
                }
            } => match chunk {
                Some(OutFrame { gen, bytes, credited }) => {
                    if gen < min_gen {
                        if credited {
                            refund.add(bytes.len() as u64);
                        }
                        continue;
                    }
                    if send_sink(&mut sink, Message::Binary(bytes)).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
        }
    }
}

/// Whether a socket whose last client frame arrived `since_inbound` ago is
/// past [`INBOUND_DEADLINE`] (checked on each ping tick).
fn inbound_expired(since_inbound: Duration) -> bool {
    since_inbound > INBOUND_DEADLINE
}

/// Cadence of the off-loop re-authorization pass for a PLAIN session.
///
/// The pass is a SQLite round-trip plus an auth lookup. It used to run on this
/// socket's `select!` loop (and, worse, ahead of every client frame), so a
/// congested pool was felt as 1–2 s of typing lag with no CPU to show for it.
/// It now lives in [`reauth_loop`] and only publishes its verdict here.
const REAUTH_INTERVAL: Duration = Duration::from_secs(5);

/// Cadence for a RESOURCE-BOUND terminal (k8s / AWS / a connection). A revoked
/// grant must drop those sockets promptly, so they keep the original 1 s beat.
/// Which one applies is decided ONCE at attach (the binding lives in the
/// session row's `meta`/`connection_id` and never changes mid-connection).
const REAUTH_INTERVAL_RESOURCE: Duration = Duration::from_secs(1);

/// Full DB fallback cadence for [`reauth_loop_shared`]: intermediate ticks
/// only perform a single atomic load of `otto_rbac::tokens::revocation_generation()`,
/// hitting SQLite immediately when a revocation happens or once per fallback window.
const REAUTH_FALLBACK_INTERVAL: Duration = Duration::from_secs(60);

/// A re-check slower than this means the state pool is congested — exactly the
/// condition that used to surface as a frozen terminal.
const REAUTH_SLOW: Duration = Duration::from_millis(100);

/// A PTY write slower than this means the child stopped draining its tty (the
/// write runs on the PTY's writer thread; this task only awaits its delivery).
const INPUT_SLOW: Duration = Duration::from_millis(20);

/// How often a viewer whose process is gone polls as a fallback when no
/// spawn notification arrived (kept unused in normal operation now that
/// `spawn_watch` wakes exited viewers on respawn).
#[allow(dead_code)]
const REVIVE_POLL: Duration = Duration::from_secs(1);

#[derive(Clone)]
struct WsState {
    auth: Arc<dyn TokenAuthenticator>,
    ctx: Arc<dyn SessionsCtx>,
}

fn user_input_default() -> bool {
    true
}

/// Attach intent, from the upgrade URL (`/ws/term/{id}?view=1`).
///
/// A VIEW-ONLY attach (a grid tile, an embedded agent-output viewer, a pane
/// reconnecting on its own after a dropped socket) must not spawn the
/// session's CLI: `ensure_live` on every attach brought back `claude --resume`
/// for each session merely looked at (r3-05-01; 150–400 MB each). Such a
/// socket resumes a dormant session only on the user's first real keystroke
/// (see [`wakes_on_input`]); an explicit Resume (the restart route, or a
/// non-view re-attach) is unchanged. Unknown/absent → the classic attach.
#[derive(Deserialize, Default)]
struct AttachQuery {
    #[serde(default)]
    view: Option<String>,
    #[serde(default)]
    label: Option<String>,
}

impl AttachQuery {
    fn view_only(&self) -> bool {
        matches!(self.view.as_deref(), Some("1" | "true"))
    }

    fn sanitized_label(&self) -> Option<String> {
        let raw = self.label.as_deref()?.trim();
        if raw.is_empty() {
            return None;
        }
        let clean: String = raw.chars().filter(|c| !c.is_control()).take(48).collect();
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

/// Does this attach resume an exited-but-resumable session? Read-only viewers
/// (shares) never do; view-only attaches wait for real input.
fn resume_on_attach(can_input: bool, view_only: bool) -> bool {
    can_input && !view_only
}

/// Maximum early user input buffered while `ensure_live()` wakes a dormant
/// session (S-1/S-2): guarantees 0 dropped first keystrokes while bounding RAM.
const WAKE_INPUT_CAP: usize = 64 * 1024;

struct WakeInputItem {
    bytes: Vec<u8>,
    user: bool,
    size: Option<(u16, u16)>,
    seq: Option<u64>,
}

/// Bounded FIFO buffer for early keystrokes typed while `ensure_live()` is
/// waking a dormant session, replayed in order once the PTY comes live.
#[derive(Default)]
struct WakeInputBuffer {
    items: VecDeque<WakeInputItem>,
    bytes: usize,
}

impl WakeInputBuffer {
    #[cfg(test)]
    fn push(&mut self, bytes: Vec<u8>, user: bool, size: Option<(u16, u16)>) -> bool {
        self.push_with_seq(bytes, user, size, None)
    }

    fn push_with_seq(
        &mut self,
        bytes: Vec<u8>,
        user: bool,
        size: Option<(u16, u16)>,
        seq: Option<u64>,
    ) -> bool {
        if bytes.is_empty() || self.bytes.saturating_add(bytes.len()) > WAKE_INPUT_CAP {
            return false;
        }
        self.bytes += bytes.len();
        self.items.push_back(WakeInputItem {
            bytes,
            user,
            size,
            seq,
        });
        true
    }

    fn drain(&mut self) -> Vec<WakeInputItem> {
        self.bytes = 0;
        self.items.drain(..).collect()
    }

    fn clear(&mut self) {
        self.bytes = 0;
        self.items.clear();
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Whether `ensure_live` can plausibly wake this non-live session on attach
/// (deferred holder adoption, plain login shells, or resumable agent CLIs).
/// Avoids flashing `status:"starting"` for archived or non-resumable sessions.
fn may_resume_on_attach(
    session: &otto_core::domain::Session,
    providers: &crate::ProviderRegistry,
) -> bool {
    if session.archived {
        return false;
    }
    if session.status == otto_core::domain::SessionStatus::Reconnectable {
        return true;
    }
    session.kind == otto_core::domain::SessionKind::Agent
        && (session.provider == "shell"
            || (providers.supports_resume(&session.provider)
                && (session.provider_session_id.is_some()
                    || providers.captures_session_id(&session.provider))))
}

/// Should an `input` frame wake the session first? Only on a view-only socket,
/// only for a real keystroke (`user`: emulator DA/CPR replies never wake a
/// CLI), and only while no process is live behind this viewer.
fn wakes_on_input(view_only: bool, user: bool, live: bool) -> bool {
    view_only && user && !live
}

/// Client → server control frames.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientFrame {
    Input {
        data: String,
        cols: Option<u16>,
        rows: Option<u16>,
        #[serde(default = "user_input_default")]
        user: bool,
        /// Optional monotonic input sequence id; echoed back in `input_ack`
        /// once the PTY write succeeds (OT-05.01).
        #[serde(default)]
        seq: Option<u64>,
    },
    /// Explicitly request write control after reattaching read-only while
    /// another client is writing (OT-05.17). Refused for read-only viewers.
    TakeWrite,
    Resize {
        cols: u16,
        rows: u16,
    },
    // Request a history-inclusive snapshot: up to `lines` rows of scrollback
    // history (rows that scrolled off above the visible screen) followed by a
    // coherent current-screen frame. Honors the requested `lines`. The client
    // treats every snapshot as a full rebuild (reset + repaint), so this must
    // always carry the complete retained history.
    //
    // Optional `cols`/`rows` (perf 01 F1): the client's measured grid. When
    // this viewer may resize, the PTY + emulator are resized to it BEFORE the
    // capture, so the snapshot is already at the client's width (no second
    // "compact" snapshot after the resize confirms) and the TUI's SIGWINCH
    // repaint arrives as ordinary live bytes after it.
    Scrollback {
        lines: usize,
        #[serde(default)]
        cols: Option<u16>,
        #[serde(default)]
        rows: Option<u16>,
        /// Fast viewport/screen attach: serve from `ottod`'s in-memory mirror
        /// (`<= SHALLOW_MIRROR_SCROLLBACK` rows, or `0` for a screen-only
        /// repaint) with zero `pty-holder` IPC.
        #[serde(default)]
        viewport_only: bool,
    },
    // Server-side search: grep the ring-buffer scrollback for `query` with
    // optional `case_sensitive` and `regex` flags matching xterm's local find.
    // The server replies with a JSON
    // `{"type":"search_result","query":"…","matches":[…]}` frame containing
    // up to `MAX_SEARCH_RESULTS` matching line objects. This keeps results
    // across WS reconnects (the ring survives), unlike the xterm SearchAddon
    // which only searches the emulator's current viewport.
    Search {
        query: String,
        #[serde(default)]
        case_sensitive: bool,
        #[serde(default)]
        regex: bool,
    },
    // Bare claims on attach never take over another connected viewer.
    // Explicit takeover includes the desired dimensions.
    // Optional `cols`/`rows`: the claimer's grid, applied in the same step
    // (a claim alone left the PTY at the old owner's grid until the client
    // happened to send a resize — it only does when ITS grid changes).
    Claim {
        #[serde(default)]
        cols: Option<u16>,
        #[serde(default)]
        rows: Option<u16>,
    },
    // Flow control (SA-02). The client's renderer is behind: its pending
    // (received-but-unparsed) bytes crossed the high watermark. Stop
    // forwarding output to THIS viewer — the PTY, the emulator and every other
    // viewer carry on — until `resume` or [`FLOW_AUTO_RESUME`]. A repeated
    // `pause` while paused re-arms the auto-resume deadline (keep-alive).
    Pause,
    // The client drained below its low watermark. If output was held back
    // meanwhile, the server discards it and pushes ONE `scrollback` snapshot
    // (the lagging-viewer resync) instead of the megabytes it skipped.
    Resume,
    // The user typed (typically ^C) while the client still had a large
    // backlog queued in front of its emulator: the client DROPPED that queue
    // and needs the current screen. Unlike `scrollback`, the server first
    // discards this viewer's own queued chunks (already reflected in the
    // snapshot — forwarding them after it would double-apply them), then
    // sends ONE snapshot of up to `lines` rows, and leaves any flow-control
    // pause (the dropped backlog was the reason for it).
    Resync {
        #[serde(default)]
        lines: usize,
        #[serde(default)]
        cols: Option<u16>,
        #[serde(default)]
        rows: Option<u16>,
        #[serde(default)]
        viewport_only: bool,
    },
    // Credit-based flow control (supersedes `pause`/`resume` for clients that
    // opt in). Sent once, first thing on a new socket: from the server's
    // `{"type":"credit","window":W}` reply on, it sends at most W binary bytes
    // this viewer has not acknowledged. See [`CreditGate`].
    Credit {
        #[serde(default)]
        window: u64,
        /// The client takes snapshots as a header + ONE binary frame (perf
        /// 01 N3, [`Snap`]). Absent (older clients) = base64-in-JSON.
        #[serde(default)]
        binary_snapshots: bool,
    },
    // Cumulative binary bytes (since the `credit` reply) the client's emulator
    // has parsed OR the client dropped. Sent every ~64 KB consumed.
    Ack {
        bytes: u64,
    },
    // Latency probe (terminal latency HUD, review 01 L1). Answered right away
    // by this loop with `probe_ack` echoing `id`, so the client's round trip
    // is websocket + daemon loop without the child; the ack also carries the
    // PTY's keystroke-echo statistics (see `otto_pty::EchoStats`). Read-only
    // safe: it touches neither the PTY nor any shared state.
    Probe {
        #[serde(default)]
        id: u64,
    },
}

/// A paused viewer that never sends `resume` (renderer wedged, buggy client)
/// is resumed after this long without a fresh `pause`, so a flow-control bug
/// can at worst reproduce the pre-flow-control flood — never a frozen pane.
const FLOW_AUTO_RESUME: Duration = Duration::from_secs(2);

/// Per-connection output gate for client-driven flow control (SA-02).
///
/// A browser WebSocket drains the socket eagerly into the JS task queue, so
/// the daemon never feels TCP backpressure from a slow RENDERER: xterm parses
/// 5.5–8 MB/s in WebKit while `cat`/`yes` produce far more, and the backlog
/// (up to xterm's 50 MB discard watermark) kept the screen scrolling for
/// seconds after `^C`. While paused the output arm of the socket loop is
/// disabled — this viewer's broadcast receiver just stops reading (the ring is
/// bounded; the sender never blocks) — and on resume the held-back output is
/// replaced by one emulator snapshot.
#[derive(Debug, Default)]
struct FlowGate {
    /// `Some(deadline)` while paused; the deadline is the auto-resume instant.
    paused_until: Option<tokio::time::Instant>,
}

impl FlowGate {
    fn pause(&mut self, now: tokio::time::Instant) {
        self.paused_until = Some(now + FLOW_AUTO_RESUME);
    }

    fn is_paused(&self) -> bool {
        self.paused_until.is_some()
    }

    /// Leave the paused state. `true` when the gate WAS paused (the caller
    /// then checks whether anything was held back and resyncs).
    fn resume(&mut self) -> bool {
        self.paused_until.take().is_some()
    }
}

/// Sleep until the gate's auto-resume deadline; pending forever when open.
async fn flow_deadline(paused_until: Option<tokio::time::Instant>) {
    match paused_until {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Discard every chunk queued for this viewer. `true` when anything was
/// discarded — including a lag notice (chunks the ring already overwrote).
fn drain_backlog(rx: &mut broadcast::Receiver<Bytes>) -> bool {
    let mut any = false;
    // Ok / Lagged keep draining; Empty / Closed stop.
    while matches!(
        rx.try_recv(),
        Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_))
    ) {
        any = true;
    }
    any
}

/// Snapshot dimensions belong to the copied emulator state, independently
/// of which viewer owns the *current* grid when the async worker finishes.
#[derive(Clone, Copy)]
struct SnapshotGrid {
    cols: u16,
    rows: u16,
    revision: u64,
}

impl SnapshotGrid {
    fn fields(grid: Option<Self>) -> String {
        grid.map(|g| {
            format!(
                r#","cols":{},"rows":{},"grid_revision":{}"#,
                g.cols, g.rows, g.revision
            )
        })
        .unwrap_or_default()
    }
}

/// A built `scrollback` reply (perf 01 N3). A client that offered
/// `binary_snapshots` on its `credit` frame gets the bytes as ONE binary WS
/// frame behind a small JSON header — no +33 % base64, no `format!` copy, and
/// no multi-MB `JSON.parse` on the client's main thread. Everyone else (and an
/// empty snapshot) gets the original base64-in-JSON frame.
enum Snap {
    Json(String),
    Binary {
        data: Bytes,
        epoch: u64,
        grid: Option<SnapshotGrid>,
        overflow_gap: Option<otto_pty::ring::RingOverflowGap>,
    },
}

fn overflow_gap_field(gap: Option<otto_pty::ring::RingOverflowGap>) -> String {
    gap.filter(|g| g.dropped_bytes > 0)
        .map(|g| {
            format!(
                r#","overflow_gap":{{"dropped_bytes":{},"retained_bytes":{},"overflow_count":{}}}"#,
                g.dropped_bytes, g.retained_bytes, g.overflow_count
            )
        })
        .unwrap_or_default()
}

impl Snap {
    /// Encode `data` for this connection. Runs inside [`off_worker`] so the
    /// base64 pass of the JSON form stays off the async workers.
    fn build(data: Vec<u8>, epoch: u64, binary: bool) -> Self {
        Self::build_at(data, epoch, binary, None)
    }

    fn build_at(data: Vec<u8>, epoch: u64, binary: bool, grid: Option<SnapshotGrid>) -> Self {
        Self::build_bytes_at_gap(Bytes::from(data), epoch, binary, grid, None)
    }

    fn build_bytes_at_gap(
        data: Bytes,
        epoch: u64,
        binary: bool,
        grid: Option<SnapshotGrid>,
        overflow_gap: Option<otto_pty::ring::RingOverflowGap>,
    ) -> Self {
        if binary && !data.is_empty() {
            Snap::Binary {
                data,
                epoch,
                grid,
                overflow_gap,
            }
        } else {
            Snap::Json(format!(
                r#"{{"type":"scrollback","data":"{}","epoch":{epoch}{}{}}}"#,
                B64.encode(data),
                SnapshotGrid::fields(grid),
                overflow_gap_field(overflow_gap),
            ))
        }
    }

    /// The binary form's header: `{"type":"scrollback","epoch":E,"binary":true,"len":L}`.
    /// The very next frame on the socket is the binary payload of `len` bytes;
    /// the client must not count it against the credit window (it never went
    /// through the [`CreditGate`]).
    fn header(
        len: usize,
        epoch: u64,
        grid: Option<SnapshotGrid>,
        overflow_gap: Option<otto_pty::ring::RingOverflowGap>,
    ) -> String {
        format!(
            r#"{{"type":"scrollback","epoch":{epoch},"binary":true,"len":{len}{}{}}}"#,
            SnapshotGrid::fields(grid),
            overflow_gap_field(overflow_gap),
        )
    }

    /// Send it into a split WebSocket sink. Header and payload go out back to
    /// back so no live output can land between them. `Err` = socket gone.
    async fn send_to_sink<S>(self, sink: &mut S) -> std::result::Result<(), ()>
    where
        S: futures_util::Sink<Message> + Unpin,
    {
        match self {
            Snap::Json(frame) => send_sink(sink, Message::Text(frame.into())).await,
            Snap::Binary {
                data,
                epoch,
                grid,
                overflow_gap,
            } => {
                let header = Self::header(data.len(), epoch, grid, overflow_gap);
                if send_sink(sink, Message::Text(header.into())).await.is_err() {
                    return Err(());
                }
                send_sink(sink, Message::Binary(data)).await
            }
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    async fn send(self, socket: &mut WebSocket) -> std::result::Result<(), ()> {
        self.send_to_sink(socket).await
    }

    /// The JSON form (tests that inspect a reply built without the capability).
    #[cfg(test)]
    fn json(&self) -> &str {
        match self {
            Snap::Json(frame) => frame,
            Snap::Binary { .. } => panic!("binary snapshot"),
        }
    }
}

/// Snapshot builds allowed at once (r3-06-02 / W2-A1). Raised from 4 to 12 so
/// returning to an Agents view with 4–8+ open terminals never serializes panes
/// behind 4 global permits while still bounding peak concurrent blocking work.
const SNAPSHOT_CONCURRENCY: usize = 12;
static SNAPSHOT_PERMITS: LazyLock<Arc<Semaphore>> =
    LazyLock::new(|| Arc::new(Semaphore::new(SNAPSHOT_CONCURRENCY)));

/// Concurrent scrollback searches allowed across all terminal sockets.
/// Separate from [`SNAPSHOT_PERMITS`] so search traffic never starves
/// reconnect snapshots (and vice versa).
const SEARCH_CONCURRENCY: usize = 4;
static SEARCH_PERMITS: LazyLock<Arc<Semaphore>> =
    LazyLock::new(|| Arc::new(Semaphore::new(SEARCH_CONCURRENCY)));

/// Run scrollback search off the async worker under its own bounded semaphore,
/// moving the owned permit into the blocking task and respecting cancellation
/// between chunks so superseded searches never keep running past the cap.
async fn search_scrollback(
    handle: Arc<PtyHandle>,
    query: String,
    opts: otto_pty::ring::SearchOptions,
    cancel: Arc<AtomicBool>,
) -> Vec<(usize, String)> {
    let Ok(permit) = Arc::clone(&SEARCH_PERMITS).acquire_owned().await else {
        return Vec::new();
    };
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let snapshot = handle.search_snapshot();
        snapshot.search_opts_cancellable(&query, MAX_SEARCH_RESULTS, opts, &cancel)
    })
    .await
    .unwrap_or_default()
}

/// Poll the active per-connection search task when one is in flight.
async fn next_search(
    task: &mut Option<(Arc<AtomicBool>, tokio::task::JoinHandle<String>)>,
) -> std::result::Result<String, tokio::task::JoinError> {
    match task.as_mut() {
        Some((_, handle)) => handle.await,
        None => std::future::pending().await,
    }
}

struct BuiltSnapshot {
    snap: Snap,
    captured: Option<SnapshotGrid>,
    lines: usize,
    output: Option<broadcast::Receiver<Bytes>>,
    status: Option<&'static str>,
    grid_force: bool,
    new_handle: Option<Arc<PtyHandle>>,
    new_exit: Option<watch::Receiver<Option<i32>>>,
}

async fn next_snapshot_task(
    task: &mut Option<tokio::task::JoinHandle<BuiltSnapshot>>,
) -> std::result::Result<BuiltSnapshot, tokio::task::JoinError> {
    match task.as_mut() {
        Some(handle) => handle.await,
        None => std::future::pending().await,
    }
}

async fn next_wake(
    task: &mut Option<tokio::task::JoinHandle<otto_core::Result<()>>>,
) -> std::result::Result<otto_core::Result<()>, tokio::task::JoinError> {
    match task.as_mut() {
        Some(handle) => handle.await,
        None => std::future::pending().await,
    }
}

/// Run snapshot work on the blocking pool, bounded by [`SNAPSHOT_PERMITS`].
/// Moves the owned permit into the blocking job so aborted tasks cannot free
/// their permit early while still formatting. `None` only if the job panicked.
async fn off_worker<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let permit = Arc::clone(&SNAPSHOT_PERMITS).acquire_owned().await.ok();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        job()
    })
    .await
    .ok()
}

/// A `(snapshot bytes, epoch, subscription)` source for [`resync_frame`]: the
/// subscription must start exactly where the snapshot ends.
#[cfg(test)]
type Capture = (Vec<u8>, u64, broadcast::Receiver<Bytes>);

/// [`resync_frame`]'s capture for a live PTY: emulator copy + new
/// subscription under one lock hold, formatted after it is released.
#[cfg(test)]
fn pty_capture(h: &Arc<PtyHandle>, lines: usize) -> impl FnOnce() -> Capture + Send + 'static {
    let h = Arc::clone(h);
    move || {
        let (screen, output) = h.capture_and_subscribe_lines(lines);
        (screen.format(lines), h.spawn_seq(), output)
    }
}

/// Replace this viewer's backlog with a fresh full snapshot. The capture
/// takes the snapshot and a NEW subscription under one emulator lock
/// (`PtyHandle::capture_and_subscribe`), and the old receiver — with every
/// chunk still queued in it, all already absorbed by the emulator — is
/// dropped. So each chunk is either in the snapshot or on the new receiver:
/// never double-applied, and (unlike the old drain → snapshot → drain) never
/// lost when parsed just after the snapshot released the lock. Copying,
/// formatting and encoding run on the blocking pool ([`off_worker`]).
#[cfg(test)]
async fn resync_frame(
    rx: &mut broadcast::Receiver<Bytes>,
    capture: impl FnOnce() -> Capture + Send + 'static,
    binary: bool,
) -> Snap {
    let built = off_worker(move || {
        let (data, epoch, output) = capture();
        (Snap::build(data, epoch, binary), output)
    })
    .await;
    match built {
        Some((frame, output)) => {
            *rx = output;
            frame
        }
        // The formatter panicked: drop the backlog anyway; an empty snapshot
        // is ignored by the client, which keeps its screen.
        None => {
            drain_backlog(rx);
            Snap::build(Vec::new(), 0, false)
        }
    }
}

/// Flow-control resume: when output was held back while paused, the
/// resync snapshot to send; `None` when nothing was skipped (the stream just
/// continues — no rebuild, no flicker).
#[cfg(test)]
#[allow(dead_code)]
async fn resume_frame(
    rx: &mut broadcast::Receiver<Bytes>,
    capture: impl FnOnce() -> Capture + Send + 'static,
    binary: bool,
) -> Option<Snap> {
    if drain_backlog(rx) {
        Some(resync_frame(rx, capture, binary).await)
    } else {
        None
    }
}

/// Client `resync`: open the flow gate (the backlog it guarded was dropped
/// client-side) and replace this viewer's queued output with one snapshot.
/// Always answers — the client already discarded bytes and relies on it.
#[cfg(test)]
#[allow(dead_code)]
async fn client_resync_frame(
    flow: &mut FlowGate,
    rx: &mut broadcast::Receiver<Bytes>,
    capture: impl FnOnce() -> Capture + Send + 'static,
    binary: bool,
) -> Snap {
    flow.resume();
    resync_frame(rx, capture, binary).await
}

/// Default / bounds for a client-proposed credit window (`credit` frame).
const CREDIT_WINDOW_DEFAULT: u64 = 1024 * 1024;
const CREDIT_WINDOW_MIN: u64 = 64 * 1024;
const CREDIT_WINDOW_MAX: u64 = 8 * 1024 * 1024;

/// Per-connection credit window (the successor of [`FlowGate`] for clients
/// that send `credit`).
///
/// `pause`/`resume` cannot bound the client's backlog: every byte sent during
/// the pause frame's round trip still lands, so the overshoot grew with the
/// send rate (2.5 MB budget → 3.0–4.4 MB peak at ~26 MB/s, 14 MB at ~100 MB/s).
/// Here the SERVER counts: it sends at most `window` bytes the client has not
/// acknowledged (`ack` = cumulative bytes parsed or dropped), so the client's
/// backlog of live output is ≤ `window` whatever the producer's rate.
///
/// Output that arrives while the window is closed is held here — up to one
/// more window, so any burst up to 2 × window is delivered losslessly (the
/// same 2 MB a pause-mode client absorbed before pausing). Beyond that the
/// held bytes are dropped (`skipped`) and, once the client has drained to a
/// quarter window, replaced by ONE snapshot: the lagging-viewer resync. The
/// broadcast receiver keeps being read throughout, so the ring never lags.
///
/// Public so other terminal transports (the room terminal socket in
/// otto-server) enforce the same window with the same rules.
#[derive(Debug)]
pub struct CreditGate {
    window: u64,
    /// Binary bytes sent since the grant.
    sent: u64,
    /// Cumulative bytes the client reported consumed (≤ `sent`).
    acked: u64,
    /// Output waiting for credit (≤ `window` bytes).
    held: bytes::BytesMut,
    /// Held output overflowed and was dropped: next reopen sends a snapshot.
    skipped: bool,
    /// Since when this gate has waited on the client without progress.
    stalled_since: Option<tokio::time::Instant>,
    /// The stall deadline fired and nothing moved since: don't re-arm it
    /// until the client acks again (see [`CreditGate::forgive`]).
    forgiven: bool,
}

/// What the socket loop must do after a [`CreditGate`] step.
#[derive(Debug, PartialEq)]
pub enum CreditStep {
    Idle,
    /// Send these bytes as one binary frame (already counted as sent).
    Send(Bytes),
    /// Replace the skipped output with one snapshot.
    Resync,
}

impl CreditGate {
    /// A gate for the client's `credit` offer (clamped; 0 = default).
    pub fn new(requested: u64) -> Self {
        let window = if requested == 0 {
            CREDIT_WINDOW_DEFAULT
        } else {
            requested.clamp(CREDIT_WINDOW_MIN, CREDIT_WINDOW_MAX)
        };
        Self {
            window,
            sent: 0,
            acked: 0,
            held: bytes::BytesMut::new(),
            skipped: false,
            stalled_since: None,
            forgiven: false,
        }
    }

    /// The `{"type":"credit","window":W}` grant; binary frames sent after it
    /// are counted (WS frames are ordered, so both sides agree where).
    pub fn grant_frame(&self) -> String {
        format!(r#"{{"type":"credit","window":{}}}"#, self.window)
    }

    fn unacked(&self) -> u64 {
        self.sent - self.acked
    }

    fn available(&self) -> usize {
        self.window.saturating_sub(self.unacked()) as usize
    }

    /// Waiting on the client: output is held with no credit, or a skip waits
    /// for the client to drain.
    fn waiting(&self) -> bool {
        self.skipped || (!self.held.is_empty() && self.available() == 0)
    }

    fn track_stall(&mut self, now: tokio::time::Instant) {
        if !self.waiting() {
            self.stalled_since = None;
        } else if self.stalled_since.is_none() && !self.forgiven {
            self.stalled_since = Some(now);
        }
    }

    /// Hand out as much held output as the window allows.
    fn take(&mut self) -> CreditStep {
        let n = self.available().min(self.held.len());
        if n == 0 {
            return CreditStep::Idle;
        }
        self.sent += n as u64;
        CreditStep::Send(self.held.split_to(n).freeze())
    }

    /// New live output for this viewer (one coalesced chunk).
    pub fn push(&mut self, chunk: impl Into<Bytes>, now: tokio::time::Instant) -> CreditStep {
        let chunk: Bytes = chunk.into();
        let step = if self.skipped {
            CreditStep::Idle
        } else if self.held.is_empty() && chunk.len() <= self.available() {
            // Fast path (all normal output): straight through, no copy.
            self.sent += chunk.len() as u64;
            CreditStep::Send(chunk)
        } else {
            self.held.extend_from_slice(&chunk);
            if self.held.len() as u64 > self.window {
                // More than a window behind on top of a full window in the
                // client: stop buffering, rebuild from a snapshot later.
                self.held = bytes::BytesMut::new();
                self.skipped = true;
                CreditStep::Idle
            } else {
                self.take()
            }
        };
        self.track_stall(now);
        step
    }

    /// The window (re)opened: send held output, or the pending snapshot once
    /// the client is down to a quarter window.
    fn reopen(&mut self) -> CreditStep {
        if self.skipped {
            if self.unacked() > self.window / 4 {
                return CreditStep::Idle;
            }
            self.skipped = false;
            return CreditStep::Resync;
        }
        self.take()
    }

    /// Client `ack` (cumulative). Stale or out-of-range values are clamped.
    pub fn ack(&mut self, cumulative: u64, now: tokio::time::Instant) -> CreditStep {
        let c = cumulative.min(self.sent);
        if c > self.acked {
            self.acked = c;
            self.forgiven = false;
            if self.waiting() {
                // Progress: the client is draining, restart the stall clock.
                self.stalled_since = Some(now);
            }
        }
        let step = self.reopen();
        self.track_stall(now);
        step
    }

    /// `n` credited bytes will never reach the client (the writer dropped
    /// them, or they never made it into its queue): un-charge them, then
    /// carry on as for an ack — the window may have just reopened.
    pub fn refund(&mut self, n: u64, now: tokio::time::Instant) -> CreditStep {
        // Never below what the client acked: it only acks delivered bytes.
        self.sent -= n.min(self.unacked());
        let step = self.reopen();
        self.track_stall(now);
        step
    }

    /// The user typed while this viewer is more than a window behind: they
    /// want the present, not the held backlog (the server-side twin of the
    /// client's `resync` on input). The held output becomes a snapshot.
    pub fn skip_on_input(&mut self, user: bool, now: tokio::time::Instant) {
        // Emulator replies (for example cursor reports) are not a request to
        // interrupt a backlog; only explicit typing may discard held output.
        if user && !self.held.is_empty() {
            self.held = bytes::BytesMut::new();
            self.skipped = true;
            self.track_stall(now);
        }
    }

    /// A snapshot just went out (lag / client resync / revive / request): it
    /// already reflects everything held here — sending that after it would
    /// double-apply it.
    pub fn superseded(&mut self) {
        self.held = bytes::BytesMut::new();
        self.skipped = false;
        self.stalled_since = None;
        self.forgiven = false;
    }

    /// No `ack` progress for [`FLOW_AUTO_RESUME`] while output waits.
    pub fn stall_deadline(&self) -> Option<tokio::time::Instant> {
        self.stalled_since.map(|t| t + FLOW_AUTO_RESUME)
    }

    /// The stall deadline passed: the client's renderer is wedged (a blocked
    /// main thread, a napped or hidden window) and whatever is held is going
    /// stale. Drop it and owe the client ONE snapshot once it has drained to a
    /// quarter window — exactly the overflow path. The window is NOT reopened:
    /// `acked` stays truthful, so however long or often the client stalls it
    /// never has more than `window` unacknowledged bytes (r3-10-07: this used
    /// to set `acked = sent` and send up to another window per 2 s stall,
    /// piling megabytes into a renderer that could not parse them).
    ///
    /// No deadlock: a live client acks everything it parses AND everything it
    /// drops (termFlow.ts), and the unreported remainder is < an ack step ≤
    /// `window / 4`, so its acks always bring the gate to the snapshot. Only a
    /// client that stops executing waits — and it is sent nothing meanwhile.
    pub fn forgive(&mut self) {
        self.held = bytes::BytesMut::new();
        self.skipped = true;
        self.stalled_since = None;
        self.forgiven = true;
    }
}

/// Carry out a [`CreditStep`] on the socket. `Err` = the socket is gone.
async fn apply_credit_step(
    step: CreditStep,
    conn: &mut TerminalConn,
) -> std::result::Result<(), ()> {
    match step {
        CreditStep::Idle => Ok(()),
        CreditStep::Send(bytes) => match conn.out_tx.try_send(OutFrame {
            gen: conn.snap_gen,
            bytes,
            credited: conn.credit.is_some(),
        }) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(frame)) => {
                // Charged but never queued: hand the credit back (the
                // snapshot below supersedes these bytes for the client).
                if frame.credited {
                    conn.refund.add(frame.bytes.len() as u64);
                }
                if let Some(h) = conn.handle.as_ref().cloned() {
                    conn.start_snapshot_with_handle(
                        h,
                        shallow_resync_lines(conn.history),
                        false,
                        None,
                    );
                }
                Ok(())
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(()),
        },
        CreditStep::Resync => {
            if let Some(h) = conn.handle.as_ref().cloned() {
                conn.start_snapshot_with_handle(h, shallow_resync_lines(conn.history), false, None);
            }
            Ok(())
        }
    }
}

/// The `search_result` reply. Built with serde_json: matched lines are
/// ANSI-stripped but keep tabs, BEL, backspace and other C0 bytes, which JSON
/// forbids raw — the old hand-rolled escaper emitted them verbatim, the
/// client's `JSON.parse` threw, and the find bar spun on "…" forever (SA-11).
/// `{"type":"probe_ack","id":N,"echo":{last_ms,avg_ms,max_ms,samples}|null}`.
fn probe_ack_frame(id: u64, echo: Option<otto_pty::EchoStats>) -> String {
    serde_json::json!({ "type": "probe_ack", "id": id, "echo": echo }).to_string()
}

fn search_result_frame(query: &str, matches: Vec<(usize, String)>) -> String {
    let matches: Vec<serde_json::Value> = matches
        .into_iter()
        .map(|(line, text)| serde_json::json!({ "line": line, "text": text }))
        .collect();
    serde_json::json!({
        "type": "search_result",
        "query": query,
        "matches": matches,
    })
    .to_string()
}

/// Maximum number of matches returned per `Search` request.
const MAX_SEARCH_RESULTS: usize = 200;

/// Default scrollback depth used for server-initiated snapshot pushes (dead
/// session revival, lagged-stream resync) and for a `lines: 0` request. Full
/// emulator depth: clients rebuild from snapshots, so anything less silently
/// truncates the user's visible scrollback.
const DEFAULT_ATTACH_HISTORY_LINES: usize = otto_pty::EMULATOR_SCROLLBACK_LINES;

/// The history depth a `scrollback`/`resync` request asks for: `0` means the
/// full retained depth; anything larger than the emulator keeps is clamped.
fn requested_history(lines: usize) -> usize {
    if lines == 0 {
        DEFAULT_ATTACH_HISTORY_LINES
    } else {
        lines.min(DEFAULT_ATTACH_HISTORY_LINES)
    }
}

/// Fast-path history depth for resyncs (lag, credit overflow, `pause`/`resume`,
/// `resync`) and `viewport_only` requests: capped at `SHALLOW_MIRROR_SCROLLBACK`
/// so `ottod` serves straight from its in-memory `Mirror` with zero `pty-holder`
/// IPC (~8–25 KB, <0.5 ms).
fn shallow_resync_lines(requested: usize) -> usize {
    requested.min(otto_pty::SHALLOW_MIRROR_SCROLLBACK)
}

/// Resolve the snapshot depth for a `scrollback` request. When `viewport_only`
/// is set, `0` yields a 0-line screen-only repaint (never expanded to 4,000)
/// and any larger depth is clamped to `SHALLOW_MIRROR_SCROLLBACK`.
fn requested_snapshot_lines(lines: usize, viewport_only: bool) -> usize {
    if viewport_only {
        shallow_resync_lines(lines)
    } else {
        requested_history(lines)
    }
}

/// Fixed first subprotocol the browser offers alongside the token; the gate
/// echoes it back on a successful upgrade so the handshake completes. Mirrors
/// the same constant in `otto-server`'s `ws_events.rs`.
const BEARER_SUBPROTOCOL: &str = "otto-bearer";

/// Extract the bearer token from a `Sec-WebSocket-Protocol: otto-bearer, <token>`
/// request header. Returns `None` when the header is absent or not in that form.
fn token_from_subprotocol(headers: &HeaderMap) -> Option<String> {
    let raw = headers
        .get(axum::http::header::SEC_WEBSOCKET_PROTOCOL)?
        .to_str()
        .ok()?;
    // The header is a comma-separated list; the browser sends the fixed marker
    // first and the token second.
    let mut parts = raw.split(',').map(str::trim);
    if parts.next()? != BEARER_SUBPROTOCOL {
        return None;
    }
    let token = parts.next()?;
    (!token.is_empty()).then(|| token.to_string())
}

/// Build the standalone terminal-WS router (carries its own state).
///
/// The route is layered with [`ws_auth_gate`]: token validation, session
/// lookup, and owner-or-admin check all run BEFORE axum attempts the WS
/// upgrade, so a forbidden caller receives a plain 403 JSON response without
/// the connection ever being promoted to WebSocket.
pub fn ws_router(authenticator: Arc<dyn TokenAuthenticator>, ctx: Arc<dyn SessionsCtx>) -> Router {
    let state = WsState {
        auth: authenticator,
        ctx,
    };
    Router::new()
        .route("/ws/term/{session_id}", get(term_ws))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            ws_auth_gate,
        ))
        .with_state(state)
}

/// HTTP status for a failed session lookup on attach (review S1-26): only a
/// row that is really gone is 404 ("session gone" — the client stops
/// reconnecting). A transient DB error (busy, pool timeout) is 503, so the
/// client retries instead of declaring a live session dead.
fn lookup_failure_status(e: &Error) -> StatusCode {
    match e {
        Error::NotFound(_) => StatusCode::NOT_FOUND,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

fn problem(status: StatusCode, e: &Error) -> Response {
    if matches!(e, Error::Internal(_)) {
        tracing::error!("ws terminal error: {e}");
    }
    let body = Problem {
        code: e.code().to_string(),
        message: e.public_message(),
    };
    (status, Json(body)).into_response()
}

/// Route-layer middleware: authenticate the token (from `Sec-WebSocket-Protocol`),
/// look up the session, and enforce the owner-or-admin gate (#L9).
///
/// The token travels ONLY as `Sec-WebSocket-Protocol: otto-bearer, <token>`
/// (Task 1.10), which keeps it out of the URL (logged everywhere); the upgrade
/// response echoes `otto-bearer` back. The legacy `?token=` query fallback is
/// gone (S11-312) — a request carrying only that is a 401.
///
/// On success, inserts [`AuthUser`] and [`CanInput`] extensions so `term_ws`
/// can read them. On failure, returns a 401/403/404
/// JSON problem BEFORE the WebSocket upgrade extractor runs — this is the
/// property the isolation tests rely on.
///
/// Rate limiting (Task 1.8, S8-02): the token is authenticated FIRST and a
/// valid one always passes. A failed auth records a failure against the
/// tunnel-aware client IP and, once that IP is locked, is answered 429 instead
/// of 401. Store errors (`Internal`) are 503 and never counted.
async fn ws_auth_gate(
    State(st): State<WsState>,
    Path(session_id): Path<Id>,
    mut req: Request,
    next: Next,
) -> Response {
    // 0. The client IP: the host guard's tunnel-aware [`share_throttle::ClientIp`]
    //    when present, else the raw `ConnectInfo` peer (absent only in unit-test
    //    harnesses that wire neither).
    let peer_ip = share_throttle::client_ip(req.extensions());

    // 1. Token source (Task 1.10 / S11-312): the subprotocol only.
    let token = match token_from_subprotocol(req.headers()) {
        Some(t) => t,
        None => return problem(StatusCode::UNAUTHORIZED, &Error::Unauthorized),
    };

    // 2. Token auth FIRST (S8-02 / S1-05). A token that verifies is never
    //    refused by the lockout: on the desktop (and behind a tunnel without
    //    `CF-Connecting-IP`) every client shares 127.0.0.1, so a lock checked
    //    before auth let any web page — or a stale-token reconnect loop — keep
    //    every terminal from attaching. Tokens are 256-bit; the lockout only
    //    ever needs to slow down guesses, so it gates failures alone.
    let auth = match st.auth.authenticate(&token).await {
        Ok(auth) => auth,
        // A store hiccup is not a guess: never counted, never a lockout.
        Err(e @ Error::Internal(_)) => return problem(StatusCode::SERVICE_UNAVAILABLE, &e),
        Err(_) => {
            if let Some(ip) = peer_ip {
                if let Err(locked) = share_throttle::global().check(ip) {
                    let secs = locked.retry_after.as_secs().max(1);
                    let body = otto_core::api::Problem {
                        code: "too_many_requests".to_string(),
                        message: "too many failed share-token attempts; try again later"
                            .to_string(),
                    };
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", secs.to_string())],
                        Json(body),
                    )
                        .into_response();
                }
                share_throttle::global().record_failure(ip);
            }
            return problem(StatusCode::UNAUTHORIZED, &Error::Unauthorized);
        }
    };
    // 2. Session lookup.
    let session = match st.ctx.manager().get(&session_id).await {
        Ok(s) => s,
        Err(e) => return problem(lookup_failure_status(&e), &e),
    };

    // 2b. Agent-credential confinement. This root-mounted route never passes
    // the `/api/v1` feature guard, so the agent-token rules are applied here.
    let agent_input = match agent_attach_rule(&auth, &session) {
        Ok(allowed) => allowed,
        Err(e) => return problem(StatusCode::FORBIDDEN, &e),
    };
    // Carry only authenticated, non-impersonated phone identity into the
    // attached-viewer guard. Admin access to another user's session does
    // not put that session in the phone owner's revoke preview.
    let viewer_device_id = auth.device_id.clone().filter(|_| {
        auth.is_human()
            && auth.real_user.id == auth.effective_user.id
            && session.created_by == auth.real_user.id
    });
    // Authorize attach against the effective user (== real for a normal token);
    // the owner-or-admin gate below runs on the effective identity.
    let device_id = auth.device_id.clone();
    let managed_session_id = auth.managed_session_id.clone();
    let user = auth.effective_user;

    // 3. Authorize the attach + decide write capability. Two disjoint paths:
    //
    //  - **Scoped (share-link) token** (`scope == Some`): the scope IS the
    //    authority, so the owner-or-admin gate is BYPASSED. The single guarantee
    //    a share carries is its one pinned `session_id`, so the path id MUST
    //    equal `scope.session_id` (a share for S1 must never attach to S2, even
    //    if the same owner created S2) → otherwise 403, no upgrade. Write
    //    capability is the share's capped role: `Editor` may type/resize, a
    //    `Viewer` share is strictly read-only. The workspace-role probe is
    //    ignored entirely (the synthetic share principal holds no membership).
    //
    //  - **Unscoped token** (`scope == None`): unchanged behaviour — the
    //    owner-or-admin gate (#L9) plus the Editor probe for write capability.
    let scoped = auth.scope.is_some();
    let can_input = match auth.scope {
        Some(scope) => {
            if scope.session_id != session_id {
                return problem(
                    StatusCode::FORBIDDEN,
                    &Error::Forbidden("share token is scoped to a different session".into()),
                );
            }
            // EMAIL-OTP GATE (mobile plan Task 7.3). A share locked to a recipient
            // email may NOT attach until the guest redeems the emailed OTP via
            // `POST /api/v1/share/verify` — and once verified, only inside the
            // ≤12h window. `otp_pending` captures both: it is `true` while the
            // code is unredeemed AND once the `max_expires_at` window has elapsed,
            // so this single check rejects an unverified OR an expired-window share
            // before the WS upgrade. Fail closed (no socket for a leaked link).
            if scope.otp_pending {
                return problem(
                    StatusCode::FORBIDDEN,
                    &Error::Forbidden(
                        "share requires email-OTP verification before attaching".into(),
                    ),
                );
            }
            scope.role == WorkspaceRole::Editor
        }
        None => {
            // Require active workspace membership (Viewer+) before owner-or-admin
            // so a creator removed from a workspace cannot attach via WS.
            if let Err(e) = st
                .ctx
                .roles()
                .check(&user, &session.workspace_id, WorkspaceRole::Viewer)
                .await
            {
                return problem(StatusCode::FORBIDDEN, &e);
            }
            // Owner-or-admin gate (#L9): only the creator, a workspace Admin, or
            // root may attach. Workspace Viewers/Editors who are not the owner
            // are refused here, before the WS upgrade.
            if !session_owner_or_admin(st.ctx.roles().as_ref(), &user, &session).await {
                return problem(
                    StatusCode::FORBIDDEN,
                    &Error::Forbidden("not the session owner or a workspace admin".into()),
                );
            }
            // Write capability (owner/ws-admin/root all pass the Editor check; a
            // viewer-owner would fail it and stay read-only — unchanged).
            st.ctx
                .roles()
                .check(&user, &session.workspace_id, WorkspaceRole::Editor)
                .await
                .is_ok()
        }
    } && agent_input;

    if let Err(e) = st.ctx.check_resource(&user, &session).await {
        return problem(StatusCode::FORBIDDEN, &e);
    }

    // Propagate auth results and the already-loaded session row to the handler
    // via extensions so `term_ws` and `serve_terminal` do not repeat the DB
    // lookup or auth checks that just succeeded before the upgrade.
    req.extensions_mut().insert(LiveTerminalAuth {
        user: user.clone(),
        viewer_device_id,
        scoped,
        device_id,
        managed_session_id,
        token,
        auth: st.auth.clone(),
    });
    req.extensions_mut().insert(AuthUser(user));
    req.extensions_mut().insert(CanInput(can_input));
    req.extensions_mut().insert(LoadedSession(session));

    next.run(req).await
}

/// Agent-credential confinement for the terminal socket. The `/api/v1` feature
/// guard confines agent tokens (MCP-only, read-only sessions), but `/ws/term`
/// is root-mounted and a WS upgrade is a GET, so those rules are restated here:
///
/// - an MCP-restricted token (external `.mcp.json` or a session's internal MCP
///   credential) never attaches to a terminal;
/// - an Otto-minted agent-session token (`managed_session_id`) may attach only
///   to its OWN session — never type into another terminal of its owner;
/// - a read-only session (`meta.read_only = true`) gets a view-only socket.
///
/// `Ok(input_allowed)` caps the caller's write capability; `Err` is a 403.
fn agent_attach_rule(
    auth: &otto_core::auth::AuthContext,
    session: &otto_core::domain::Session,
) -> otto_core::Result<bool> {
    if auth.mcp_only {
        return Err(Error::Forbidden(
            "mcp-restricted token cannot attach to a terminal".into(),
        ));
    }
    let Some(own) = auth.managed_session_id.as_ref() else {
        return Ok(true);
    };
    if *own != session.id {
        return Err(Error::Forbidden(
            "an agent session token may only attach to its own session".into(),
        ));
    }
    Ok(session
        .meta
        .get("read_only")
        .and_then(serde_json::Value::as_bool)
        != Some(true))
}

/// Newtype extension carrying the write-capability flag set by [`ws_auth_gate`].
#[derive(Clone, Copy)]
struct CanInput(bool);

/// Newtype extension carrying the [`Session`] loaded by [`ws_auth_gate`] so
/// `term_ws` and `serve_terminal` reuse it instead of re-querying SQLite.
#[derive(Clone)]
struct LoadedSession(otto_core::domain::Session);

#[derive(Clone)]
struct LiveTerminalAuth {
    viewer_device_id: Option<Id>,
    scoped: bool,
    device_id: Option<Id>,
    managed_session_id: Option<Id>,
    user: otto_core::domain::User,
    token: String,
    auth: Arc<dyn TokenAuthenticator>,
}
impl LiveTerminalAuth {
    async fn check(
        &self,
        ctx: &dyn SessionsCtx,
        session: &otto_core::domain::Session,
    ) -> otto_core::Result<bool> {
        let auth = self.auth.authenticate(&self.token).await?;
        if auth.effective_user.id != self.user.id || auth.mcp_only {
            return Err(Error::Unauthorized);
        }
        let agent_input = agent_attach_rule(&auth, session)?;
        let can_input = if let Some(scope) = auth.scope {
            if scope.session_id != session.id || scope.otp_pending {
                return Err(Error::Unauthorized);
            }
            scope.role == WorkspaceRole::Editor
        } else {
            if !session_owner_or_admin(ctx.roles().as_ref(), &auth.effective_user, session).await {
                return Err(Error::Forbidden("session access revoked".into()));
            }
            ctx.roles()
                .check(
                    &auth.effective_user,
                    &session.workspace_id,
                    WorkspaceRole::Editor,
                )
                .await
                .is_ok()
        } && agent_input;
        ctx.check_resource(&auth.effective_user, session).await?;
        Ok(can_input)
    }
}

async fn term_ws(
    ws: WebSocketUpgrade,
    Path(session_id): Path<Id>,
    State(st): State<WsState>,
    axum::Extension(live_auth): axum::Extension<LiveTerminalAuth>,
    axum::Extension(CanInput(can_input)): axum::Extension<CanInput>,
    axum::Extension(LoadedSession(session)): axum::Extension<LoadedSession>,
    Query(attach): Query<AttachQuery>,
) -> Response {
    let view_only = attach.view_only();
    let client_label = attach.sanitized_label();
    // Auth, owner-gate, and session lookup were already enforced by ws_auth_gate.
    // Echo `otto-bearer` (the only way a token arrives — Task 1.10 /
    // S11-312) so the browser completes the handshake.
    ws.protocols([BEARER_SUBPROTOCOL])
        .on_upgrade(move |socket| async move {
            serve_terminal(
                socket,
                st.ctx,
                session_id,
                session,
                can_input,
                view_only,
                client_label,
                live_auth,
            )
            .await;
        })
}

/// Maximum bytes merged into a single WebSocket binary frame during burst coalescing.
const COALESCE_MAX_BYTES: usize = 64 * 1024;
/// Adaptive burst-coalescing window when output is actively streaming.
const COALESCE_WINDOW: Duration = Duration::from_millis(4);
/// Chunks at or below this size after an idle gap are treated as interactive
/// keystroke echoes and flushed immediately with zero coalescing delay.
const COALESCE_ECHO_BYTES: usize = 64;
/// Minimum quiet gap before a small chunk is considered a fresh interactive echo.
const COALESCE_IDLE_GAP: Duration = Duration::from_millis(20);
/// DEC Mode 2026 synchronized-output end marker: flush immediately when seen.
const SYNC_OUTPUT_END: &[u8] = b"\x1b[?2026l";

/// Receive the next live output chunk, pending forever without a handle.
/// Coalesce back-to-back broadcast chunks into one WS frame up to 64 KiB.
/// A lone chunk (the common case) is returned as-is with zero copy.
/// If `try_recv()` observes `TryRecvError::Lagged(n)`, Tokio advances the
/// receiver past the dropped chunks — surface `Err(n)` so the caller triggers
/// a full snapshot resync instead of silently corrupting the TUI screen.
pub fn coalesce_burst(
    first: Bytes,
    rx: &mut broadcast::Receiver<Bytes>,
) -> std::result::Result<Bytes, u64> {
    match rx.try_recv() {
        Ok(more) => {
            let mut buf = bytes::BytesMut::with_capacity(first.len() + more.len());
            buf.extend_from_slice(&first);
            buf.extend_from_slice(&more);
            // Cap at ~64 KiB to bound latency.
            while buf.len() < COALESCE_MAX_BYTES {
                match rx.try_recv() {
                    Ok(more) => buf.extend_from_slice(&more),
                    Err(broadcast::error::TryRecvError::Lagged(n)) => return Err(n),
                    Err(
                        broadcast::error::TryRecvError::Empty
                        | broadcast::error::TryRecvError::Closed,
                    ) => break,
                }
            }
            Ok(buf.freeze())
        }
        Err(broadcast::error::TryRecvError::Lagged(n)) => Err(n),
        Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
            Ok(first)
        }
    }
}

/// Adaptive 4 ms output burst coalescing for `serve_terminal`: drains any
/// immediately queued chunks first, flushes small single-keystroke echoes
/// after idle and DEC 2026 sync-end frames immediately, and otherwise gathers
/// rapid streaming bursts for up to 4 ms or 64 KiB into one WS binary frame.
async fn coalesce_burst_adaptive(
    first: Bytes,
    rx: &mut broadcast::Receiver<Bytes>,
    idle_before_chunk: bool,
) -> std::result::Result<Bytes, u64> {
    let drained = coalesce_burst(first, rx)?;
    if drained.len() >= COALESCE_MAX_BYTES
        || drained.ends_with(SYNC_OUTPUT_END)
        || (idle_before_chunk && drained.len() <= COALESCE_ECHO_BYTES)
    {
        return Ok(drained);
    }

    let deadline = tokio::time::Instant::now() + COALESCE_WINDOW;
    let mut buf: Option<bytes::BytesMut> = None;
    loop {
        let cur_len = buf.as_ref().map_or(drained.len(), |b| b.len());
        if cur_len >= COALESCE_MAX_BYTES {
            break;
        }
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Ok(more)) => {
                let b = buf.get_or_insert_with(|| {
                    let mut m = bytes::BytesMut::with_capacity(
                        (drained.len() + more.len()).min(COALESCE_MAX_BYTES),
                    );
                    m.extend_from_slice(&drained);
                    m
                });
                b.extend_from_slice(&more);
                while b.len() < COALESCE_MAX_BYTES {
                    match rx.try_recv() {
                        Ok(extra) => b.extend_from_slice(&extra),
                        Err(broadcast::error::TryRecvError::Lagged(n)) => return Err(n),
                        Err(
                            broadcast::error::TryRecvError::Empty
                            | broadcast::error::TryRecvError::Closed,
                        ) => break,
                    }
                }
                if b.ends_with(SYNC_OUTPUT_END) {
                    break;
                }
            }
            Ok(Err(broadcast::error::RecvError::Lagged(n))) => return Err(n),
            Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => break,
        }
    }
    Ok(match buf {
        Some(b) => b.freeze(),
        None => drained,
    })
}

async fn next_output(
    rx: &mut Option<broadcast::Receiver<Bytes>>,
) -> Result<Bytes, broadcast::error::RecvError> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

/// Wait for the child exit code, pending forever without a handle.
async fn next_exit(rx: &mut Option<watch::Receiver<Option<i32>>>) -> i32 {
    match rx {
        Some(r) => match crate::manager::wait_exit_code(r).await {
            Some(code) => code,
            None => std::future::pending().await,
        },
        None => std::future::pending().await,
    }
}

/// Wait for the next spawn watch tick on an exited session.
async fn next_spawn(rx: &mut watch::Receiver<u64>) {
    if rx.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Swap a terminal viewer onto the session's CURRENT live PTY when its old
/// process exited and another caller respawned it. Swaps `handle`/`exit_rx`
/// immediately and schedules the atomic snapshot off-loop so the socket keeps
/// reading input/acks without stalling.
fn start_revive(
    ctx: &dyn SessionsCtx,
    session_id: &Id,
    handle: &mut Option<Arc<PtyHandle>>,
    out_rx: &mut Option<broadcast::Receiver<Bytes>>,
    exit_rx: &mut Option<watch::Receiver<Option<i32>>>,
) -> Option<Arc<PtyHandle>> {
    let fresh = ctx.manager().live_handle(session_id)?;
    if handle.as_ref().is_some_and(|old| Arc::ptr_eq(old, &fresh)) {
        return None;
    }
    *exit_rx = Some(fresh.on_exit());
    *out_rx = None;
    *handle = Some(Arc::clone(&fresh));
    Some(fresh)
}

/// Await the next capability verdict from the off-loop re-auth task.
/// `Some(can_input)` is a fresh (monotonically narrowing) capability;
/// `None` means the task returned — access was revoked or the session row is
/// gone — and this viewer must be evicted. Mirrors the other `next_*` helpers:
/// the receiver borrow stays INSIDE the future, so the `select!` arm may touch
/// the receiver again in its handler.
async fn next_can_input(rx: &mut watch::Receiver<bool>) -> Option<bool> {
    match rx.changed().await {
        Ok(()) => Some(*rx.borrow_and_update()),
        Err(_) => None,
    }
}

/// Periodic re-authorization for one attached terminal, run OFF the socket's
/// `select!` loop so no arm of that loop ever awaits SQLite (investigation H2).
///
/// It owns the `can_input` watch and publishes each pass's raw verdict; every
/// subscribed socket narrows its own capability with it monotonically (a
/// share downgraded mid-connection loses input and can never regain it,
/// exactly as the old inline check did). Production sockets share one pass
/// per token + session ([`shared_reauth`]); this wrapper is the unshared form.
/// Revocation is signalled by RETURNING: dropping `can_tx` closes the channel,
/// which the select loop reads as "evict this viewer". The task also stops the
/// moment the socket goes away (`can_tx.closed()`), so a detached session never
/// leaves a timer — or a DB query — behind.
#[cfg(test)]
async fn reauth_loop(
    ctx: Arc<dyn SessionsCtx>,
    session_id: Id,
    live_auth: LiveTerminalAuth,
    can_tx: watch::Sender<bool>,
    period: Duration,
) {
    let initial_generation = otto_rbac::tokens::revocation_generation();
    reauth_loop_shared(
        ctx,
        session_id,
        live_auth,
        can_tx,
        period,
        None,
        initial_generation,
    )
    .await;
}

/// Key of one shared re-auth pass: the verdict is a pure function of the
/// token and the session (and the cadence decides how stale it may get), so
/// every socket presenting the same token to the same session can share it.
type ReauthKey = (Id, String, Duration);

/// One running re-auth pass per [`ReauthKey`] (perf 01 F8). A pane, its
/// tile in the overview and a parked copy of it used to run three identical
/// SQLite passes every 5 s; now they subscribe to one.
static SHARED_REAUTH: LazyLock<dashmap::DashMap<ReauthKey, (u64, watch::Sender<bool>)>> =
    LazyLock::new(dashmap::DashMap::new);

/// Subscribe this socket to the shared re-auth pass for its token +
/// session, starting one when none runs. The watch carries the latest raw
/// verdict (`true` = may input); each socket narrows its own capability
/// with it, so sharing never widens what any one socket may do. The channel
/// closing still means "revoked: evict".
fn shared_reauth(
    ctx: &Arc<dyn SessionsCtx>,
    session_id: &Id,
    live_auth: LiveTerminalAuth,
    period: Duration,
) -> watch::Receiver<bool> {
    static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let key: ReauthKey = (session_id.clone(), live_auth.token.clone(), period);
    match SHARED_REAUTH.entry(key.clone()) {
        dashmap::mapref::entry::Entry::Occupied(e) => e.get().1.subscribe(),
        dashmap::mapref::entry::Entry::Vacant(v) => {
            let (tx, rx) = watch::channel(true);
            let generation = GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let initial_generation = otto_rbac::tokens::revocation_generation();
            v.insert((generation, tx.clone()));
            tokio::spawn(reauth_loop_shared(
                ctx.clone(),
                session_id.clone(),
                live_auth,
                tx,
                period,
                Some((key, generation)),
                initial_generation,
            ));
            rx
        }
    }
}

/// Drop this pass's registry entry: unconditionally on revocation (sockets
/// that arrive later must start a fresh check, not join a dying one), or —
/// `only_if_unwatched` — only while nobody is subscribed, decided under the
/// map's shard lock so a socket joining at that instant keeps the pass alive.
fn unregister_reauth(
    shared: &Option<(ReauthKey, u64)>,
    can_tx: &watch::Sender<bool>,
    only_if_unwatched: bool,
) -> bool {
    let Some((key, generation)) = shared else {
        return true;
    };
    SHARED_REAUTH
        .remove_if(key, |_, (g, _)| {
            *g == *generation && (!only_if_unwatched || can_tx.receiver_count() == 0)
        })
        .is_some()
        || !SHARED_REAUTH.get(key).is_some_and(|e| e.0 == *generation)
}

async fn reauth_loop_shared(
    ctx: Arc<dyn SessionsCtx>,
    session_id: Id,
    live_auth: LiveTerminalAuth,
    can_tx: watch::Sender<bool>,
    period: Duration,
    shared: Option<(ReauthKey, u64)>,
    mut seen_generation: u64,
) {
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await; // consume the immediate first tick — attach just authorized
    let mut last_check = std::time::Instant::now();
    loop {
        tokio::select! {
            _ = can_tx.closed() => {
                // Every socket left. Stop — unless one joined just now.
                if unregister_reauth(&shared, &can_tx, true) {
                    return;
                }
                continue;
            }
            _ = tick.tick() => {}
        }
        let generation = otto_rbac::tokens::revocation_generation();
        if generation == seen_generation && last_check.elapsed() < REAUTH_FALLBACK_INTERVAL {
            continue;
        }
        let started = std::time::Instant::now();
        let current = match ctx.manager().get(&session_id).await {
            Ok(current) => current,
            // A transient store error (SQLITE_BUSY, pool timeout) is not a
            // revocation: keep the last verdict and look again next tick.
            Err(Error::Internal(_)) => continue,
            Err(_) => {
                unregister_reauth(&shared, &can_tx, false);
                return;
            }
        };
        let get_ms = started.elapsed().as_millis() as u64;
        let verdict = live_auth.check(ctx.as_ref(), &current).await;
        let elapsed = started.elapsed();
        if elapsed > REAUTH_SLOW {
            tracing::warn!(
                session = %session_id,
                elapsed_ms = elapsed.as_millis() as u64,
                get_ms,
                "terminal ws: auth re-check slow"
            );
        }
        match verdict {
            // The raw verdict; each socket narrows its own capability with
            // it (capability only ever narrows for a live connection).
            Ok(allowed) => {
                seen_generation = generation;
                last_check = std::time::Instant::now();
                can_tx.send_if_modified(|cur| {
                    let changed = allowed != *cur;
                    *cur = allowed;
                    changed
                });
            }
            // Transient (DB busy / pool timeout): keep the last verdict, retry
            // next tick. Only a definite auth/authz failure evicts.
            Err(Error::Internal(_)) => continue,
            Err(_) => {
                // Access revoked mid-connection: evict THIS viewer only (S1-01).
                // The session itself is never killed from here — a share or
                // impersonation token resolves to the OWNER, so "the revoked
                // user created it" used to take the owner's live agent down when
                // a guest's share lapsed, an impersonation expired, or the owner
                // logged out on another device.
                unregister_reauth(&shared, &can_tx, false);
                return;
            }
        }
    }
}

/// Wait for the per-session forced-disconnect signal. `Ok` (fired) and `Lagged`
/// both mean "evict"; `Closed` (the sender was dropped without ever firing,
/// e.g. the session row was removed) clears the receiver and pends forever so
/// this branch stops competing in the `select!` without busy-looping.
async fn next_evict(rx: &mut Option<broadcast::Receiver<()>>) {
    match rx {
        Some(r) => match r.recv().await {
            Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => {
                *rx = None;
                std::future::pending().await
            }
        },
        None => std::future::pending().await,
    }
}

/// Bytes of keystrokes / pastes one connection may have queued for the PTY
/// (perf 01 N7). Past this further `input` frames are deferred in order on
/// the socket loop ([`DeferredInput`]) instead of dropped. Bounded by bytes,
/// not frames: 256 one-byte keystrokes behind a slow child used to overflow a
/// frame-count queue and lose the rest of the line.
const INPUT_BUDGET_BYTES: usize = 1024 * 1024;

/// Bytes of `input` frames the socket loop holds back while the budget above
/// is full (perf3 R6). Below it the loop keeps READING client frames, so
/// `ack` / `resize` / `probe` still land and output keeps flowing while a
/// child is not reading its tty; only past it does the loop stop reading
/// (TCP backpressure to the sender, nothing dropped).
const INPUT_DEFER_BYTES: usize = 1024 * 1024;

/// Upper bound on one coalesced PTY write: the writer joins consecutive
/// queued frames of the same kind up to this many bytes per `human_input`.
const INPUT_COALESCE_BYTES: usize = 64 * 1024;

/// One queued `input` frame. `cost` is the budget it holds (released after
/// the write); `prev_owner` is the size owner its optimistic authority claim
/// replaced (user typing only), restored if the write fails.
struct InputJob {
    bytes: Vec<u8>,
    user: bool,
    cost: u32,
    prev_owner: Option<u64>,
    ack_seq: Option<u64>,
    /// Set on non-final chunks of a payload split across `INPUT_COALESCE_BYTES`
    /// so an earlier chunk failure prevents falsely acking the trailing chunk.
    split_seq: Option<u64>,
}

/// Confirmed exact sequence IDs delivered by one PTY write flush (OT-05.01).
#[derive(Debug, Clone, PartialEq, Eq)]
struct InputAckPayload {
    seq: u64,
    seqs: Vec<u64>,
    bytes: usize,
}

/// Outcome of one input writer flush: confirmed exact `seqs` + byte count when
/// the client tagged its input with `seq` (OT-05.01), or an error carrying any
/// failed `seqs` so the client keeps them recoverable across later acks.
#[derive(Debug, Clone, PartialEq, Eq)]
enum InputWriteOutcome {
    Ok(Option<InputAckPayload>),
    Err { message: String, seqs: Vec<u64> },
}

/// Per-connection input queue (perf 01 F10 + N7): `input` frames are written
/// to the PTY in order on their own task, off the socket's `select!` loop, so
/// a paste into a TUI that is slow to read its tty no longer freezes output.
/// The queue never drops: it is bounded by [`INPUT_BUDGET_BYTES`], and a frame
/// that does not fit waits in the loop's [`DeferredInput`].
struct InputQueue {
    tx: tokio::sync::mpsc::UnboundedSender<InputJob>,
    budget: Arc<tokio::sync::Semaphore>,
    /// Shared with the writer task: once cleared, queued input is DISCARDED
    /// instead of written (review S1-25). Up to the whole byte budget could
    /// sit queued when re-auth narrowed `can_input` or evicted the viewer,
    /// and the writer used to deliver all of it afterwards.
    allowed: Arc<std::sync::atomic::AtomicBool>,
}

impl InputQueue {
    /// This connection lost input authority (re-auth narrowed it, or the
    /// viewer is being evicted): drop everything still queued.
    fn revoke(&self) {
        self.allowed
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// Budget a frame of `len` bytes holds. A frame larger than the whole
    /// budget holds all of it (it waits for an empty queue, then goes alone).
    fn cost(len: usize) -> u32 {
        len.clamp(1, INPUT_BUDGET_BYTES) as u32
    }

    /// A job for one `input` frame, holding no budget yet.
    fn job_with_seq(
        bytes: Vec<u8>,
        user: bool,
        prev_owner: Option<u64>,
        ack_seq: Option<u64>,
    ) -> InputJob {
        InputJob {
            cost: Self::cost(bytes.len()),
            bytes,
            user,
            prev_owner,
            ack_seq,
            split_seq: None,
        }
    }

    /// Queue a frame if its budget is free now; `Err` hands it back. (The
    /// socket loop goes through [`DeferredInput::push`], which keeps order.)
    #[cfg(test)]
    fn try_push(
        &self,
        bytes: Vec<u8>,
        user: bool,
        prev_owner: Option<u64>,
    ) -> Result<(), InputJob> {
        self.try_queue(Self::job_with_seq(bytes, user, prev_owner, None))
    }

    /// [`InputQueue::try_push`] for a job that is already built.
    fn try_queue(&self, job: InputJob) -> Result<(), InputJob> {
        match self.budget.try_acquire_many(job.cost) {
            Ok(permit) => {
                permit.forget();
                self.send(job);
                Ok(())
            }
            Err(_) => Err(job),
        }
    }

    /// Wait until `cost` bytes of budget are free and take them. Cancel-safe
    /// (a dropped wait holds nothing), so it can sit in a `select!` arm.
    async fn reserve(budget: Arc<tokio::sync::Semaphore>, cost: u32) {
        if let Ok(permit) = budget.acquire_many_owned(cost).await {
            permit.forget();
        }
    }

    /// Hand a job whose budget is already reserved to the writer.
    fn send(&self, job: InputJob) {
        // Fails only once the writer task ended (connection teardown).
        let _ = self.tx.send(job);
    }
}

/// `input` frames waiting for [`InputQueue`] budget, in arrival order (perf3
/// R6). The socket loop used to park ONE such frame and stop reading the
/// socket until it fit — which also stopped reading `ack` frames, so once the
/// credit window ran out output stalled behind a child that was not reading
/// its stdin. Now the loop keeps reading: input frames queue here (bounded by
/// [`INPUT_DEFER_BYTES`]) while every other frame is handled as it arrives.
#[derive(Default)]
struct DeferredInput {
    jobs: std::collections::VecDeque<InputJob>,
    /// Payload bytes held in `jobs`.
    bytes: usize,
}

impl DeferredInput {
    /// Whether the loop may read client frames: until the deferred bytes
    /// reach their bound (then TCP backpressure, never a drop).
    fn reading(&self) -> bool {
        self.bytes < INPUT_DEFER_BYTES
    }

    /// Budget the oldest deferred frame needs, if any frame waits.
    fn front_cost(&self) -> Option<u32> {
        self.jobs.front().map(|j| j.cost)
    }

    /// Hand one `input` frame to the queue — behind anything already
    /// deferred, so order is kept — or defer it when the budget is full.
    /// Empty frames are ignored so 0-byte frames cannot grow `jobs` unboundedly
    /// without incrementing `self.bytes`.
    #[cfg(test)]
    fn push(&mut self, q: &InputQueue, bytes: Vec<u8>, user: bool, prev_owner: Option<u64>) {
        self.push_with_seq(q, bytes, user, prev_owner, None);
    }

    fn push_with_seq(
        &mut self,
        q: &InputQueue,
        bytes: Vec<u8>,
        user: bool,
        prev_owner: Option<u64>,
        ack_seq: Option<u64>,
    ) {
        if bytes.is_empty() {
            return;
        }
        if bytes.len() <= INPUT_COALESCE_BYTES {
            self.push_job(
                q,
                InputQueue::job_with_seq(bytes, user, prev_owner, ack_seq),
            );
            return;
        }
        let chunks: Vec<&[u8]> = bytes.chunks(INPUT_COALESCE_BYTES).collect();
        let last_idx = chunks.len().saturating_sub(1);
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let owner = if idx == 0 { prev_owner } else { None };
            // Emit the ack_seq only once the final chunk of this payload is written,
            // and tag earlier sub-chunks with `split_seq` so a partial failure
            // never produces a false confirmation for `ack_seq`.
            let seq = if idx == last_idx { ack_seq } else { None };
            let mut job = InputQueue::job_with_seq(chunk.to_vec(), user, owner, seq);
            if idx < last_idx {
                job.split_seq = ack_seq;
            }
            self.push_job(q, job);
        }
    }

    fn push_job(&mut self, q: &InputQueue, job: InputJob) {
        let job = if self.jobs.is_empty() {
            match q.try_queue(job) {
                Ok(()) => return,
                Err(job) => job,
            }
        } else {
            job
        };
        self.bytes += job.bytes.len();
        self.jobs.push_back(job);
    }

    /// The oldest frame's budget was just reserved ([`InputQueue::reserve`]
    /// with [`DeferredInput::front_cost`]): send it, then every frame behind
    /// it that fits now.
    fn release(&mut self, q: &InputQueue) {
        let Some(job) = self.jobs.pop_front() else {
            return;
        };
        self.bytes -= job.bytes.len();
        q.send(job);
        while let Some(job) = self.jobs.pop_front() {
            let len = job.bytes.len();
            if let Err(job) = q.try_queue(job) {
                self.jobs.push_front(job);
                break;
            }
            self.bytes -= len;
        }
    }
}

/// Spawn the writer behind an [`InputQueue`]. `write` delivers one (possibly
/// coalesced) chunk; `revert` undoes a failed chunk's optimistic size claim.
/// Each outcome is reported on the returned receiver (`Err` = the message for
/// the one-per-stretch `input_failed` notice). Ends when the queue is dropped.
#[cfg(test)]
fn spawn_input_queue<W, Fut, R>(
    write: W,
    revert: R,
) -> (
    InputQueue,
    tokio::sync::mpsc::Receiver<std::result::Result<(), String>>,
)
where
    W: Fn(Vec<u8>, bool) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = std::result::Result<(), String>> + Send,
    R: Fn(Option<u64>) + Send + 'static,
{
    let (q, mut inner_rx) = spawn_input_queue_with_ack(write, revert);
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        while let Some(res) = inner_rx.recv().await {
            let mapped = match res {
                InputWriteOutcome::Ok(_) => Ok(()),
                InputWriteOutcome::Err { message, .. } => Err(message),
            };
            if tx.send(mapped).await.is_err() {
                break;
            }
        }
    });
    (q, rx)
}

fn spawn_input_queue_with_ack<W, Fut, R>(
    write: W,
    revert: R,
) -> (InputQueue, tokio::sync::mpsc::Receiver<InputWriteOutcome>)
where
    W: Fn(Vec<u8>, bool) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = std::result::Result<(), String>> + Send,
    R: Fn(Option<u64>) + Send + 'static,
{
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<InputJob>();
    let budget = Arc::new(tokio::sync::Semaphore::new(INPUT_BUDGET_BYTES));
    let (res_tx, res_rx) = tokio::sync::mpsc::channel(64);
    let task_budget = budget.clone();
    let allowed = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let task_allowed = allowed.clone();
    tokio::spawn(async move {
        let mut carry: Option<InputJob> = None;
        let mut failed_split_seqs: std::collections::HashSet<u64> =
            std::collections::HashSet::new();
        loop {
            let first = match carry.take() {
                Some(job) => job,
                None => match rx.recv().await {
                    Some(job) => job,
                    None => break,
                },
            };
            // Coalesce whatever queued up behind it while the last write ran:
            // a burst of keystrokes becomes one PTY write, not N lock round
            // trips. Only frames of the same kind join (an emulator reply is
            // never billed as typing), and order is kept.
            let user = first.user;
            let prev_owner = first.prev_owner;
            let mut cost = first.cost;
            let mut batch_seqs: Vec<(u64, usize)> = Vec::new();
            let mut batch_split_seqs: Vec<u64> = Vec::new();
            if let Some(s) = first.ack_seq {
                batch_seqs.push((s, first.bytes.len()));
            }
            if let Some(s) = first.split_seq {
                batch_split_seqs.push(s);
            }
            let mut bytes = first.bytes;
            while bytes.len() < INPUT_COALESCE_BYTES {
                match rx.try_recv() {
                    Ok(job) if job.user == user => {
                        if let Some(s) = job.ack_seq {
                            batch_seqs.push((s, job.bytes.len()));
                        }
                        if let Some(s) = job.split_seq {
                            batch_split_seqs.push(s);
                        }
                        bytes.extend_from_slice(&job.bytes);
                        cost += job.cost;
                    }
                    Ok(job) => {
                        carry = Some(job);
                        break;
                    }
                    Err(_) => break,
                }
            }
            if !task_allowed.load(std::sync::atomic::Ordering::SeqCst) {
                // Revoked: discard, never write (the socket is going away or
                // can no longer type — no notice to report).
                task_budget.add_permits(cost as usize);
                continue;
            }
            let res = write(bytes, user).await;
            task_budget.add_permits(cost as usize);
            match res {
                Ok(()) => {
                    let mut ack_seqs = Vec::new();
                    let mut ack_bytes = 0usize;
                    let mut split_failed = Vec::new();
                    for (s, len) in batch_seqs {
                        if failed_split_seqs.remove(&s) {
                            split_failed.push(s);
                        } else {
                            ack_seqs.push(s);
                            ack_bytes = ack_bytes.saturating_add(len);
                        }
                    }
                    if !split_failed.is_empty() {
                        let _ = res_tx.try_send(InputWriteOutcome::Err {
                            message: "partial input write failed".to_string(),
                            seqs: split_failed,
                        });
                    }
                    let ack = ack_seqs.last().copied().map(|seq| InputAckPayload {
                        seq,
                        seqs: ack_seqs,
                        bytes: ack_bytes,
                    });
                    let _ = res_tx.try_send(InputWriteOutcome::Ok(ack));
                }
                Err(message) => {
                    if user {
                        revert(prev_owner);
                    }
                    for s in batch_split_seqs {
                        failed_split_seqs.insert(s);
                    }
                    let seqs: Vec<u64> = batch_seqs.into_iter().map(|(s, _)| s).collect();
                    let _ = res_tx.try_send(InputWriteOutcome::Err { message, seqs });
                }
            }
        }
    });
    (
        InputQueue {
            tx,
            budget,
            allowed,
        },
        res_rx,
    )
}

/// [`spawn_input_queue_with_ack`] wired to the session manager for one connection.
fn spawn_input_writer(
    ctx: Arc<dyn SessionsCtx>,
    session_id: Id,
    user: Id,
    scoped: bool,
    conn_id: u64,
    input_origin: InputOrigin,
    device_label: Option<String>,
) -> (InputQueue, tokio::sync::mpsc::Receiver<InputWriteOutcome>) {
    let revert_ctx = ctx.clone();
    let revert_id = session_id.clone();
    spawn_input_queue_with_ack(
        move |bytes: Vec<u8>, user_input: bool| {
            let ctx = ctx.clone();
            let session_id = session_id.clone();
            let user = user.clone();
            let device_label = device_label.clone();
            async move {
                let started = std::time::Instant::now();
                let res = ctx
                    .manager()
                    .human_input(&session_id, &user, scoped, user_input, &bytes)
                    .await;
                let elapsed = started.elapsed();
                if elapsed > INPUT_SLOW {
                    tracing::debug!(
                        session = %session_id,
                        elapsed_ms = elapsed.as_millis() as u64,
                        bytes = bytes.len(),
                        "terminal ws: slow PTY write (child not draining its tty?)"
                    );
                }
                if res.is_ok() && user_input {
                    ctx.manager().record_input_trail(
                        &session_id,
                        input_origin,
                        device_label,
                        &bytes,
                    );
                }
                res.map_err(|e| e.to_string())
            }
        },
        move |prev| {
            revert_ctx
                .manager()
                .revert_input_authority(&revert_id, conn_id, prev)
        },
    )
}

/// One attached `/ws/term` connection's state (architecture-4-04r): the
/// socket, the PTY it shows, flow control and the input pipeline.
/// [`serve_terminal`] owns the `select!` loop; each client control frame is
/// handled by one method here. Every method answers `Err(())` when the socket
/// must close (a failed send) and `Ok(())` to keep the loop running.
struct TerminalConn {
    ctrl_tx: mpsc::Sender<WriterItem>,
    out_tx: mpsc::Sender<OutFrame>,
    /// Credited bytes dropped before delivery (see [`CreditRefund`]).
    refund: Arc<CreditRefund>,
    snap_gen: u64,
    snap_task: Option<tokio::task::JoinHandle<BuiltSnapshot>>,
    ctx: Arc<dyn SessionsCtx>,
    session_id: Id,
    /// This connection's id for the size-authority policy.
    conn_id: u64,
    /// Human-readable label for this connection (OT-05.08, OT-05.17).
    conn_label: String,
    can_input: bool,
    /// Read-only hold enforced when another active writer already owns this
    /// session on reattach; lifted only by explicit `take_write` or writer
    /// departure (OT-05.17).
    writer_read_only: bool,
    view_only: bool,
    /// Coalesces rapid resize bursts while guaranteeing final valid dims (OT-05.26).
    resize_coalescer: otto_pty::resize_coalesce::ResizeCoalescer,
    resize_flush_at: Option<tokio::time::Instant>,
    attached_at: tokio::time::Instant,
    handle: Option<Arc<PtyHandle>>,
    out_rx: Option<broadcast::Receiver<Bytes>>,
    exit_rx: Option<watch::Receiver<Option<i32>>>,
    grid_rx: Option<watch::Receiver<crate::grid::GridState>>,
    warned_forbidden: bool,
    /// One visible notice per stretch of failing input (reset on success).
    warned_input: bool,
    /// Client-driven flow control (`pause` / `resume` frames).
    flow: FlowGate,
    /// Credit-based flow control, once the client sends `credit` (else the
    /// legacy pause gate above is all there is).
    credit: Option<CreditGate>,
    /// Snapshot encoding this client asked for on its `credit` frame (N3).
    binary_snapshots: bool,
    /// History depth this client asked for in its last `scrollback`/`resync`
    /// (perf 01 F4): every server-initiated snapshot (credit skip, lag,
    /// resume, revive) honours it instead of always sending the full 4000
    /// rows to a 2000-row embed that then trims them.
    history: usize,
    /// Whether this socket has already emitted at least one snapshot (used so
    /// mid-flight `grid_revision` ticks on shallow resyncs emit a 0-line screen
    /// repaint instead of re-sending scrollback).
    has_sent_snapshot: bool,
    input_user: Id,
    input_scoped: bool,
    input_q: InputQueue,
    /// Input frames waiting for byte budget (perf 01 N7), in order. The socket
    /// keeps being read meanwhile (perf3 R6): acks, resizes and probes are
    /// never stuck behind a child that is not reading its stdin.
    deferred: DeferredInput,
    /// In-flight off-loop scrollback search (at most one per socket; superseded
    /// searches are aborted so typing in the find bar never stalls terminal I/O).
    search_task: Option<(Arc<AtomicBool>, tokio::task::JoinHandle<String>)>,
    /// In-flight non-blocking `ensure_live()` wake task (S-1/S-2).
    wake_task: Option<tokio::task::JoinHandle<otto_core::Result<()>>>,
    /// Early user keystrokes buffered while `wake_task` is running (`<= 64 KiB`),
    /// replayed in order once the awakened PTY attaches.
    wake_buf: WakeInputBuffer,
}

impl Drop for TerminalConn {
    fn drop(&mut self) {
        if let Some((cancel, task)) = self.search_task.take() {
            cancel.store(true, Ordering::Relaxed);
            task.abort();
        }
        if let Some(task) = self.snap_task.take() {
            task.abort();
        }
    }
}

impl TerminalConn {
    /// Hand credited bytes the writer dropped back to the gate (see
    /// [`CreditRefund`]) and act on whatever that reopens.
    async fn apply_refund(&mut self) -> std::result::Result<(), ()> {
        let n = self.refund.take();
        let Some(c) = self.credit.as_mut() else {
            return Ok(());
        };
        if n == 0 {
            return Ok(());
        }
        let step = c.refund(n, tokio::time::Instant::now());
        apply_credit_step(step, self).await
    }

    /// Output held for credit is already in the snapshot just sent.
    fn superseded(&mut self) {
        if let Some(c) = self.credit.as_mut() {
            c.superseded();
        }
    }

    async fn send_ctrl(&mut self, item: WriterItem) -> std::result::Result<(), ()> {
        self.ctrl_tx.send(item).await.map_err(|_| ())
    }

    async fn send_text(&mut self, frame: String) -> std::result::Result<(), ()> {
        self.send_ctrl(WriterItem::Frame(Message::Text(frame.into())))
            .await
    }

    fn start_snapshot_with_handle(
        &mut self,
        h: Arc<PtyHandle>,
        lines: usize,
        grid_force: bool,
        status: Option<&'static str>,
    ) {
        if let Some(prev) = self.snap_task.take() {
            prev.abort();
        }
        let binary = self.binary_snapshots;
        self.snap_task = Some(tokio::spawn(async move {
            let source = Arc::clone(&h);
            let built = off_worker(move || {
                // Read the revision before cloning. A resize on either side
                // of the copy invalidates this whole subscription boundary.
                let revision = source.grid_revision();
                let overflow_gap = source.overflow_gap();
                let (screen, output) = if lines <= otto_pty::SHALLOW_MIRROR_SCROLLBACK {
                    source.capture_mirror_and_subscribe()
                } else {
                    source.capture_and_subscribe_lines(lines)
                };
                let (cols, rows) = screen.size();
                let grid = SnapshotGrid {
                    cols,
                    rows,
                    revision,
                };
                let data = screen.into_formatted_bytes(lines);
                let snap = Snap::build_bytes_at_gap(
                    data,
                    source.spawn_seq(),
                    binary,
                    Some(grid),
                    overflow_gap,
                );
                (snap, output, grid)
            })
            .await;
            match built {
                Some((snap, output, grid)) => BuiltSnapshot {
                    snap,
                    captured: Some(grid),
                    lines,
                    output: Some(output),
                    status,
                    grid_force,
                    new_handle: None,
                    new_exit: None,
                },
                None => BuiltSnapshot {
                    captured: None,
                    lines,
                    snap: Snap::build(Vec::new(), h.spawn_seq(), false),
                    output: Some(h.subscribe()),
                    status,
                    grid_force,
                    new_handle: None,
                    new_exit: None,
                },
            }
        }));
    }

    async fn finish_snapshot(&mut self, built: BuiltSnapshot) -> std::result::Result<(), ()> {
        if let Some(h) = built.new_handle {
            self.handle = Some(h);
        }
        if let Some(ex) = built.new_exit {
            self.exit_rx = Some(ex);
        }
        // Sample BEFORE validating. Otherwise a later resize could slip
        // between validation and this watch read, pairing a newer grid
        // with an older replay. A resize after validation is instead a
        // separate, still-pending watch event.
        let mgr = self.ctx.manager();
        let grid =
            take_grid_frame_with_label(&mut self.grid_rx, self.conn_id, built.grid_force, |o| {
                mgr.conn_label(o)
            });
        if let (Some(h), Some(captured)) = (self.handle.as_ref().cloned(), built.captured) {
            if h.grid_revision() != captured.revision {
                if built.lines > otto_pty::SHALLOW_MIRROR_SCROLLBACK {
                    // W2-A1: NEVER discard a completed deep (e.g. 4,000-line)
                    // snapshot and re-request another 4,000-line IPC from
                    // `pty-holder` just because `grid_revision` ticked mid-flight.
                    // Deliver the deep snapshot at its captured grid (preserving
                    // all width-independent history lines), then emit the updated
                    // `grid` frame + a 0-line screen repaint from `ottod`'s
                    // in-memory `Mirror` (0 holder IPC, <0.2 ms, ~4–8 KB).
                    self.snap_gen = self.snap_gen.wrapping_add(1);
                    self.send_ctrl(WriterItem::Snapshot {
                        gen: self.snap_gen,
                        status: built.status,
                        grid: None,
                        snap: built.snap,
                    })
                    .await?;
                    self.superseded();
                    self.has_sent_snapshot = true;
                    let (screen, fresh_output) = h.capture_mirror_and_subscribe();
                    let repaint = screen.into_formatted_bytes(0);
                    self.out_rx = Some(fresh_output);
                    let mgr = self.ctx.manager();
                    if let Some(fresh_grid) =
                        take_grid_frame_with_label(&mut self.grid_rx, self.conn_id, true, |o| {
                            mgr.conn_label(o)
                        })
                        .or(grid)
                    {
                        self.send_text(fresh_grid).await?;
                    }
                    if !repaint.is_empty() {
                        let step = match self.credit.as_mut() {
                            Some(c) => c.push(repaint, tokio::time::Instant::now()),
                            None => CreditStep::Send(repaint),
                        };
                        apply_credit_step(step, self).await?;
                    }
                    return Ok(());
                }
                // Shallow/viewport snapshot (already 0 holder IPC): refresh
                // immediately from `Mirror` (0-line screen repaint once the
                // viewer already has scrollback, else preserve the shallow
                // initial depth — still <= 64 lines, 0 holder IPC).
                let retry_lines = if self.has_sent_snapshot || built.lines == 0 {
                    0
                } else {
                    built.lines
                };
                self.start_snapshot_with_handle(
                    h,
                    retry_lines,
                    true, // The stale attempt may have consumed a grid update.
                    built.status,
                );
                return Ok(());
            }
        }
        if let Some(output) = built.output {
            self.out_rx = Some(output);
        }
        self.snap_gen = self.snap_gen.wrapping_add(1);
        self.send_ctrl(WriterItem::Snapshot {
            gen: self.snap_gen,
            status: built.status,
            grid,
            snap: built.snap,
        })
        .await?;
        self.superseded();
        self.has_sent_snapshot = true;
        Ok(())
    }

    /// Swap onto a respawned process immediately and schedule its snapshot off-loop.
    fn revive(&mut self) -> bool {
        let Some(fresh) = start_revive(
            self.ctx.as_ref(),
            &self.session_id,
            &mut self.handle,
            &mut self.out_rx,
            &mut self.exit_rx,
        ) else {
            return false;
        };
        self.start_snapshot_with_handle(
            fresh,
            self.history,
            false,
            Some(r#"{"type":"status","status":"running"}"#),
        );
        true
    }

    /// Resume the paused stream: held-back output becomes one shallow snapshot
    /// straight from `ottod`'s in-memory mirror off-loop (0 holder IPC).
    fn send_resume_snapshot(&mut self) {
        if let (Some(rx), Some(h)) = (self.out_rx.as_mut(), self.handle.as_ref()) {
            if drain_backlog(rx) {
                let h = Arc::clone(h);
                self.start_snapshot_with_handle(h, shallow_resync_lines(self.history), false, None);
            }
        }
    }

    async fn viewer_grid(
        &mut self,
        action: ViewerGrid,
        size: Option<(u16, u16)>,
    ) -> otto_core::Result<Option<u64>> {
        self.ctx
            .manager()
            .viewer_grid(
                &self.session_id,
                &self.input_user,
                self.input_scoped,
                self.conn_id,
                action,
                size,
            )
            .await
    }

    async fn resize_if_owner(&mut self, cols: Option<u16>, rows: Option<u16>) {
        if self.can_input {
            if let Some(size) = cols.zip(rows) {
                let _ = self.viewer_grid(ViewerGrid::Resize, Some(size)).await;
            }
        }
    }

    // NOTE: no auth work in any frame handler. `can_input` is whatever the
    // attach decided, narrowed by the re-auth task's watch — a keystroke must
    // never wait on the state DB (investigation H2).
    async fn on_client_frame(&mut self, frame: ClientFrame) -> std::result::Result<(), ()> {
        match frame {
            ClientFrame::Input {
                data,
                user,
                cols,
                rows,
                seq,
            } => self.on_input(data, user, cols.zip(rows), seq).await,
            ClientFrame::TakeWrite => self.on_take_write().await,
            ClientFrame::Resize { cols, rows } => {
                let now_ms = self.attached_at.elapsed().as_millis() as u64;
                if let Some((c, r)) = self.resize_coalescer.submit(cols, rows, now_ms) {
                    self.resize_flush_at = None;
                    self.resize_if_owner(Some(c), Some(r)).await;
                } else if self.resize_coalescer.pending().is_some() {
                    self.resize_flush_at =
                        Some(tokio::time::Instant::now() + Duration::from_millis(60));
                }
                Ok(())
            }
            ClientFrame::Claim { cols, rows } => {
                if self.can_input {
                    let size = cols.zip(rows);
                    if let Some((c, r)) = size {
                        let now_ms = self.attached_at.elapsed().as_millis() as u64;
                        self.resize_coalescer.record_applied(c, r, now_ms);
                        self.resize_flush_at = None;
                    }
                    let action = if size.is_some() {
                        ViewerGrid::Take
                    } else {
                        ViewerGrid::Attach
                    };
                    let _ = self.viewer_grid(action, size).await;
                }
                Ok(())
            }
            // Flow control is per-viewer and read-only safe: it only
            // gates what THIS socket is sent, never the PTY.
            ClientFrame::Pause => {
                self.flow.pause(tokio::time::Instant::now());
                Ok(())
            }
            ClientFrame::Resume => {
                if self.flow.resume() {
                    self.send_resume_snapshot();
                }
                Ok(())
            }
            ClientFrame::Resync {
                lines,
                cols,
                rows,
                viewport_only,
            } => self.on_resync(lines, cols, rows, viewport_only).await,
            ClientFrame::Credit {
                window,
                binary_snapshots,
            } => {
                if self.credit.is_none() {
                    self.binary_snapshots = binary_snapshots;
                    let gate = CreditGate::new(window);
                    self.send_ctrl(WriterItem::StartCredit(gate.grant_frame()))
                        .await?;
                    self.credit = Some(gate);
                }
                Ok(())
            }
            ClientFrame::Ack { bytes } => {
                if let Some(c) = self.credit.as_mut() {
                    let step = c.ack(bytes, tokio::time::Instant::now());
                    apply_credit_step(step, self).await?;
                }
                Ok(())
            }
            ClientFrame::Scrollback {
                lines,
                cols,
                rows,
                viewport_only,
            } => self.on_scrollback(lines, cols, rows, viewport_only).await,
            ClientFrame::Probe { id } => {
                let frame = probe_ack_frame(id, self.handle.as_ref().map(|h| h.echo_stats()));
                self.send_text(frame).await
            }
            ClientFrame::Search {
                query,
                case_sensitive,
                regex,
            } => self.on_search(query, case_sensitive, regex).await,
        }
    }

    async fn on_take_write(&mut self) -> std::result::Result<(), ()> {
        if !self.can_input {
            let err = r#"{"type":"error","code":"forbidden","message":"viewers cannot take write control"}"#;
            return self.send_text(err.to_string()).await;
        }
        let info = self.ctx.manager().claim_active_writer(
            &self.session_id,
            self.conn_id,
            self.conn_label.clone(),
        );
        self.writer_read_only = false;
        let frame = writer_authority_frame(&ReattachOffer::ReadWrite, Some(&info));
        self.send_text(frame).await
    }

    async fn on_input(
        &mut self,
        data: String,
        user: bool,
        size: Option<(u16, u16)>,
        seq: Option<u64>,
    ) -> std::result::Result<(), ()> {
        if !self.can_input {
            if !self.warned_forbidden {
                self.warned_forbidden = true;
                let err =
                    r#"{"type":"error","code":"forbidden","message":"viewers cannot send input"}"#;
                self.send_text(err.to_string()).await?;
            }
            return Ok(());
        }
        if self.writer_read_only && user {
            let err = r#"{"type":"error","code":"read_only_reattach","message":"attached read-only while another client is writing; take write control first"}"#;
            self.send_text(err.to_string()).await?;
            return Ok(());
        }
        let Ok(bytes) = B64.decode(data.as_bytes()) else {
            return Ok(());
        };
        if bytes.is_empty() {
            return Ok(());
        }
        if user {
            self.ctx.manager().claim_active_writer(
                &self.session_id,
                self.conn_id,
                self.conn_label.clone(),
            );
        }
        // The process this viewer shows is gone: never type blind into
        // whatever replaced it. Swap onto the respawn first (the user then
        // sees where the keystroke lands); with nothing live, `input` fails
        // and the notice below says so.
        if self.exit_rx.is_none() {
            self.revive();
        }
        // S-1/S-2: while `ensure_live()` is waking this dormant session in the
        // background, buffer early user keystrokes (<= 64 KiB) in order and
        // replay them once the PTY attaches instead of dropping or failing.
        if self.wake_task.is_some() && self.exit_rx.is_none() {
            if user {
                self.wake_buf.push_with_seq(bytes, user, size, seq);
            }
            return Ok(());
        }
        // A view-only viewer typed into a dormant session: buffer the first
        // keystroke, announce `status:"starting"`, and wake asynchronously so
        // the WS loop stays live and buffers any follow-up keystrokes too.
        if wakes_on_input(self.view_only, user, self.exit_rx.is_some()) {
            self.wake_buf.push_with_seq(bytes, user, size, seq);
            self.send_text(r#"{"type":"status","status":"starting"}"#.to_string())
                .await?;
            self.start_wake();
            return Ok(());
        }
        self.deliver_input(bytes, user, size, seq).await;
        Ok(())
    }

    fn start_wake(&mut self) {
        if self.wake_task.is_some() {
            return;
        }
        let mgr = Arc::clone(self.ctx.manager());
        let sid = self.session_id.clone();
        self.wake_task = Some(tokio::spawn(async move { mgr.ensure_live(&sid).await }));
    }

    async fn deliver_input(
        &mut self,
        bytes: Vec<u8>,
        user: bool,
        size: Option<(u16, u16)>,
        seq: Option<u64>,
    ) {
        // Typed while more than a window behind (^C mid-flood): the held
        // backlog becomes one snapshot.
        if let Some(c) = self.credit.as_mut() {
            c.skip_on_input(user, tokio::time::Instant::now());
        }
        // Delivery runs on this connection's input task (perf 01 F10): a
        // large paste into a TUI that is slow to read its tty no longer
        // freezes this loop's output, acks and resizes. Order is kept (one
        // queue); results come back on `input_res_rx`. Typing claims size
        // authority NOW (perf 01 N7), not when the write lands: a `resize`
        // right behind the first keystroke must see this viewer as owner. A
        // failed write reverts it.
        let prev_owner = if !user {
            None
        } else if let Some(size) = size {
            // A genuine keystroke may arrive without an intervening focus
            // event. Complete its authorized grid handoff before queueing it.
            // Keep room input authorization in human_input, even if a passive
            // resize was refused by the room's current driver.
            self.viewer_grid(ViewerGrid::Take, Some(size))
                .await
                .unwrap_or(Some(self.conn_id))
        } else {
            self.ctx
                .manager()
                .claim_input_authority(&self.session_id, self.conn_id)
        };
        // Never dropped (N7): a frame that does not fit the byte budget (or
        // arrives behind one that did not) is deferred in order until the
        // writer frees room.
        self.deferred
            .push_with_seq(&self.input_q, bytes, user, prev_owner, seq);
    }

    async fn flush_wake_buf(&mut self) {
        if !self.can_input {
            self.wake_buf.clear();
            return;
        }
        for item in self.wake_buf.drain() {
            self.deliver_input(item.bytes, item.user, item.size, item.seq)
                .await;
        }
    }

    async fn finish_wake(
        &mut self,
        res: std::result::Result<otto_core::Result<()>, tokio::task::JoinError>,
    ) -> std::result::Result<(), ()> {
        match res {
            Ok(Ok(())) => {
                if self.revive() || self.exit_rx.is_some() {
                    self.warned_input = false;
                    self.flush_wake_buf().await;
                    return Ok(());
                }
                // Not resumable: settle status off `"starting"`, and surface
                // normal `input_failed` if the user had typed keystrokes.
                let status = self
                    .ctx
                    .manager()
                    .get(&self.session_id)
                    .await
                    .map(|s| s.status)
                    .unwrap_or(otto_core::domain::SessionStatus::Exited);
                let frame = format!(r#"{{"type":"status","status":"{}"}}"#, status.as_str());
                self.send_text(frame).await?;
                if !self.wake_buf.is_empty() {
                    self.flush_wake_buf().await;
                }
                Ok(())
            }
            Ok(Err(e)) => {
                tracing::warn!(session = %self.session_id, "ensure_live on ws wake: {e}");
                self.wake_buf.clear();
                let status = self
                    .ctx
                    .manager()
                    .get(&self.session_id)
                    .await
                    .map(|s| s.status)
                    .unwrap_or(otto_core::domain::SessionStatus::Exited);
                let frame = format!(r#"{{"type":"status","status":"{}"}}"#, status.as_str());
                self.send_text(frame).await
            }
            Err(_) => {
                self.wake_buf.clear();
                Ok(())
            }
        }
    }

    async fn on_resync(
        &mut self,
        lines: usize,
        cols: Option<u16>,
        rows: Option<u16>,
        viewport_only: bool,
    ) -> std::result::Result<(), ()> {
        let resync_lines = if viewport_only {
            shallow_resync_lines(lines)
        } else {
            let want = requested_history(lines);
            self.history = want;
            shallow_resync_lines(want)
        };
        self.resize_if_owner(cols, rows).await;
        self.flow.resume();
        if let Some(h) = self.handle.as_ref().cloned() {
            self.start_snapshot_with_handle(h, resync_lines, false, None);
        } else {
            let mgr = self.ctx.manager();
            if let Some(grid) =
                take_grid_frame_with_label(&mut self.grid_rx, self.conn_id, false, |o| {
                    mgr.conn_label(o)
                })
            {
                self.send_text(grid).await?;
            }
        }
        Ok(())
    }

    async fn on_scrollback(
        &mut self,
        lines: usize,
        cols: Option<u16>,
        rows: Option<u16>,
        viewport_only: bool,
    ) -> std::result::Result<(), ()> {
        let want = requested_snapshot_lines(lines, viewport_only);
        if !viewport_only {
            self.history = want;
        }
        self.resize_if_owner(cols, rows).await;
        if let Some(h) = self.handle.as_ref().cloned() {
            self.start_snapshot_with_handle(h, want, false, None);
        } else {
            self.snap_gen = self.snap_gen.wrapping_add(1);
            let mgr = self.ctx.manager();
            let grid = take_grid_frame_with_label(&mut self.grid_rx, self.conn_id, false, |o| {
                mgr.conn_label(o)
            });
            self.send_ctrl(WriterItem::Snapshot {
                gen: self.snap_gen,
                status: None,
                grid,
                snap: Snap::build(Vec::new(), 0, false),
            })
            .await?;
            self.superseded();
        }
        Ok(())
    }

    async fn on_search(
        &mut self,
        query: String,
        case_sensitive: bool,
        regex: bool,
    ) -> std::result::Result<(), ()> {
        // Cancel any superseded search still running for this socket.
        if let Some((prev_cancel, prev)) = self.search_task.take() {
            prev_cancel.store(true, Ordering::Relaxed);
            prev.abort();
        }
        // Server-side search: grep the ring buffer (survives WS reconnects,
        // unlike the xterm SearchAddon which only sees the current emulator
        // viewport). Whitespace-only queries still get an immediate empty
        // `search_result` reply so the client never stays pending forever (#21).
        if query.trim().is_empty() {
            let frame = search_result_frame(&query, Vec::new());
            return self.send_text(frame).await;
        }
        let Some(handle) = self.handle.clone() else {
            let frame = search_result_frame(&query, Vec::new());
            return self.send_text(frame).await;
        };
        let opts = otto_pty::ring::SearchOptions {
            case_sensitive,
            regex,
        };
        // Run off the WS select! loop under its own bounded semaphore so live
        // terminal I/O (output, keystrokes, acks, pings) stays responsive.
        let cancel = Arc::new(AtomicBool::new(false));
        let task_cancel = Arc::clone(&cancel);
        let task = tokio::spawn(async move {
            let matches = search_scrollback(handle, query.clone(), opts, task_cancel).await;
            search_result_frame(&query, matches)
        });
        self.search_task = Some((cancel, task));
        Ok(())
    }
}

fn writer_authority_frame(offer: &ReattachOffer, self_writer: Option<&WriterLeaseInfo>) -> String {
    match offer {
        ReattachOffer::OfferReadOnly {
            active_writer,
            allow_explicit_takeover,
        } => serde_json::json!({
            "type": "writer_authority",
            "mode": "offer_read_only",
            "active_writer": active_writer,
            "allow_explicit_takeover": allow_explicit_takeover,
        })
        .to_string(),
        ReattachOffer::ReadWrite => serde_json::json!({
            "type": "writer_authority",
            "mode": "read_write",
            "active_writer": self_writer,
            "allow_explicit_takeover": false,
        })
        .to_string(),
    }
}

async fn next_writer_change(
    rx: &mut watch::Receiver<Option<(u64, WriterLeaseInfo)>>,
) -> Option<Option<(u64, WriterLeaseInfo)>> {
    match rx.changed().await {
        Ok(()) => Some(rx.borrow_and_update().clone()),
        Err(_) => None,
    }
}

async fn next_trail_entry(
    rx: &mut broadcast::Receiver<crate::session_p5::InputTrailEntry>,
) -> Option<crate::session_p5::InputTrailEntry> {
    loop {
        match rx.recv().await {
            Ok(entry) => return Some(entry),
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn serve_terminal(
    socket: WebSocket,
    ctx: Arc<dyn SessionsCtx>,
    session_id: Id,
    session: otto_core::domain::Session,
    mut can_input: bool,
    view_only: bool,
    client_label: Option<String>,
    live_auth: LiveTerminalAuth,
) {
    // Track this viewer for the whole connection. The guard decrements the
    // session's attached-viewer count on EVERY return path below (clean close,
    // send error, recv end, drop), so the idle-suspend sweep never frees the
    // PTY of a session someone is actively watching.
    let _attach = ctx.manager().attach(&session_id);
    if let Some(device_id) = &live_auth.viewer_device_id {
        _attach.bind_device(&live_auth.user.id, device_id);
    }
    // This connection's id for the size-authority policy: typing claims the
    // session's PTY size; resizes from passive viewers (tiles, previews, an
    // idle phone tab) are ignored while a typing owner is attached.
    let conn_id = _attach.conn_id();
    let input_origin = if live_auth.device_id.is_some() {
        InputOrigin::Phone
    } else if live_auth.managed_session_id.is_some() {
        InputOrigin::Agent
    } else if live_auth.scoped {
        InputOrigin::Room
    } else {
        InputOrigin::Desktop
    };
    let conn_label = if live_auth.device_id.is_some() {
        client_label.unwrap_or_else(|| "Phone".to_string())
    } else {
        client_label.unwrap_or_else(|| format!("Terminal #{conn_id}"))
    };
    let device_label = if input_origin == InputOrigin::Phone {
        Some(conn_label.clone())
    } else {
        None
    };
    ctx.manager()
        .register_conn_label(conn_id, conn_label.clone());

    let (sink, mut stream) = socket.split();
    let (ctrl_tx, ctrl_rx) = mpsc::channel::<WriterItem>(WS_CTRL_QUEUE_CAP);
    let (out_tx, out_rx_writer) = mpsc::channel::<OutFrame>(WS_OUT_QUEUE_CAP);
    let refund = Arc::new(CreditRefund::default());
    let writer = tokio::spawn(run_ws_writer(sink, ctrl_rx, out_rx_writer, refund.clone()));

    // Non-blocking auto-resume (S-1/S-2): for a dormant resumable session,
    // emit `status:"starting"` + initial grid and enter the WS select loop
    // IMMEDIATELY while `ensure_live()` runs in the background, buffering early
    // user keystrokes (`<= 64 KiB`) and replaying them once the PTY attaches.
    // Read-only shares and view-only (`?view=1`) attaches never resume on open.
    let was_live = ctx.manager().is_live(&session_id);
    let needs_wake = !was_live
        && resume_on_attach(can_input, view_only)
        && may_resume_on_attach(&session, ctx.manager().providers());
    let initial_status = if needs_wake {
        "starting"
    } else {
        session.status.as_str()
    };

    // On attach: current status first.
    let status_frame = format!(r#"{{"type":"status","status":"{initial_status}"}}"#);
    if ctrl_tx
        .send(WriterItem::Frame(Message::Text(status_frame.into())))
        .await
        .is_err()
    {
        return;
    }

    // The PTY grid + who sizes it (`grid` frames): sent now and on every
    // change, so this viewer knows when it is drawing another grid's output.
    let mut grid_rx = Some(ctx.manager().grid_watch(&session_id));
    if let Some(grid) =
        take_grid_frame_with_label(&mut grid_rx, conn_id, true, |o| ctx.manager().conn_label(o))
    {
        if ctrl_tx
            .send(WriterItem::Frame(Message::Text(grid.into())))
            .await
            .is_err()
        {
            return;
        }
    }

    // Single-writer reattach check (OT-05.17): ALWAYS send the current writer
    // authority frame on every attach — both occupied (`offer_read_only`) AND
    // free (`read_write`) — so a client reconnecting after the previous writer
    // departed immediately clears any stale read-only hold.
    let initial_offer = ctx
        .manager()
        .evaluate_writer_reattach(&session_id, conn_id, can_input);
    let writer_read_only = matches!(initial_offer, ReattachOffer::OfferReadOnly { .. });
    {
        let frame = writer_authority_frame(&initial_offer, None);
        if ctrl_tx
            .send(WriterItem::Frame(Message::Text(frame.into())))
            .await
            .is_err()
        {
            return;
        }
    }
    let mut writer_rx = ctx.manager().writer_watch(&session_id);
    writer_rx.borrow_and_update();

    // Input activity trail subscription + reconnect replay (OT-05.14).
    let trail_rx = ctx.manager().subscribe_input_trail(&session_id);
    let existing_trail = ctx.manager().input_trail_entries(&session_id);
    if !existing_trail.is_empty() {
        let frame = serde_json::json!({
            "type": "input_trail",
            "entries": existing_trail,
        })
        .to_string();
        if ctrl_tx
            .send(WriterItem::Frame(Message::Text(frame.into())))
            .await
            .is_err()
        {
            return;
        }
    }

    // Subscribe to respawns BEFORE capturing the handle: a respawn landing
    // between the two then stays pending on `spawn_rx` (and revives this
    // socket once the captured handle exits) instead of being marked seen.
    let mut spawn_rx = ctx.manager().spawn_watch(&session_id);
    spawn_rx.borrow_and_update();
    let handle: Option<Arc<PtyHandle>> = ctx.manager().live_handle(&session_id);
    let out_rx = handle.as_ref().map(|h| h.subscribe());
    let exit_rx = handle.as_ref().map(|h| h.on_exit());
    // Forced-disconnect signal: admin terminate / share-link revoke fire this
    // (via SessionManager::evict) to immediately kick attached viewers, even
    // before the PTY broadcast closes.
    let evict_rx = Some(ctx.manager().evict_signal(&session_id));
    let mut ping = tokio::time::interval(PING_INTERVAL);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ping.reset(); // skip the immediate first tick
    let last_inbound = std::time::Instant::now();
    let last_output_sent: Option<std::time::Instant> = None;

    // Re-authorization runs OFF this loop (investigation H2): every arm here
    // must stay free of SQLite, or a slow statement elsewhere in the daemon
    // freezes the terminal in BOTH directions. The task publishes `can_input`
    // through the watch and signals revocation by dropping its sender. The
    // resource binding is read once, from the session we already have in hand.
    let reauth_period = if ctx.resource_bound(&session) {
        REAUTH_INTERVAL_RESOURCE
    } else {
        REAUTH_INTERVAL
    };
    let input_user = live_auth.user.id.clone();
    let input_scoped = live_auth.scoped;
    let (input_q, input_res_rx) = spawn_input_writer(
        ctx.clone(),
        session_id.clone(),
        input_user.clone(),
        input_scoped,
        conn_id,
        input_origin,
        device_label,
    );
    let mut can_rx = shared_reauth(&ctx, &session_id, live_auth, reauth_period);
    // Joining a pass that already narrowed: apply its latest verdict now.
    can_input &= *can_rx.borrow_and_update();

    let mut conn = TerminalConn {
        ctrl_tx,
        out_tx,
        refund,
        snap_gen: 0,
        snap_task: None,
        ctx,
        session_id,
        conn_id,
        conn_label,
        can_input,
        writer_read_only,
        view_only,
        resize_coalescer: otto_pty::resize_coalesce::ResizeCoalescer::new(60),
        resize_flush_at: None,
        attached_at: tokio::time::Instant::now(),
        handle,
        out_rx,
        exit_rx,
        grid_rx,
        warned_forbidden: false,
        warned_input: false,
        flow: FlowGate::default(),
        credit: None,
        binary_snapshots: false,
        history: DEFAULT_ATTACH_HISTORY_LINES,
        has_sent_snapshot: false,
        input_user,
        input_scoped,
        input_q,
        deferred: DeferredInput::default(),
        search_task: None,
        wake_task: None,
        wake_buf: WakeInputBuffer::default(),
    };
    if needs_wake {
        conn.start_wake();
    }

    let mut events = TerminalEvents {
        can_rx,
        input_res_rx,
        writer_rx,
        trail_rx,
        spawn_rx,
        evict_rx,
        ping,
        last_inbound,
        last_output_sent,
    };
    run_terminal_loop(&mut conn, &mut stream, &mut events).await;
    drop(conn);
    let _ = tokio::time::timeout(Duration::from_secs(1), writer).await;
}

/// Per-socket subscriptions and deadlines that survive PTY replacement.
/// Keep them alive until the outgoing writer has drained.
struct TerminalEvents {
    can_rx: watch::Receiver<bool>,
    input_res_rx: mpsc::Receiver<InputWriteOutcome>,
    writer_rx: watch::Receiver<Option<(u64, WriterLeaseInfo)>>,
    trail_rx: broadcast::Receiver<crate::session_p5::InputTrailEntry>,
    spawn_rx: watch::Receiver<u64>,
    evict_rx: Option<broadcast::Receiver<()>>,
    ping: tokio::time::Interval,
    last_inbound: std::time::Instant,
    last_output_sent: Option<std::time::Instant>,
}

async fn run_terminal_loop(
    conn: &mut TerminalConn,
    stream: &mut SplitStream<WebSocket>,
    events: &mut TerminalEvents,
) {
    loop {
        let writer_full = conn.out_tx.capacity() == 0;
        tokio::select! {
            // Capability / revocation verdict from the re-auth task. `None` =
            // the task returned: access was revoked (or the session row is
            // gone) → tell the client and drop the socket.
            update = next_can_input(&mut events.can_rx) => {
                match update {
                    Some(allowed) => {
                        conn.can_input &= allowed;
                        if !conn.can_input {
                            conn.input_q.revoke();
                            conn.wake_buf.clear();
                        }
                    }
                    None => {
                        conn.input_q.revoke();
                        conn.wake_buf.clear();
                        let _ = conn.send_ctrl(WriterItem::Frame(Message::Close(None))).await;
                        break;
                    }
                }
            }

            // Outcome of a keystroke delivered by the input task: emit an
            // explicit `input_ack` carrying the exact delivered `seqs`
            // (OT-05.01), or an `input_failed` error carrying any failed `seqs`
            // so gaps in daemon delivery stay recoverable.
            Some(res) = events.input_res_rx.recv() => {
                match res {
                    InputWriteOutcome::Ok(ack) => {
                        conn.warned_input = false;
                        if let Some(ack) = ack {
                            let frame = serde_json::json!({
                                "type": "input_ack",
                                "seq": ack.seq,
                                "seqs": ack.seqs,
                                "bytes": ack.bytes,
                            })
                            .to_string();
                            if conn.send_text(frame).await.is_err() {
                                break;
                            }
                        }
                    }
                    InputWriteOutcome::Err { message, seqs } => {
                        let already_warned = conn.warned_input;
                        if !already_warned || !seqs.is_empty() {
                            conn.warned_input = true;
                            let mut payload = serde_json::json!({
                                "type": "error",
                                "code": "input_failed",
                                "message": message,
                            });
                            if !seqs.is_empty() {
                                payload["seqs"] = serde_json::json!(seqs);
                                if already_warned {
                                    payload["silent"] = serde_json::json!(true);
                                }
                            }
                            if conn.send_text(payload.to_string()).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }

            // Coalesced trailing resize flush (OT-05.26): guarantees the final
            // settled valid dimensions are always applied to the PTY.
            _ = flow_deadline(conn.resize_flush_at), if conn.resize_flush_at.is_some() => {
                conn.resize_flush_at = None;
                let now_ms = conn.attached_at.elapsed().as_millis() as u64;
                if let Some((c, r)) = conn.resize_coalescer.flush_final(now_ms) {
                    conn.resize_if_owner(Some(c), Some(r)).await;
                }
            }

            // Active writer lease updates across attached viewers (OT-05.17).
            Some(writer_update) = next_writer_change(&mut events.writer_rx) => {
                match writer_update {
                    Some((owner_conn, info)) if owner_conn != conn.conn_id => {
                        conn.writer_read_only = true;
                        let offer = ReattachOffer::OfferReadOnly {
                            active_writer: info,
                            allow_explicit_takeover: conn.can_input,
                        };
                        if conn.send_text(writer_authority_frame(&offer, None)).await.is_err() {
                            break;
                        }
                    }
                    None if conn.writer_read_only => {
                        conn.writer_read_only = false;
                        if conn.send_text(writer_authority_frame(&ReattachOffer::ReadWrite, None)).await.is_err() {
                            break;
                        }
                    }
                    _ => {}
                }
            }

            // Live input origin trail entries (e.g. phone input attributed in desktop view, OT-05.14).
            Some(entry) = next_trail_entry(&mut events.trail_rx) => {
                let frame = serde_json::json!({
                    "type": "input_origin",
                    "entry": entry,
                })
                .to_string();
                if conn.send_text(frame).await.is_err() {
                    break;
                }
            }

            // Flow control: a paused viewer that never resumed. Resume it
            // anyway (see FLOW_AUTO_RESUME) — held-back output becomes one
            // snapshot, exactly as for an explicit `resume`.
            _ = flow_deadline(conn.flow.paused_until), if conn.flow.is_paused() => {
                conn.flow.resume();
                tracing::debug!(session = %conn.session_id, "terminal ws flow auto-resume (no resume within {FLOW_AUTO_RESUME:?})");
                conn.send_resume_snapshot();
            }

            // Credit flow control: the client stopped acknowledging while
            // output waits (see CreditGate::stall_deadline).
            _ = flow_deadline(conn.credit.as_ref().and_then(CreditGate::stall_deadline)),
                if conn.credit.as_ref().is_some_and(|c| c.stalled_since.is_some()) =>
            {
                let Some(c) = conn.credit.as_mut() else { continue };
                tracing::debug!(session = %conn.session_id, "terminal ws credit stalled {FLOW_AUTO_RESUME:?} without an ack; dropping held output for one snapshot on recovery");
                c.forgive();
            }

            // The writer dropped credited bytes the client will never see:
            // un-charge them (may reopen the window / release the owed
            // snapshot — no ack is coming for bytes that were never sent).
            _ = conn.refund.notify.notified() => {
                if conn.apply_refund().await.is_err() {
                    break;
                }
            }

            // The writer's output queue was full and now has room: wake so
            // parked live output flows again (the output branch below is
            // gated on capacity and nothing else would re-poll it).
            ready = async { conn.out_tx.reserve().await.is_ok() }, if writer_full => {
                if !ready {
                    break; // writer gone: the socket is closed
                }
            }

            // Completed off-loop snapshot build → queue header + payload atomically.
            snap_res = next_snapshot_task(&mut conn.snap_task), if conn.snap_task.is_some() => {
                conn.snap_task = None;
                if let Ok(built) = snap_res {
                    if conn.finish_snapshot(built).await.is_err() {
                        break;
                    }
                }
            }

            // Live PTY output → bounded writer channel. Paused while a snapshot
            // is building or the writer's output queue is full (never blocks input).
            chunk = next_output(&mut conn.out_rx), if !conn.flow.is_paused() && conn.snap_task.is_none() && !writer_full => {
                match chunk {
                    Ok(first) => {
                        let idle_before = events.last_output_sent
                            .is_none_or(|t| t.elapsed() >= COALESCE_IDLE_GAP);
                        let coalesced = match conn.out_rx.as_mut() {
                            Some(rx) => coalesce_burst_adaptive(first, rx, idle_before).await,
                            None => Ok(first),
                        };
                        events.last_output_sent = Some(std::time::Instant::now());
                        match coalesced {
                            Ok(out) => {
                                let step = match conn.credit.as_mut() {
                                    Some(c) => c.push(out, tokio::time::Instant::now()),
                                    None => CreditStep::Send(out),
                                };
                                if apply_credit_step(step, conn).await.is_err() {
                                    break;
                                }
                            }
                            Err(n) => {
                                tracing::debug!(session = %conn.session_id, "terminal ws lagged by {n} chunks during burst coalesce; resyncing from shallow mirror");
                                if let Some(h) = conn.handle.as_ref().cloned() {
                                    conn.start_snapshot_with_handle(
                                        h,
                                        shallow_resync_lines(conn.history),
                                        false,
                                        None,
                                    );
                                }
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::debug!(session = %conn.session_id, "terminal ws lagged by {n} chunks; resyncing from shallow mirror");
                        if let Some(h) = conn.handle.as_ref().cloned() {
                            conn.start_snapshot_with_handle(
                                h,
                                shallow_resync_lines(conn.history),
                                false,
                                None,
                            );
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        conn.out_rx = None;
                    }
                }
            }
            // The PTY grid or its owner changed (a resize, a claim, the
            // owner leaving, a respawn) → one `grid` frame.
            changed = next_grid(&mut conn.grid_rx) => match changed {
                Some(g) => {
                    let label = g.owner.and_then(|o| conn.ctx.manager().conn_label(o));
                    let frame = grid_frame_with_label(g, conn.conn_id, label.as_deref());
                    if conn.send_text(frame).await.is_err() {
                        break;
                    }
                }
                None => conn.grid_rx = None,
            },
            // Child exit → {"type":"exit","code":N}; socket stays open.
            // Also release any build-scoped stay-awake hold (OT-05.15).
            code = next_exit(&mut conn.exit_rx) => {
                conn.exit_rx = None;
                conn.ctx
                    .manager()
                    .release_stay_awake_on_build_exit(&conn.session_id, None, code);
                let frame = format!(r#"{{"type":"exit","code":{code}}}"#);
                if conn.send_text(frame).await.is_err() {
                    break;
                }
            }
            _ = events.ping.tick() => {
                // While reading is paused (deferred input past its cap) the
                // client's frames — Pongs included — sit unread: no verdict.
                if !conn.deferred.reading() {
                    events.last_inbound = std::time::Instant::now();
                } else if inbound_expired(events.last_inbound.elapsed()) {
                    tracing::debug!(session = %conn.session_id, "terminal ws: no client frame within the liveness deadline — closing");
                    break;
                }
                if conn.send_ctrl(WriterItem::Frame(Message::Ping(Bytes::new()))).await.is_err() {
                    break;
                }
            }
            // Revival: woken by `spawn_watch` whenever a live process is
            // registered for this session (zero 1 s polling across dead tiles).
            _ = next_spawn(&mut events.spawn_rx), if conn.exit_rx.is_none() || conn.out_rx.is_none() => {
                if conn.revive() {
                    conn.flush_wake_buf().await;
                }
            }
            // Non-blocking `ensure_live()` wake finished → attach & replay buffered keystrokes.
            wake_res = next_wake(&mut conn.wake_task), if conn.wake_task.is_some() => {
                conn.wake_task = None;
                if conn.finish_wake(wake_res).await.is_err() {
                    break;
                }
            }
            // Forced disconnect: the session was terminated (admin terminate or
            // share-link revoke). Tell the client and close cleanly. `Lagged`
            // also resolves here (signal was sent) → evict; only `Closed`
            // (handled in next_evict) is a non-event that stops this branch.
            _ = next_evict(&mut events.evict_rx) => {
                conn.input_q.revoke();
                let frame = r#"{"type":"terminated"}"#;
                let _ = conn.ctrl_tx.try_send(WriterItem::Frame(Message::Text(frame.into())));
                break;
            }
            // Deferred input frames (budget full): wait for the writer to free
            // room for the oldest, then queue it and whatever fits behind it.
            _ = InputQueue::reserve(
                conn.input_q.budget.clone(),
                conn.deferred.front_cost().unwrap_or(1),
            ), if conn.deferred.front_cost().is_some() => {
                conn.deferred.release(&conn.input_q);
            }

            // Completed off-loop scrollback search → send `search_result` frame.
            res = next_search(&mut conn.search_task), if conn.search_task.is_some() => {
                conn.search_task = None;
                if let Ok(frame) = res {
                    if conn.send_text(frame).await.is_err() {
                        break;
                    }
                }
            }

            // Client control frames → [`TerminalConn::on_client_frame`].
            msg = stream.next(), if conn.deferred.reading() => {
                let Some(Ok(msg)) = msg else { break };
                // Any frame (a Pong too) proves the peer is alive.
                events.last_inbound = std::time::Instant::now();
                let Message::Text(text) = msg else {
                    if matches!(msg, Message::Close(_)) { break; }
                    continue;
                };
                let Ok(frame) = serde_json::from_str::<ClientFrame>(text.as_str()) else {
                    continue;
                };
                if conn.on_client_frame(frame).await.is_err() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! In-crate gate tests (mobile plan Task 1.6). These drive the private
    //! [`ws_auth_gate`] middleware directly through a probe handler that echoes
    //! the [`CanInput`] extension into a response header, so the read-only vs
    //! read-write capability a scoped share confers is observable WITHOUT a real
    //! WebSocket upgrade (which the integration harness in `tests/isolation.rs`
    //! cannot inspect — it only sees the pre-upgrade status).

    use super::*;
    use crate::{ProviderRegistry, SessionManager};
    use chrono::Utc;
    use otto_core::auth::RoleChecker;
    use otto_core::domain::{SessionKind, WorkspaceRole};
    use otto_rbac::{tokens::AuthRepo, RbacAuthenticator, RbacRoleChecker};
    use otto_state::{SessionsRepo, SqlitePool, WorkspacesRepo};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::sync::Arc;
    use tokio::sync::broadcast;
    use tower::ServiceExt; // for `oneshot`

    #[derive(Clone)]
    struct Ctx {
        manager: Arc<SessionManager>,
        roles: Arc<dyn RoleChecker>,
        workspaces: WorkspacesRepo,
    }

    impl SessionsCtx for Ctx {
        fn manager(&self) -> &Arc<SessionManager> {
            &self.manager
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn workspaces(&self) -> &WorkspacesRepo {
            &self.workspaces
        }
    }

    async fn mem_pool() -> SqlitePool {
        let opts = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .expect("connect in-memory sqlite");
        otto_state::migrator()
            .run(&pool)
            .await
            .expect("run migrations");
        pool
    }

    async fn seed_user(pool: &SqlitePool, id: &str) {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
             VALUES (?, ?, 'x', ?, 0, ?)",
        )
        .bind(id)
        .bind(id)
        .bind(id)
        .bind(&now)
        .execute(pool)
        .await
        .expect("seed user");
    }

    async fn seed_workspace(pool: &SqlitePool, ws_id: &str) {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
             VALUES (?, 'ws', '/tmp', '{}', 0, ?)",
        )
        .bind(ws_id)
        .bind(&now)
        .execute(pool)
        .await
        .expect("seed workspace");
    }

    async fn insert_session(repo: &SessionsRepo, ws: &str, created_by: &str) -> Id {
        repo.create(otto_state::NewSession {
            workspace_id: ws.into(),
            kind: SessionKind::Agent,
            provider: "shell".into(),
            title: "t".into(),
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: created_by.into(),
            meta: serde_json::Value::Null,
        })
        .await
        .expect("insert session")
        .id
    }

    /// Build a router that layers the REAL [`ws_auth_gate`] over a probe handler
    /// echoing the gate-set [`CanInput`] flag into a response header. This lets
    /// the test read the exact capability decision pre-upgrade (without a real
    /// WS upgrade).
    fn probe_app(state: WsState) -> Router {
        async fn probe(
            axum::Extension(CanInput(can_input)): axum::Extension<CanInput>,
        ) -> Response {
            let mut resp = StatusCode::OK.into_response();
            resp.headers_mut().insert(
                "x-can-input",
                axum::http::HeaderValue::from_static(if can_input { "1" } else { "0" }),
            );
            resp
        }
        Router::new()
            .route("/ws/term/{session_id}", get(probe))
            .route_layer(axum::middleware::from_fn_with_state(
                state.clone(),
                ws_auth_gate,
            ))
            .with_state(state)
    }

    async fn build(pool: &SqlitePool) -> WsState {
        let repo = SessionsRepo::new(pool.clone());
        let (events, _rx) = broadcast::channel(64);
        let providers = ProviderRegistry::new(None);
        let manager = Arc::new(SessionManager::new(repo, events, providers));
        let ctx = Ctx {
            manager,
            roles: Arc::new(RbacRoleChecker::new(pool.clone())),
            workspaces: WorkspacesRepo::new(pool.clone()),
        };
        WsState {
            auth: Arc::new(RbacAuthenticator::new(pool.clone())),
            ctx: Arc::new(ctx),
        }
    }

    async fn mint_share(pool: &SqlitePool, owner: &str, sid: &Id, role: WorkspaceRole) -> String {
        AuthRepo::new(pool.clone())
            .issue_share_token(&owner.into(), sid, role, 3600, None)
            .await
            .expect("issue share")
            .0
    }

    /// Drive the gate the way every client authenticates: the subprotocol.
    async fn gate(app: &Router, sid: &Id, token: &str) -> Response {
        gate_subprotocol(app, sid, token).await
    }

    /// Drive the gate via the retired `?token=` query param (S11-312).
    async fn gate_query(app: &Router, sid: &Id, token: &str) -> Response {
        let req = Request::builder()
            .method("GET")
            .uri(format!("/ws/term/{sid}?token={token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        app.clone().oneshot(req).await.unwrap()
    }

    /// Drive the gate via the `Sec-WebSocket-Protocol: otto-bearer, <token>` header.
    async fn gate_subprotocol(app: &Router, sid: &Id, token: &str) -> Response {
        let req = Request::builder()
            .method("GET")
            .uri(format!("/ws/term/{sid}"))
            .header(
                axum::http::header::SEC_WEBSOCKET_PROTOCOL,
                format!("otto-bearer, {token}"),
            )
            .body(axum::body::Body::empty())
            .unwrap();
        app.clone().oneshot(req).await.unwrap()
    }

    /// A **viewer** share attaches to its session but is read-only: the gate sets
    /// `CanInput = false`.
    #[tokio::test]
    async fn viewer_share_is_read_only() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        let token = mint_share(&pool, "alice", &s1, WorkspaceRole::Viewer).await;
        let resp = gate(&app, &s1, &token).await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "viewer share must pass the gate"
        );
        assert_eq!(
            resp.headers().get("x-can-input").unwrap(),
            "0",
            "a viewer share must be read-only (CanInput=false)"
        );
    }

    /// An **editor** share attaches AND may type/resize: `CanInput = true`.
    #[tokio::test]
    async fn editor_share_can_input() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        let token = mint_share(&pool, "alice", &s1, WorkspaceRole::Editor).await;
        let resp = gate(&app, &s1, &token).await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "editor share must pass the gate"
        );
        assert_eq!(
            resp.headers().get("x-can-input").unwrap(),
            "1",
            "an editor share may input (CanInput=true)"
        );
    }

    /// A share scoped to S1 is REFUSED (403) on S2 — even though the same owner
    /// created both — and never reaches the probe handler.
    #[tokio::test]
    async fn share_for_s1_denied_on_s2() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let repo = SessionsRepo::new(pool.clone());
        let s1 = insert_session(&repo, "ws1", "alice").await;
        let s2 = insert_session(&repo, "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        let token = mint_share(&pool, "alice", &s1, WorkspaceRole::Viewer).await;
        assert_eq!(
            gate(&app, &s1, &token).await.status(),
            StatusCode::OK,
            "share must pass on its pinned session S1"
        );
        assert_eq!(
            gate(&app, &s2, &token).await.status(),
            StatusCode::FORBIDDEN,
            "a share scoped to S1 must be 403 on S2"
        );
    }

    /// A normal (unscoped) owner token still passes the owner gate and gets the
    /// Editor-probe capability — unchanged behaviour for non-scoped tokens.
    #[tokio::test]
    async fn unscoped_owner_token_unchanged() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        sqlx::query("INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1','alice','editor')")
            .execute(&pool)
            .await
            .expect("set member");
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        let token = AuthRepo::new(pool.clone())
            .issue(&"alice".into())
            .await
            .expect("issue token");
        let resp = gate(&app, &s1, &token).await;
        assert_eq!(resp.status(), StatusCode::OK, "owner must pass the gate");
        assert_eq!(
            resp.headers().get("x-can-input").unwrap(),
            "1",
            "owner-editor keeps input capability (unscoped path unchanged)"
        );
    }

    // ---- Agent-credential confinement on /ws/term ---------------------------

    async fn seed_editor(pool: &SqlitePool, user: &str) {
        sqlx::query("INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1', ?, 'editor')")
            .bind(user)
            .execute(pool)
            .await
            .expect("set member");
    }

    /// An agent session's own API token may NOT attach to another terminal of
    /// its owner (it would type into it): the WS upgrade is a GET, so the
    /// `/api/v1` read-only guard never saw it — the gate must refuse it.
    #[tokio::test]
    async fn agent_session_token_refused_on_other_session() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        seed_editor(&pool, "alice").await;
        let repo = SessionsRepo::new(pool.clone());
        let agent = insert_session(&repo, "ws1", "alice").await;
        let other = insert_session(&repo, "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        let (token, _) = AuthRepo::new(pool.clone())
            .issue_session_api_token(&"alice".into(), &agent)
            .await
            .expect("issue session token");
        assert_eq!(
            gate(&app, &other, &token).await.status(),
            StatusCode::FORBIDDEN,
            "a managed-session token must be 403 on a sibling session"
        );
        let own = gate(&app, &agent, &token).await;
        assert_eq!(own.status(), StatusCode::OK, "own session still attaches");
        assert_eq!(own.headers().get("x-can-input").unwrap(), "1");
    }

    /// A read-only agent session attaching to its own terminal is view-only.
    #[tokio::test]
    async fn read_only_agent_session_cannot_input() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        seed_editor(&pool, "alice").await;
        let repo = SessionsRepo::new(pool.clone());
        let agent = repo
            .create(otto_state::NewSession {
                workspace_id: "ws1".into(),
                kind: SessionKind::Agent,
                provider: "shell".into(),
                title: "t".into(),
                cwd: "/tmp".into(),
                provider_session_id: None,
                connection_id: None,
                created_by: "alice".into(),
                meta: serde_json::json!({ "read_only": true }),
            })
            .await
            .expect("insert session")
            .id;
        let app = probe_app(build(&pool).await);
        let (token, _) = AuthRepo::new(pool.clone())
            .issue_session_api_token(&"alice".into(), &agent)
            .await
            .expect("issue session token");
        let resp = gate(&app, &agent, &token).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get("x-can-input").unwrap(),
            "0",
            "a read-only session must never get input on the terminal socket"
        );
    }

    /// An MCP-restricted token never attaches to a terminal (its only routes
    /// are the governed MCP endpoints).
    #[tokio::test]
    async fn mcp_token_refused_on_terminal() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        seed_editor(&pool, "alice").await;
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);
        let token = AuthRepo::new(pool.clone())
            .issue_mcp_token(&"alice".into(), None)
            .await
            .expect("issue mcp token");
        assert_eq!(
            gate(&app, &s1, &token).await.status(),
            StatusCode::FORBIDDEN
        );
    }

    // ---- Task 1.10: otto-bearer subprotocol on /ws/term -------------------

    /// A share token presented via `Sec-WebSocket-Protocol: otto-bearer, <token>`
    /// is accepted: the gate sets 200.
    #[tokio::test]
    async fn subprotocol_token_accepted() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        let token = mint_share(&pool, "alice", &s1, WorkspaceRole::Viewer).await;
        let resp = gate_subprotocol(&app, &s1, &token).await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "subprotocol token must pass the gate"
        );
    }

    /// A bad token via subprotocol is rejected with 401.
    #[tokio::test]
    async fn bad_subprotocol_token_rejected() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        let resp = gate_subprotocol(&app, &s1, "not-a-real-token").await;
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "bad subprotocol token must return 401"
        );
    }

    /// S11-312: the legacy `?token=` query fallback is gone — a VALID token
    /// presented only in the URL is a 401, the same as no token at all.
    #[tokio::test]
    async fn bearer_token_param_is_no_longer_accepted() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        let token = mint_share(&pool, "alice", &s1, WorkspaceRole::Viewer).await;
        assert_eq!(
            gate_query(&app, &s1, &token).await.status(),
            StatusCode::UNAUTHORIZED,
            "?token= must no longer authenticate"
        );
        assert_eq!(gate(&app, &s1, &token).await.status(), StatusCode::OK);
    }

    // ---- Task 1.8: share redemption rate limiter --------------------------

    /// The `ShareThrottle` unit tests live in `share_throttle.rs`. Here we
    /// assert that the gate wiring is correct: a request carrying an invalid
    /// token from an IP that has been pre-locked returns 429 (not 401), and a
    /// valid token still works when the IP is not locked.
    #[tokio::test]
    async fn rate_limit_blocks_locked_ip() {
        use crate::share_throttle::{ShareThrottle, FAILURE_THRESHOLD};
        use axum::extract::ConnectInfo;
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        // Use an isolated throttle instance to pre-lock an IP.
        let throttle = ShareThrottle::default();
        let loopback = IpAddr::V4(Ipv4Addr::new(127, 42, 42, 1));
        for _ in 0..FAILURE_THRESHOLD {
            throttle.record_failure(loopback);
        }
        assert!(throttle.check(loopback).is_err(), "IP should be locked");

        // The global throttle (used by the gate) is separate; verify the gate
        // itself does NOT lock a clean IP and still accepts a valid token.
        let token = mint_share(&pool, "alice", &s1, WorkspaceRole::Viewer).await;
        let req = Request::builder()
            .method("GET")
            .uri(format!("/ws/term/{s1}"))
            .header(
                axum::http::header::SEC_WEBSOCKET_PROTOCOL,
                format!("otto-bearer, {token}"),
            )
            // Inject a clean ConnectInfo — the loopback already has N failures
            // in the isolated `throttle` above, but the GLOBAL store is clean.
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))))
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "a valid token from a clean IP must still pass through the global throttle"
        );
    }

    /// S8-02 / S1-05: once an IP is locked by junk tokens, a token that
    /// VERIFIES still attaches (the lock only refuses further failures), and
    /// the tunnel-aware [`share_throttle::ClientIp`] keys tunnelled clients
    /// apart so one visitor's junk never locks another.
    #[tokio::test]
    async fn locked_ip_still_admits_a_valid_token() {
        use crate::share_throttle::{ClientIp, FAILURE_THRESHOLD};
        use std::net::{IpAddr, Ipv4Addr};

        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);
        // Unique per-test addresses: the gate uses the process-global throttle.
        let attacker = IpAddr::V4(Ipv4Addr::new(198, 18, 77, 1));
        let other = IpAddr::V4(Ipv4Addr::new(198, 18, 77, 2));
        let req = |token: &str, ip: IpAddr| {
            Request::builder()
                .method("GET")
                .uri(format!("/ws/term/{s1}"))
                .header(
                    axum::http::header::SEC_WEBSOCKET_PROTOCOL,
                    format!("otto-bearer, {token}"),
                )
                .extension(ClientIp { ip, local: false })
                .body(axum::body::Body::empty())
                .unwrap()
        };

        for _ in 0..FAILURE_THRESHOLD {
            let resp = app.clone().oneshot(req("junk", attacker)).await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
        // Locked: further junk is 429 …
        let resp = app.clone().oneshot(req("junk", attacker)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        // … but a valid token from the SAME address still attaches.
        let token = mint_share(&pool, "alice", &s1, WorkspaceRole::Viewer).await;
        let resp = app.clone().oneshot(req(&token, attacker)).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "a token that verifies must never be refused by the lockout"
        );
        // A different (tunnel-resolved) client is unaffected by the lock.
        let resp = app.clone().oneshot(req("junk", other)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    // ---- Task 7.3: email-OTP gate before attach ---------------------------

    /// An OTP-gated share that has NOT been verified is refused at the gate
    /// (403, no upgrade) — the email-OTP second factor must be passed first.
    /// After redeeming the OTP it passes the gate.
    #[tokio::test]
    async fn otp_pending_share_denied_until_verified() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        // Mint an OTP-gated share (recipient locked). It is OTP-pending.
        let repo = AuthRepo::new(pool.clone());
        let (token, otp, _info) = repo
            .issue_share_otp_token(
                &"alice".into(),
                &s1,
                WorkspaceRole::Viewer,
                3600,
                None,
                "guest@example.com",
            )
            .await
            .expect("issue otp share");

        // Pre-verify: the gate refuses the attach with 403 (no socket).
        let resp = gate(&app, &s1, &token).await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "an OTP-pending share must be denied at the WS gate"
        );

        // Redeem the code, then the gate lets the attach through.
        assert!(repo.verify_share_otp(&token, &otp).await.unwrap());
        let resp = gate(&app, &s1, &token).await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "after OTP verification the share may attach"
        );
        assert_eq!(
            resp.headers().get("x-can-input").unwrap(),
            "0",
            "a viewer OTP share is still read-only"
        );
    }

    /// A request with no token at all is 401 (no change to throttle behaviour
    /// — we only rate-limit actual token attempts, not missing-token probes).
    #[tokio::test]
    async fn no_token_is_401() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let s1 = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let app = probe_app(build(&pool).await);

        let req = Request::builder()
            .method("GET")
            .uri(format!("/ws/term/{s1}"))
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    /// A share token revoked MID-CONNECTION still evicts that viewer promptly.
    ///
    /// The re-auth used to run inline in the socket's `select!` loop (ahead of
    /// every client frame); it now runs in [`reauth_loop`] and speaks to the
    /// loop through a `watch`. Revocation is signalled by the task RETURNING —
    /// the sender drops, the watch closes, and the loop sends `Close`. This
    /// test drives that task directly with a short period, so "within one tick"
    /// is measured, not assumed. (Share tokens are never auth-cached, so the
    /// very next pass sees the revocation.)
    #[tokio::test]
    async fn revoked_share_is_evicted_within_a_tick() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let sid = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let before = SessionsRepo::new(pool.clone())
            .get(&sid)
            .await
            .expect("session row");
        let st = build(&pool).await;
        let token = mint_share(&pool, "alice", &sid, WorkspaceRole::Editor).await;
        let user = st
            .auth
            .authenticate(&token)
            .await
            .expect("share token authenticates")
            .effective_user;
        let live_auth = LiveTerminalAuth {
            viewer_device_id: None,
            scoped: true,
            device_id: None,
            managed_session_id: None,
            user,
            token: token.clone(),
            auth: st.auth.clone(),
        };

        let (can_tx, mut can_rx) = watch::channel(true);
        tokio::spawn(reauth_loop(
            st.ctx.clone(),
            sid.clone(),
            live_auth,
            can_tx,
            Duration::from_millis(25),
        ));

        // While the share is valid: several ticks pass, the verdict never moves
        // (an editor share keeps input) and the watch stays open.
        assert!(
            tokio::time::timeout(Duration::from_millis(200), next_can_input(&mut can_rx))
                .await
                .is_err(),
            "a valid editor share must not change the capability"
        );
        assert!(*can_rx.borrow(), "editor share still has input");

        AuthRepo::new(pool.clone())
            .revoke(&token)
            .await
            .expect("revoke the share");

        // One tick later the task is gone and the loop learns it must evict.
        let verdict = tokio::time::timeout(Duration::from_secs(2), next_can_input(&mut can_rx))
            .await
            .expect("the revoked viewer must be evicted within a tick");
        assert_eq!(
            verdict, None,
            "a revoked share closes the capability watch (= evict this socket)"
        );

        // S1-01: evicting the guest must NOT kill the owner's session. A share
        // token resolves to the owner, so the old "revoked user created it ⇒
        // kill" rule took the owner's live agent down with the guest.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let after = SessionsRepo::new(pool.clone())
            .get(&sid)
            .await
            .expect("session row survives the eviction");
        assert_eq!(
            after.status, before.status,
            "re-auth eviction must leave the session status untouched"
        );
        assert!(st.ctx.manager().get(&sid).await.is_ok());
    }

    /// Perf 01 F8: sockets presenting the same token to the same session
    /// share ONE re-auth pass; it stops once the last socket leaves, a later
    /// socket starts a fresh one, and a revocation still evicts every
    /// subscriber within a tick.
    #[tokio::test]
    async fn sockets_share_one_reauth_pass_per_token_and_session() {
        let pool = mem_pool().await;
        seed_user(&pool, "alice").await;
        seed_workspace(&pool, "ws1").await;
        let sid = insert_session(&SessionsRepo::new(pool.clone()), "ws1", "alice").await;
        let st = build(&pool).await;
        let token = mint_share(&pool, "alice", &sid, WorkspaceRole::Editor).await;
        let user = st
            .auth
            .authenticate(&token)
            .await
            .expect("share token authenticates")
            .effective_user;
        let live_auth = LiveTerminalAuth {
            viewer_device_id: None,
            scoped: true,
            device_id: None,
            managed_session_id: None,
            user,
            token: token.clone(),
            auth: st.auth.clone(),
        };
        let period = Duration::from_millis(25);
        let key: ReauthKey = (sid.clone(), token.clone(), period);
        let entries = || SHARED_REAUTH.iter().filter(|e| *e.key() == key).count();

        let a = shared_reauth(&st.ctx, &sid, live_auth.clone(), period);
        let b = shared_reauth(&st.ctx, &sid, live_auth.clone(), period);
        assert_eq!(entries(), 1, "one pass for both sockets");
        assert_eq!(SHARED_REAUTH.get(&key).unwrap().1.receiver_count(), 2);
        drop(a);
        drop(b);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while entries() > 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the unwatched pass never stopped"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let mut c = shared_reauth(&st.ctx, &sid, live_auth.clone(), period);
        let mut d = shared_reauth(&st.ctx, &sid, live_auth, period);
        assert!(*c.borrow_and_update() && *d.borrow_and_update());
        AuthRepo::new(pool.clone())
            .revoke(&token)
            .await
            .expect("revoke the share");
        for rx in [&mut c, &mut d] {
            let verdict = tokio::time::timeout(Duration::from_secs(2), next_can_input(rx))
                .await
                .expect("every subscriber is evicted within a tick");
            assert_eq!(verdict, None);
        }
        assert_eq!(entries(), 0, "a revoked pass leaves no registry entry");
    }

    // ── Flow control + search_result framing (SA-02 / SA-11) ──────────────

    /// SA-11: a matched line with a TAB (make output, Go/Java stack traces)
    /// or any other C0 byte used to produce invalid JSON, so the client's
    /// `JSON.parse` threw and the find bar spun forever.
    /// r3-05-01 follow-up: a view-only attach (`?view=1`) never resumes the
    /// CLI; the first REAL keystroke on it does, emulator replies never do, and
    /// a live process is never "woken" twice. Classic attaches keep resuming.
    #[test]
    fn view_only_attach_resumes_only_on_real_input() {
        let parse = |q: &str| {
            let uri: axum::http::Uri = format!("/ws/term/s{q}").parse().unwrap();
            Query::<AttachQuery>::try_from_uri(&uri)
                .unwrap()
                .0
                .view_only()
        };
        assert!(parse("?view=1"));
        assert!(parse("?token=abc&view=true"));
        assert!(!parse(""), "absent = classic attach");
        assert!(!parse("?token=abc"));
        assert!(!parse("?view=0"));

        assert!(resume_on_attach(true, false), "classic attach resumes");
        assert!(
            !resume_on_attach(true, true),
            "view-only attach never spawns"
        );
        assert!(
            !resume_on_attach(false, false),
            "read-only shares never spawn"
        );

        assert!(
            wakes_on_input(true, true, false),
            "typing wakes a dormant view"
        );
        assert!(
            !wakes_on_input(true, false, false),
            "DA/CPR replies never wake"
        );
        assert!(
            !wakes_on_input(true, true, true),
            "already live: plain input"
        );
        assert!(
            !wakes_on_input(false, true, false),
            "classic socket: unchanged"
        );
    }

    #[test]
    fn probe_frame_parses_and_ack_carries_echo_stats() {
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"probe","id":7}"#),
            Ok(ClientFrame::Probe { id: 7 })
        ));
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"probe"}"#),
            Ok(ClientFrame::Probe { id: 0 })
        ));
        let ack: serde_json::Value = serde_json::from_str(&probe_ack_frame(7, None)).unwrap();
        assert_eq!(ack["type"], "probe_ack");
        assert_eq!(ack["id"], 7);
        assert!(ack["echo"].is_null());
        let stats = otto_pty::EchoStats {
            last_ms: 1.5,
            avg_ms: 2.0,
            max_ms: 9.25,
            samples: 3,
        };
        let ack: serde_json::Value =
            serde_json::from_str(&probe_ack_frame(8, Some(stats))).unwrap();
        assert_eq!(ack["echo"]["last_ms"], 1.5);
        assert_eq!(ack["echo"]["max_ms"], 9.25);
        assert_eq!(ack["echo"]["samples"], 3);
    }

    #[test]
    fn search_result_frame_is_valid_json_for_tabs_and_control_bytes() {
        let text = "at\tmain.go:12\t\"quoted\" back\\slash \u{7} bell \u{8} bs \u{1b}esc\r\n";
        let query = "tab\t\"q\"";
        let frame = search_result_frame(query, vec![(42, text.to_string()), (7, "plain".into())]);
        let v: serde_json::Value =
            serde_json::from_str(&frame).expect("search_result must be valid JSON");
        assert_eq!(v["type"], "search_result");
        assert_eq!(v["query"], query);
        assert_eq!(v["matches"][0]["line"], 42);
        assert_eq!(v["matches"][0]["text"], text, "text round-trips byte-exact");
        assert_eq!(v["matches"][1]["line"], 7);
        assert_eq!(v["matches"][1]["text"], "plain");
        // Empty result set is still a well-formed frame.
        let empty: serde_json::Value =
            serde_json::from_str(&search_result_frame("x", Vec::new())).unwrap();
        assert_eq!(empty["matches"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn search_permits_are_independent_of_snapshot_permits() {
        // Exhaust every snapshot permit: scrollback search uses its own
        // bounded semaphore and must still acquire a permit immediately.
        let _held = SNAPSHOT_PERMITS
            .acquire_many(SNAPSHOT_CONCURRENCY as u32)
            .await
            .expect("acquire all snapshot permits");
        let got = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            SEARCH_PERMITS.acquire(),
        )
        .await;
        assert!(
            got.is_ok(),
            "search semaphore must not be starved by reconnect snapshot permits"
        );
    }

    #[test]
    fn client_pause_resume_frames_parse() {
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"pause"}"#),
            Ok(ClientFrame::Pause)
        ));
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"resume"}"#),
            Ok(ClientFrame::Resume)
        ));
    }

    #[test]
    fn flow_gate_pause_arms_auto_resume_and_resume_reports_state() {
        let mut gate = FlowGate::default();
        assert!(!gate.is_paused());
        assert!(!gate.resume(), "resume while open is a no-op");
        let t0 = tokio::time::Instant::now();
        gate.pause(t0);
        assert!(gate.is_paused());
        assert_eq!(gate.paused_until, Some(t0 + FLOW_AUTO_RESUME));
        // A repeated pause (client keep-alive) re-arms the deadline.
        let t1 = t0 + Duration::from_millis(1500);
        gate.pause(t1);
        assert_eq!(gate.paused_until, Some(t1 + FLOW_AUTO_RESUME));
        assert!(gate.resume(), "resume reports it was paused");
        assert!(!gate.is_paused());
    }

    /// A browser's automatic Pong lands within one ping interval, so an idle
    /// but healthy tab is never closed; two silent intervals is a dead peer.
    #[test]
    fn liveness_deadline_spares_a_ponging_idle_client() {
        assert!(!inbound_expired(PING_INTERVAL));
        assert!(!inbound_expired(INBOUND_DEADLINE));
        assert!(inbound_expired(INBOUND_DEADLINE + Duration::from_secs(1)));
    }

    /// The auto-resume arm fires once the deadline passes (a client that
    /// never sends `resume` cannot wedge the pane).
    #[tokio::test]
    async fn flow_deadline_fires_and_open_gate_never_does() {
        let at = tokio::time::Instant::now() + Duration::from_millis(20);
        tokio::time::timeout(Duration::from_secs(2), flow_deadline(Some(at)))
            .await
            .expect("deadline must fire");
        assert!(
            tokio::time::timeout(Duration::from_millis(50), flow_deadline(None))
                .await
                .is_err(),
            "an open gate has no deadline"
        );
    }

    /// pause → output skipped → resume ⇒ ONE snapshot replaces the backlog,
    /// then live output flows again. Mirrors the socket loop: while paused the
    /// output arm is disabled, so chunks pile up in this viewer's receiver.
    /// A test capture: a fixed snapshot plus a fresh subscription on `tx`
    /// (the real one takes both under the emulator lock), counting calls.
    fn test_capture(
        tx: &broadcast::Sender<Bytes>,
        data: &'static [u8],
        epoch: u64,
        calls: &Arc<std::sync::atomic::AtomicUsize>,
    ) -> impl FnOnce() -> Capture + Send + 'static {
        let tx = tx.clone();
        let calls = Arc::clone(calls);
        move || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            (data.to_vec(), epoch, tx.subscribe())
        }
    }

    #[tokio::test]
    async fn pause_skip_resume_sends_one_snapshot_then_streams() {
        let (tx, mut rx) = broadcast::channel::<Bytes>(8);
        let mut gate = FlowGate::default();
        gate.pause(tokio::time::Instant::now());
        // A flood while paused — more than the ring holds, so it also lags.
        for i in 0..20 {
            tx.send(Bytes::from(format!("y{i}\n"))).unwrap();
        }
        assert!(gate.resume());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let frame = resume_frame(
            &mut rx,
            test_capture(&tx, b"\x1b[Hsnapshot", 3, &calls),
            false,
        )
        .await
        .expect("skipped output must be replaced by a snapshot");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let v: serde_json::Value = serde_json::from_str(frame.json()).unwrap();
        assert_eq!(v["type"], "scrollback");
        assert_eq!(v["epoch"], 3);
        assert_eq!(
            B64.decode(v["data"].as_str().unwrap()).unwrap(),
            b"\x1b[Hsnapshot"
        );
        // The backlog is gone — none of it is forwarded after the snapshot…
        assert!(matches!(
            rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        // …and new output streams normally again.
        tx.send(Bytes::from_static(b"live")).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"live"));
    }

    /// A client `resync` (typed while its queue was dropped) always gets
    /// exactly one snapshot — even with nothing queued server-side — opens a
    /// paused gate, and nothing that was queued before it is forwarded after
    /// (it is already in the snapshot). A later `resume` is then a no-op.
    #[tokio::test]
    async fn client_resync_opens_the_gate_and_replaces_the_backlog_with_one_snapshot() {
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"resync","lines":2000}"#),
            Ok(ClientFrame::Resync {
                lines: 2000,
                cols: None,
                rows: None,
                viewport_only: false,
            })
        ));
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"resync"}"#),
            Ok(ClientFrame::Resync { lines: 0, .. })
        ));
        let (tx, mut rx) = broadcast::channel::<Bytes>(64);
        let mut gate = FlowGate::default();
        gate.pause(tokio::time::Instant::now());
        for i in 0..10 {
            tx.send(Bytes::from(format!("flood{i}\n"))).unwrap();
        }
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let frame = client_resync_frame(
            &mut gate,
            &mut rx,
            test_capture(&tx, b"screen", 9, &calls),
            false,
        )
        .await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!gate.is_paused(), "resync leaves the paused state");
        assert!(!gate.resume(), "a trailing resume finds the gate open");
        let v: serde_json::Value = serde_json::from_str(frame.json()).unwrap();
        assert_eq!(v["type"], "scrollback");
        assert_eq!(v["epoch"], 9);
        assert!(matches!(
            rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        // Nothing queued and not paused: still answers with a snapshot.
        let frame = client_resync_frame(
            &mut gate,
            &mut rx,
            test_capture(&tx, b"s2", 9, &calls),
            false,
        )
        .await;
        let v: serde_json::Value = serde_json::from_str(frame.json()).unwrap();
        assert_eq!(B64.decode(v["data"].as_str().unwrap()).unwrap(), b"s2");
        tx.send(Bytes::from_static(b"live")).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"live"));
    }

    /// Pausing with nothing produced meanwhile must NOT rebuild the client
    /// (a rebuild resets selection/scroll position for no reason).
    #[tokio::test]
    async fn resume_without_skipped_output_sends_nothing() {
        let (tx, mut rx) = broadcast::channel::<Bytes>(8);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        assert!(
            resume_frame(&mut rx, test_capture(&tx, b"", 0, &calls), false)
                .await
                .is_none()
        );
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no snapshot is taken when nothing was skipped"
        );
    }

    /// The resync hand-over is exact: output published after the capture
    /// arrives on the NEW receiver (never lost), and nothing queued before
    /// it is forwarded after the snapshot (never double-applied).
    #[tokio::test]
    async fn resync_swaps_to_the_capture_subscription() {
        let (tx, mut rx) = broadcast::channel::<Bytes>(64);
        tx.send(Bytes::from_static(b"before")).unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let frame = resync_frame(&mut rx, test_capture(&tx, b"snap", 4, &calls), false).await;
        let v: serde_json::Value = serde_json::from_str(frame.json()).unwrap();
        assert_eq!(v["epoch"], 4);
        assert!(matches!(
            rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        tx.send(Bytes::from_static(b"after")).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"after"));
    }

    /// The attach `scrollback` reply against a REAL PTY: output that was
    /// queued on the viewer's attach-time subscription is already in the
    /// snapshot, so after the reply (built like `resync`) it must not arrive
    /// on the live stream again — it used to be painted twice.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scrollback_reply_never_double_applies_queued_output() {
        let spec = otto_pty::CommandSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "sleep 0.3; printf QUEUED-MARK; sleep 5".into()],
            cwd: None,
            env: vec![],
        };
        let h = Arc::new(PtyHandle::spawn(&spec).expect("spawn"));
        // The attach-time subscription (`out_rx`).
        let mut rx = h.subscribe();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !String::from_utf8_lossy(&h.snapshot_with_history(10)).contains("QUEUED-MARK") {
            assert!(
                tokio::time::Instant::now() < deadline,
                "marker never printed"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let frame = resync_frame(&mut rx, pty_capture(&h, 100), false).await;
        let v: serde_json::Value = serde_json::from_str(frame.json()).unwrap();
        let data = B64.decode(v["data"].as_str().unwrap()).unwrap();
        assert!(String::from_utf8_lossy(&data).contains("QUEUED-MARK"));
        // Nothing already in the snapshot is streamed after it.
        let mut streamed = Vec::new();
        while let Ok(chunk) = rx.try_recv() {
            streamed.extend_from_slice(&chunk);
        }
        assert!(
            !String::from_utf8_lossy(&streamed).contains("QUEUED-MARK"),
            "queued output was delivered in both the snapshot and the live stream"
        );
        let _ = h.kill();
    }

    // ── Credit-based flow control ─────────────────────────────────────────

    const KB: u64 = 1024;

    fn sent_len(step: &CreditStep) -> usize {
        match step {
            CreditStep::Send(b) => b.len(),
            _ => 0,
        }
    }

    #[test]
    fn credit_and_ack_frames_parse_and_the_window_is_clamped() {
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"credit","window":1048576}"#),
            Ok(ClientFrame::Credit {
                window: 1_048_576,
                binary_snapshots: false
            })
        ));
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"credit"}"#),
            Ok(ClientFrame::Credit {
                window: 0,
                binary_snapshots: false
            })
        ));
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(
                r#"{"type":"credit","window":1048576,"binary_snapshots":true}"#
            ),
            Ok(ClientFrame::Credit {
                binary_snapshots: true,
                ..
            })
        ));
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"ack","bytes":65536}"#),
            Ok(ClientFrame::Ack { bytes: 65_536 })
        ));
        assert_eq!(CreditGate::new(0).window, CREDIT_WINDOW_DEFAULT);
        assert_eq!(CreditGate::new(1).window, CREDIT_WINDOW_MIN);
        assert_eq!(CreditGate::new(u64::MAX).window, CREDIT_WINDOW_MAX);
        let grant: serde_json::Value =
            serde_json::from_str(&CreditGate::new(512 * KB).grant_frame()).unwrap();
        assert_eq!(grant["type"], "credit");
        assert_eq!(grant["window"], 512 * KB);
    }

    /// Normal output (the client keeps up) passes straight through, frame for
    /// frame — identical to the no-credit path.
    #[test]
    fn credit_normal_output_is_untouched() {
        let now = tokio::time::Instant::now();
        let mut g = CreditGate::new(1024 * KB);
        let mut acked = 0u64;
        for i in 0..10_000u64 {
            let chunk = format!("line {i}\r\n").into_bytes();
            let n = chunk.len();
            assert_eq!(
                g.push(chunk.clone(), now),
                CreditStep::Send(Bytes::from(chunk))
            );
            acked += n as u64;
            if i % 100 == 0 {
                assert_eq!(g.ack(acked, now), CreditStep::Idle);
            }
        }
        assert!(!g.waiting());
        assert!(g.stall_deadline().is_none());
    }

    /// THE property: whatever the producer's rate, the client never has more
    /// than `window` unacknowledged bytes, and a burst up to 2 × window is
    /// delivered losslessly and in order.
    #[test]
    fn credit_bounds_unacked_bytes_independent_of_send_rate() {
        let now = tokio::time::Instant::now();
        for burst in [1usize, 2, 8, 64] {
            let mut g = CreditGate::new(1024 * KB);
            let mut delivered: Vec<u8> = Vec::new();
            let mut produced: Vec<u8> = Vec::new();
            let mut client_backlog = 0u64;
            let mut consumed = 0u64;
            let mut peak = 0u64;
            // 2 MB total arrives `burst` 64 KB chunks per client parse step.
            let mut seq = 0u8;
            while produced.len() < 2 * 1024 * 1024 {
                for _ in 0..burst {
                    if produced.len() >= 2 * 1024 * 1024 {
                        break;
                    }
                    let chunk: Vec<u8> =
                        (0..64 * 1024).map(|i| seq.wrapping_add(i as u8)).collect();
                    seq = seq.wrapping_add(1);
                    produced.extend_from_slice(&chunk);
                    if let CreditStep::Send(b) = g.push(chunk, now) {
                        client_backlog += b.len() as u64;
                        delivered.extend_from_slice(&b);
                    }
                    peak = peak.max(client_backlog);
                    assert!(
                        g.unacked() <= g.window,
                        "burst {burst}: unacked {} > window",
                        g.unacked()
                    );
                }
                // The client parses 64 KB and acks.
                let parsed = client_backlog.min(64 * KB);
                client_backlog -= parsed;
                consumed += parsed;
                if let CreditStep::Send(b) = g.ack(consumed, now) {
                    client_backlog += b.len() as u64;
                    delivered.extend_from_slice(&b);
                }
                peak = peak.max(client_backlog);
            }
            // Drain the rest.
            while client_backlog > 0 || !g.held.is_empty() {
                consumed += client_backlog;
                client_backlog = 0;
                match g.ack(consumed, now) {
                    CreditStep::Send(b) => {
                        client_backlog += b.len() as u64;
                        delivered.extend_from_slice(&b);
                    }
                    CreditStep::Idle => {}
                    CreditStep::Resync => panic!("burst {burst}: a 2 × window burst must not skip"),
                }
            }
            assert!(
                peak <= 1024 * KB,
                "burst {burst}: client backlog peaked at {peak}"
            );
            assert_eq!(delivered, produced, "burst {burst}: lossless and in order");
        }
    }

    /// Past window + one held window the backlog is skipped and replaced by
    /// ONE snapshot once the client drained to a quarter window.
    #[test]
    fn credit_flood_skips_to_one_snapshot_at_a_quarter_window() {
        let now = tokio::time::Instant::now();
        let mut g = CreditGate::new(1024 * KB);
        let chunk = || vec![b'y'; 64 * 1024];
        let mut sent = 0usize;
        for _ in 0..16 {
            sent += sent_len(&g.push(chunk(), now));
        }
        assert_eq!(sent as u64, g.window, "the first window goes out");
        for _ in 0..16 {
            assert_eq!(g.push(chunk(), now), CreditStep::Idle, "held");
        }
        assert_eq!(g.held.len() as u64, g.window);
        assert!(!g.skipped);
        assert_eq!(g.push(chunk(), now), CreditStep::Idle);
        assert!(
            g.skipped && g.held.is_empty(),
            "overflow drops the held bytes"
        );
        // Everything after the skip is discarded without buffering.
        for _ in 0..100 {
            assert_eq!(g.push(chunk(), now), CreditStep::Idle);
            assert!(g.held.is_empty());
        }
        // The client drains: no snapshot until ≤ window/4 unacked, then one.
        assert_eq!(g.ack(512 * KB, now), CreditStep::Idle);
        assert_eq!(g.ack(768 * KB, now), CreditStep::Resync);
        assert!(!g.skipped);
        assert_eq!(g.ack(1024 * KB, now), CreditStep::Idle, "exactly one");
        // …and live output streams again.
        assert_eq!(sent_len(&g.push(b"live".to_vec(), now)), 4);
    }

    /// ^C while more than a window behind: the held backlog becomes a
    /// snapshot instead of making the user watch it scroll past.
    #[test]
    fn credit_input_while_behind_skips_the_held_backlog() {
        let now = tokio::time::Instant::now();
        let mut g = CreditGate::new(256 * KB);
        g.push(vec![0; 256 * 1024], now);
        g.push(vec![1; 100 * 1024], now);
        assert_eq!(g.held.len(), 100 * 1024);
        g.skip_on_input(true, now);
        assert!(g.skipped && g.held.is_empty());
        // The client's resync (queue dropped + acked) answers it; the socket
        // loop marks the gate superseded after sending that snapshot.
        g.superseded();
        assert_eq!(g.ack(256 * KB, now), CreditStep::Idle);
        assert_eq!(sent_len(&g.push(b"^C".to_vec(), now)), 2);
        // Input while caught up changes nothing.
        let mut h = CreditGate::new(256 * KB);
        h.push(vec![0; 1024], now);
        h.skip_on_input(true, now);
        assert!(!h.skipped);
    }

    /// Automatic terminal responses preserve pending output; legacy clients
    /// without the flag still represent explicit input.
    #[test]
    fn credit_emulator_reply_preserves_held_output() {
        let now = tokio::time::Instant::now();
        let mut gate = CreditGate::new(64 * KB);
        gate.push(vec![0; 64 * 1024], now);
        gate.push(b"held output".to_vec(), now);
        let reply = serde_json::from_str::<ClientFrame>(
            r#"{"type":"input","data":"G1swOzBS","user":false}"#,
        )
        .unwrap();
        let ClientFrame::Input { user, .. } = reply else {
            panic!("input expected")
        };
        gate.skip_on_input(user, now);
        assert!(!gate.skipped);
        assert_eq!(
            gate.ack(64 * KB, now),
            CreditStep::Send(Bytes::from_static(b"held output"))
        );
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"input","data":"Aw=="}"#),
            Ok(ClientFrame::Input { user: true, .. })
        ));
    }

    /// Stale / duplicate / future acks are harmless.
    #[test]
    fn credit_ack_is_cumulative_and_clamped() {
        let now = tokio::time::Instant::now();
        let mut g = CreditGate::new(64 * KB);
        g.push(vec![0; 64 * 1024], now);
        assert_eq!(g.push(vec![1; 10], now), CreditStep::Idle);
        assert_eq!(
            g.ack(u64::MAX, now),
            CreditStep::Send(Bytes::from(vec![1u8; 10]))
        );
        assert_eq!(g.acked, 64 * KB, "clamped to what was sent");
        assert_eq!(g.ack(5, now), CreditStep::Idle, "a regression is ignored");
        assert_eq!(g.acked, 64 * KB);
    }

    /// R2 P0: bytes charged to the window but dropped before delivery (the
    /// writer discarding a superseded generation, a full writer queue) are
    /// refunded, so repeated resyncs never leak the window shut. Before the
    /// fix `unacked` stayed above `window / 4` forever and the owed snapshot
    /// never went out.
    #[test]
    fn credit_refund_of_undelivered_bytes_reopens_the_window() {
        let now = tokio::time::Instant::now();
        let mut g = CreditGate::new(64 * KB);
        // A full window charged; the client only ever receives 16 KB of it
        // (the rest is discarded by the writer after a snapshot).
        assert_eq!(sent_len(&g.push(vec![0; 64 * 1024], now)), 64 * 1024);
        assert_eq!(g.ack(16 * KB, now), CreditStep::Idle);
        g.forgive(); // stall: owes one snapshot once ≤ window/4 unacked
        assert_eq!(g.ack(16 * KB, now), CreditStep::Idle, "no ack can help");
        // The writer reports the 48 KB it threw away → the snapshot is due.
        assert_eq!(g.refund(48 * KB, now), CreditStep::Resync);
        assert_eq!(g.unacked(), 0);
        // …and live output streams again at full window.
        assert_eq!(sent_len(&g.push(vec![1; 64 * 1024], now)), 64 * 1024);
        // A refund can never drop below what the client already acked.
        assert_eq!(g.ack(64 * KB, now), CreditStep::Idle);
        g.refund(u64::MAX, now);
        assert_eq!(g.sent, g.acked);
    }

    /// R2 P0: the writer discards frames of a superseded generation and
    /// reports exactly the credited ones back (uncredited frames are not
    /// counted by the client either).
    #[tokio::test]
    async fn writer_refunds_credited_frames_it_discards() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::<Message>::new()));
        let sink_seen = seen.clone();
        let sink = Box::pin(futures_util::sink::unfold((), move |(), m: Message| {
            let s = sink_seen.clone();
            async move {
                s.lock().unwrap().push(m);
                Ok::<_, std::convert::Infallible>(())
            }
        }));
        let (ctrl_tx, ctrl_rx) = mpsc::channel(4);
        let (out_tx, out_rx) = mpsc::channel(8);
        let refund = Arc::new(CreditRefund::default());
        let frame = |gen, n: usize, credited| OutFrame {
            gen,
            bytes: Bytes::from(vec![b'x'; n]),
            credited,
        };
        // Queued before the snapshot (gen 0) — superseded once gen 1 lands.
        out_tx.send(frame(0, 100, true)).await.unwrap();
        out_tx.send(frame(0, 7, false)).await.unwrap();
        ctrl_tx
            .send(WriterItem::Snapshot {
                gen: 1,
                status: None,
                grid: None,
                snap: Snap::build(Vec::new(), 1, false),
            })
            .await
            .unwrap();
        out_tx.send(frame(1, 5, true)).await.unwrap();
        drop(out_tx);
        run_ws_writer(sink, ctrl_rx, out_rx, refund.clone()).await;
        drop(ctrl_tx);
        assert_eq!(refund.take(), 100, "only the credited, discarded frame");
        let binaries: Vec<usize> = seen
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                Message::Binary(b) => Some(b.len()),
                _ => None,
            })
            .collect();
        assert!(binaries.contains(&5) && !binaries.contains(&100));
    }

    /// A stalled client is never sent more than the window: the stall
    /// deadline drops the held output and owes ONE snapshot, and the client's
    /// own acks (it acks what it parses and drops) bring it — no deadlock.
    #[test]
    fn credit_stall_deadline_degrades_to_a_snapshot_without_reopening() {
        let t0 = tokio::time::Instant::now();
        let mut g = CreditGate::new(64 * KB);
        g.push(vec![0; 64 * 1024], t0);
        assert!(g.stall_deadline().is_none(), "full but nothing waiting");
        g.push(vec![1; 10], t0);
        assert_eq!(g.stall_deadline(), Some(t0 + FLOW_AUTO_RESUME));
        // Progress restarts the clock.
        let t1 = t0 + Duration::from_millis(1500);
        assert_eq!(
            g.ack(1024, t1),
            CreditStep::Send(Bytes::from(vec![1u8; 10]))
        );
        assert!(g.stall_deadline().is_none(), "nothing held any more");
        // 1014 bytes of credit left: those go out, the rest waits.
        assert_eq!(sent_len(&g.push(vec![2; 2048], t1)), 1014);
        assert_eq!(g.stall_deadline(), Some(t1 + FLOW_AUTO_RESUME));
        let unacked = g.unacked();
        g.forgive();
        assert_eq!(
            g.unacked(),
            unacked,
            "acked stays truthful: the window is not reopened"
        );
        assert!(
            g.held.is_empty() && g.skipped,
            "held output becomes one owed snapshot"
        );
        assert!(
            g.stall_deadline().is_none(),
            "not re-armed while nothing moves"
        );
        // More output while stalled: nothing is sent or buffered.
        for _ in 0..50 {
            assert_eq!(g.push(vec![3; 4096], t1), CreditStep::Idle);
        }
        assert!(g.held.is_empty() && g.stall_deadline().is_none());
        // The client wakes and acks what it parsed: one snapshot at ≤ window/4.
        assert_eq!(g.ack(g.sent - 32 * 1024, t1), CreditStep::Idle);
        assert_eq!(g.ack(g.sent - 1000, t1), CreditStep::Resync);
        assert_eq!(g.ack(g.sent, t1), CreditStep::Idle, "exactly one");
        assert_eq!(sent_len(&g.push(b"live".to_vec(), t1)), 4, "streams again");
    }

    /// r3-10-07: repeated ≥ 2 s stalls under a continuous producer used to
    /// forgive a window each time; the unacked backlog must stay ≤ window.
    #[test]
    fn credit_repeated_stalls_never_exceed_the_window() {
        let mut now = tokio::time::Instant::now();
        let mut g = CreditGate::new(256 * KB);
        let mut client_backlog = 0u64;
        let mut consumed = 0u64;
        for cycle in 0..20 {
            // A burst while the client is wedged (acks nothing).
            for _ in 0..40 {
                if let CreditStep::Send(b) = g.push(vec![b'x'; 16 * 1024], now) {
                    client_backlog += b.len() as u64;
                }
                assert!(
                    g.unacked() <= g.window,
                    "cycle {cycle}: unacked {} > window",
                    g.unacked()
                );
            }
            if let Some(at) = g.stall_deadline() {
                now = at;
                g.forgive();
            }
            assert!(
                client_backlog <= g.window,
                "cycle {cycle}: client holds {client_backlog}"
            );
            // Every other cycle the client drains everything it holds.
            if cycle % 2 == 1 {
                consumed += client_backlog;
                client_backlog = 0;
                match g.ack(consumed, now) {
                    CreditStep::Send(b) => client_backlog += b.len() as u64,
                    CreditStep::Resync => g.superseded(),
                    CreditStep::Idle => {}
                }
            }
        }
    }

    /// Any snapshot supersedes held output: nothing held is sent after it.
    #[test]
    fn credit_snapshot_supersedes_held_output() {
        let now = tokio::time::Instant::now();
        let mut g = CreditGate::new(64 * KB);
        g.push(vec![0; 64 * 1024], now);
        g.push(vec![1; 1000], now);
        g.superseded();
        assert!(g.held.is_empty() && !g.skipped && g.stall_deadline().is_none());
        assert_eq!(g.ack(64 * KB, now), CreditStep::Idle);
    }

    /// Attach-with-grid (perf 01 F1): `scrollback`/`resync` carry the client's
    /// grid optionally; old clients (no grid) still parse. The requested depth
    /// (perf 01 F4) is what later server-initiated snapshots reuse: `0` = the
    /// full retained depth, larger values are clamped to it.
    #[test]
    fn scrollback_frame_carries_an_optional_grid_and_depth() {
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(
                r#"{"type":"scrollback","lines":2000,"cols":132,"rows":40}"#
            ),
            Ok(ClientFrame::Scrollback {
                lines: 2000,
                cols: Some(132),
                rows: Some(40),
                viewport_only: false,
            })
        ));
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"scrollback","lines":10000}"#),
            Ok(ClientFrame::Scrollback {
                lines: 10000,
                cols: None,
                rows: None,
                viewport_only: false,
            })
        ));
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(
                r#"{"type":"resync","lines":500,"cols":80,"rows":24}"#
            ),
            Ok(ClientFrame::Resync {
                lines: 500,
                cols: Some(80),
                rows: Some(24),
                viewport_only: false,
            })
        ));
        assert_eq!(requested_history(0), DEFAULT_ATTACH_HISTORY_LINES);
        assert_eq!(requested_history(2000), 2000);
        assert_eq!(requested_history(10_000), DEFAULT_ATTACH_HISTORY_LINES);
        assert_eq!(SNAPSHOT_CONCURRENCY, 12);
        assert_eq!(requested_snapshot_lines(0, true), 0);
        assert_eq!(
            requested_snapshot_lines(4000, true),
            otto_pty::SHALLOW_MIRROR_SCROLLBACK
        );
        assert_eq!(requested_snapshot_lines(32, true), 32);
        assert_eq!(
            requested_snapshot_lines(0, false),
            DEFAULT_ATTACH_HISTORY_LINES
        );
        assert_eq!(
            shallow_resync_lines(4000),
            otto_pty::SHALLOW_MIRROR_SCROLLBACK
        );
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(
                r#"{"type":"scrollback","lines":0,"viewport_only":true}"#
            ),
            Ok(ClientFrame::Scrollback {
                lines: 0,
                viewport_only: true,
                ..
            })
        ));
        assert!(matches!(
            serde_json::from_str::<ClientFrame>(
                r#"{"type":"resync","lines":64,"viewport_only":true}"#
            ),
            Ok(ClientFrame::Resync {
                lines: 64,
                viewport_only: true,
                ..
            })
        ));
    }

    #[test]
    fn perf_guard_ws_snapshot_concurrency_and_shallow_attach_caps() {
        const { assert!(SNAPSHOT_CONCURRENCY >= 12) };
        assert_eq!(
            requested_snapshot_lines(4000, true),
            otto_pty::SHALLOW_MIRROR_SCROLLBACK,
            "viewport_only attach must clamp 4000-line requests to shallow mirror cap"
        );
        assert_eq!(
            shallow_resync_lines(4000),
            otto_pty::SHALLOW_MIRROR_SCROLLBACK,
            "shallow resync must clamp deep requests to 0-IPC mirror depth"
        );
        assert_eq!(requested_snapshot_lines(0, true), 0);
    }

    /// W2-A1: a mid-flight `grid_revision` tick during a deep (4,000-line)
    /// snapshot must NOT discard the deep snapshot and re-request another
    /// 4,000-line snapshot; it delivers the deep snapshot, updates the grid,
    /// and emits a compact 0-line screen repaint straight from the mirror.
    #[tokio::test]
    async fn mid_flight_grid_revision_tick_repaints_from_mirror_without_discarding_deep_snapshot() {
        let pool = mem_pool().await;
        let state = build(&pool).await;
        let handle = Arc::new(
            PtyHandle::spawn_sized(
                &otto_pty::CommandSpec {
                    program: "/bin/sh".into(),
                    args: vec!["-c".into(), "printf 'LIVE_SCREEN\\n'; exec cat".into()],
                    cwd: None,
                    env: vec![],
                },
                120,
                30,
            )
            .expect("spawn"),
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !handle
            .screen_rows()
            .iter()
            .any(|r| r.contains("LIVE_SCREEN"))
        {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<WriterItem>(16);
        let (out_tx, mut out_rx_writer) = mpsc::channel::<OutFrame>(16);
        let (input_q, _input_res_rx) = spawn_input_queue(|_, _| async { Ok(()) }, |_| {});
        let (grid_tx, grid_rx) = watch::channel(crate::grid::GridState {
            cols: 120,
            rows: 30,
            owner: Some(1),
        });

        let rev1 = handle.grid_revision();
        let (cols1, rows1) = handle.size();
        let deep_snap = Snap::build_at(
            b"DEEP_4000_LINE_HISTORY".to_vec(),
            handle.spawn_seq(),
            true,
            Some(SnapshotGrid {
                cols: cols1,
                rows: rows1,
                revision: rev1,
            }),
        );
        let built = BuiltSnapshot {
            snap: deep_snap,
            captured: Some(SnapshotGrid {
                cols: cols1,
                rows: rows1,
                revision: rev1,
            }),
            lines: DEFAULT_ATTACH_HISTORY_LINES,
            output: Some(handle.subscribe()),
            status: None,
            grid_force: false,
            new_handle: None,
            new_exit: None,
        };

        // Simulate a mid-flight resize ticking `grid_revision` before finish_snapshot runs.
        handle.resize(100, 30).expect("resize");
        let _ = grid_tx.send(crate::grid::GridState {
            cols: 100,
            rows: 30,
            owner: Some(1),
        });
        assert_ne!(handle.grid_revision(), rev1);

        let mut conn = TerminalConn {
            ctrl_tx,
            out_tx,
            refund: Arc::new(CreditRefund::default()),
            snap_gen: 0,
            snap_task: None,
            ctx: state.ctx,
            session_id: "s1".into(),
            conn_id: 1,
            conn_label: "Terminal #1".into(),
            can_input: true,
            writer_read_only: false,
            view_only: false,
            resize_coalescer: otto_pty::resize_coalesce::ResizeCoalescer::new(60),
            resize_flush_at: None,
            attached_at: tokio::time::Instant::now(),
            handle: Some(Arc::clone(&handle)),
            out_rx: None,
            exit_rx: None,
            grid_rx: Some(grid_rx),
            warned_forbidden: false,
            warned_input: false,
            flow: FlowGate::default(),
            credit: Some(CreditGate::new(0)),
            binary_snapshots: true,
            history: DEFAULT_ATTACH_HISTORY_LINES,
            has_sent_snapshot: false,
            input_user: "u1".into(),
            input_scoped: false,
            input_q,
            deferred: DeferredInput::default(),
            search_task: None,
            wake_task: None,
            wake_buf: WakeInputBuffer::default(),
        };

        conn.finish_snapshot(built).await.expect("finish snapshot");
        assert!(
            conn.snap_task.is_none(),
            "must not spawn a second 4,000-line snapshot task on mid-flight grid_revision tick"
        );
        assert!(conn.has_sent_snapshot);
        assert!(conn.out_rx.is_some());

        // 1. Deep snapshot delivered (not discarded!).
        match ctrl_rx.try_recv().expect("snapshot item") {
            WriterItem::Snapshot {
                snap: Snap::Binary { data, .. },
                ..
            } => assert_eq!(&data[..], b"DEEP_4000_LINE_HISTORY"),
            _ => panic!("expected binary deep snapshot"),
        }
        // 2. Updated grid frame (100x30) delivered right after.
        match ctrl_rx.try_recv().expect("grid frame") {
            WriterItem::Frame(Message::Text(txt)) => {
                let v: serde_json::Value = serde_json::from_str(txt.as_str()).unwrap();
                assert_eq!(v["type"], "grid");
                assert_eq!(v["cols"], 100);
                assert_eq!(v["rows"], 30);
            }
            _ => panic!("expected updated grid text frame"),
        }
        // 3. Compact 0-line screen repaint emitted from mirror.
        let repaint = out_rx_writer.try_recv().expect("0-line screen repaint");
        assert!(
            String::from_utf8_lossy(&repaint.bytes).contains("LIVE_SCREEN"),
            "screen repaint missing current viewport"
        );
        assert!(
            repaint.bytes.len() < 4096,
            "0-line mirror repaint should be compact, got {} B",
            repaint.bytes.len()
        );
        let _ = handle.kill();
    }

    /// OT-05.01: When PTY write for seq 1 fails and seq 2 succeeds in a later
    /// flush, the input writer emits `Err { seqs: [1] }` and then
    /// `Ok(Some(InputAckPayload { seq: 2, seqs: [2], bytes: 5 }))` — NEVER
    /// including seq 1 in seq 2's ack. Also verifies a partial split-write
    /// failure prevents false confirmation on the trailing sub-chunk.
    #[tokio::test]
    async fn ot_05_01_failed_seq1_then_succeeded_seq2_reports_exact_seqs() {
        let attempt = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempt_c = Arc::clone(&attempt);
        let (q, mut res_rx) = spawn_input_queue_with_ack(
            move |_bytes, _user| {
                let n = attempt_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async move {
                    if n == 0 {
                        Err("pty write failed for seq 1".to_string())
                    } else {
                        Ok(())
                    }
                }
            },
            |_| {},
        );
        let mut deferred = DeferredInput::default();
        deferred.push_with_seq(&q, b"cmd1\n".to_vec(), true, None, Some(1));
        let first = res_rx.recv().await.expect("seq 1 outcome");
        assert_eq!(
            first,
            InputWriteOutcome::Err {
                message: "pty write failed for seq 1".to_string(),
                seqs: vec![1],
            }
        );

        deferred.push_with_seq(&q, b"cmd2\n".to_vec(), true, None, Some(2));
        let second = res_rx.recv().await.expect("seq 2 outcome");
        assert_eq!(
            second,
            InputWriteOutcome::Ok(Some(InputAckPayload {
                seq: 2,
                seqs: vec![2],
                bytes: 5,
            }))
        );

        // Partial split-chunk failure (>64 KiB payload): sub-chunk 0 fails,
        // sub-chunk 1 succeeds -> seq 3 must NOT be acknowledged as Ok.
        let split_attempt = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let split_c = Arc::clone(&split_attempt);
        let (q2, mut res_rx2) = spawn_input_queue_with_ack(
            move |_bytes, _user| {
                let n = split_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async move {
                    if n == 0 {
                        Err("first half failed".to_string())
                    } else {
                        Ok(())
                    }
                }
            },
            |_| {},
        );
        let mut deferred2 = DeferredInput::default();
        let big = vec![b'z'; INPUT_COALESCE_BYTES + 128];
        deferred2.push_with_seq(&q2, big, true, None, Some(3));
        let mut outcomes = Vec::new();
        while let Ok(Some(o)) =
            tokio::time::timeout(Duration::from_millis(200), res_rx2.recv()).await
        {
            outcomes.push(o);
            if !deferred2.jobs.is_empty() {
                deferred2.release(&q2);
            }
            if outcomes.len() >= 3 {
                break;
            }
        }
        assert!(
            outcomes
                .iter()
                .any(|o| matches!(o, InputWriteOutcome::Err { seqs, .. } if seqs.contains(&3))),
            "split payload with failed first chunk must report seq 3 failed: {outcomes:?}"
        );
        assert!(
            !outcomes
                .iter()
                .any(|o| matches!(o, InputWriteOutcome::Ok(Some(ack)) if ack.seqs.contains(&3))),
            "split payload with failed first chunk must NEVER ack seq 3: {outcomes:?}"
        );
    }

    /// OT-05.17: Attach B read-only while A writes; disconnect B; let A leave;
    /// reconnect B -> B's initial attach authority MUST be `read_write` (emitted
    /// unconditionally on every attach) so B's client clears its stale read-only hold.
    #[tokio::test]
    async fn ot_05_17_owner_departure_during_second_client_outage_sends_read_write_on_reconnect() {
        let pool = mem_pool().await;
        let state = build(&pool).await;
        let mgr = state.ctx.manager();
        let sid: Id = "sess-ot0517".into();

        // Client A attaches and claims write authority.
        let guard_a = mgr.attach(&sid);
        mgr.claim_active_writer(&sid, guard_a.conn_id(), "Desktop A".to_string());

        // Client B attaches while A is active -> receives `offer_read_only`.
        let guard_b = mgr.attach(&sid);
        let offer_b1 = mgr.evaluate_writer_reattach(&sid, guard_b.conn_id(), true);
        assert!(matches!(offer_b1, ReattachOffer::OfferReadOnly { .. }));
        let frame_b1: serde_json::Value =
            serde_json::from_str(&writer_authority_frame(&offer_b1, None)).unwrap();
        assert_eq!(frame_b1["type"], "writer_authority");
        assert_eq!(frame_b1["mode"], "offer_read_only");
        assert_eq!(frame_b1["active_writer"]["label"], "Desktop A");

        // B disconnects; while B is offline, A leaves.
        drop(guard_b);
        drop(guard_a);
        assert!(mgr.active_writer(&sid).is_none());

        // B reconnects to the now-free session -> attach unconditionally emits
        // `writer_authority` with `mode: "read_write"`.
        let guard_b2 = mgr.attach(&sid);
        let offer_b2 = mgr.evaluate_writer_reattach(&sid, guard_b2.conn_id(), true);
        assert!(matches!(offer_b2, ReattachOffer::ReadWrite));
        let frame_b2: serde_json::Value =
            serde_json::from_str(&writer_authority_frame(&offer_b2, None)).unwrap();
        assert_eq!(frame_b2["type"], "writer_authority");
        assert_eq!(frame_b2["mode"], "read_write");
        assert!(frame_b2["active_writer"].is_null());
        drop(guard_b2);
    }

    /// OT-05.26: Rapid resize burst + collapsed 0x0 frame routed through
    /// `TerminalConn::on_client_frame` + trailing `flush_final` applies bounded
    /// intermediate resizes and the exact final PTY dimensions on Pane A while
    /// leaving sibling Pane B's PTY dimensions completely unaffected.
    #[tokio::test]
    async fn ot_05_26_wired_resize_burst_and_collapse_applies_final_pty_size_per_pane() {
        let pool = mem_pool().await;
        let state = build(&pool).await;
        let mgr = state.ctx.manager();

        let make_pty = |cols: u16, rows: u16| {
            Arc::new(
                PtyHandle::spawn_sized(
                    &otto_pty::CommandSpec {
                        program: "/bin/sh".into(),
                        args: vec!["-c".into(), "exec cat".into()],
                        cwd: None,
                        env: vec![],
                    },
                    cols,
                    rows,
                )
                .expect("spawn pty"),
            )
        };

        let handle_a = make_pty(80, 24);
        let handle_b = make_pty(100, 30);
        let sid_a: Id = "sess-ot0526-a".into();
        let sid_b: Id = "sess-ot0526-b".into();
        mgr.register_test_handle(&sid_a, Arc::clone(&handle_a));
        mgr.register_test_handle(&sid_b, Arc::clone(&handle_b));

        let guard_a = mgr.attach(&sid_a);
        let guard_b = mgr.attach(&sid_b);
        mgr.claim_input_authority(&sid_a, guard_a.conn_id());
        mgr.claim_input_authority(&sid_b, guard_b.conn_id());

        let (ctrl_tx, _ctrl_rx) = mpsc::channel::<WriterItem>(16);
        let (out_tx, _out_rx) = mpsc::channel::<OutFrame>(16);
        let (input_q, _input_res_rx) = spawn_input_queue(|_, _| async { Ok(()) }, |_| {});
        let mut conn_a = TerminalConn {
            ctrl_tx,
            out_tx,
            refund: Arc::new(CreditRefund::default()),
            snap_gen: 0,
            snap_task: None,
            ctx: Arc::clone(&state.ctx),
            session_id: sid_a.clone(),
            conn_id: guard_a.conn_id(),
            conn_label: "Pane A".into(),
            can_input: true,
            writer_read_only: false,
            view_only: false,
            resize_coalescer: otto_pty::resize_coalesce::ResizeCoalescer::new(60),
            resize_flush_at: None,
            attached_at: tokio::time::Instant::now(),
            handle: Some(Arc::clone(&handle_a)),
            out_rx: None,
            exit_rx: None,
            grid_rx: None,
            warned_forbidden: false,
            warned_input: false,
            flow: FlowGate::default(),
            credit: None,
            binary_snapshots: false,
            history: DEFAULT_ATTACH_HISTORY_LINES,
            has_sent_snapshot: true,
            input_user: "u1".into(),
            input_scoped: false,
            input_q,
            deferred: DeferredInput::default(),
            search_task: None,
            wake_task: None,
            wake_buf: WakeInputBuffer::default(),
        };

        // Rapid burst of 15 resizes + collapsed 0x0 frame via real WS frame handler.
        let mut immediate_applies = 0usize;
        for i in 1..=15u16 {
            let before = handle_a.size();
            conn_a
                .on_client_frame(ClientFrame::Resize {
                    cols: 80 + i,
                    rows: 24 + (i % 4),
                })
                .await
                .unwrap();
            if handle_a.size() != before {
                immediate_applies += 1;
            }
        }
        // Collapsed 0x0 frame must be ignored without clobbering pending final (95x27).
        conn_a
            .on_client_frame(ClientFrame::Resize { cols: 0, rows: 0 })
            .await
            .unwrap();
        assert!(
            immediate_applies <= 2,
            "rapid 15-frame resize burst must coalesce intermediate PTY resizes (got {immediate_applies})"
        );
        assert!(
            conn_a.resize_flush_at.is_some(),
            "trailing flush deadline must be armed for final settled size"
        );

        // Execute trailing flush as the select! loop does once settle window elapses.
        let now_ms = conn_a.attached_at.elapsed().as_millis() as u64 + 65;
        let final_dims = conn_a.resize_coalescer.flush_final(now_ms);
        assert_eq!(final_dims, Some((95, 27)));
        if let Some((c, r)) = final_dims {
            conn_a.resize_if_owner(Some(c), Some(r)).await;
        }
        assert_eq!(
            handle_a.size(),
            (95, 27),
            "final settled dimensions must be applied to Pane A's real PTY"
        );
        assert_eq!(
            handle_b.size(),
            (100, 30),
            "sibling Pane B's real PTY must remain completely unaffected"
        );
        let _ = handle_a.kill();
        let _ = handle_b.kill();
        drop(guard_a);
        drop(guard_b);
    }
}

#[cfg(test)]
mod input_queue_tests;

#[cfg(test)]
mod snapshot_encoding_tests {
    //! Perf 01 N3: snapshots as a header + ONE binary frame for clients that
    //! offered `binary_snapshots`; the base64-in-JSON form otherwise.

    use super::*;

    #[test]
    fn replay_dimensions_are_copied_into_both_encodings() {
        let grid = Some(SnapshotGrid {
            cols: 60,
            rows: 15,
            revision: 9,
        });
        for binary in [true, false] {
            let json = match Snap::build_at(b"marker".to_vec(), 7, binary, grid) {
                Snap::Json(s) => s,
                Snap::Binary {
                    data,
                    epoch,
                    grid,
                    overflow_gap,
                } => Snap::header(data.len(), epoch, grid, overflow_gap),
            };
            let v: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(v["cols"], 60);
            assert_eq!(v["rows"], 15);
            assert_eq!(v["grid_revision"], 9);
            assert_eq!(v["epoch"], 7);
        }
    }

    #[test]
    fn a_binary_capable_client_gets_raw_bytes_behind_a_header() {
        let data = b"\x1b[2J\x1b[Hhello \xff\x00 world".to_vec();
        let Snap::Binary {
            data: raw,
            epoch,
            grid,
            overflow_gap,
        } = Snap::build(data.clone(), 7, true)
        else {
            panic!("binary form expected");
        };
        assert_eq!(&raw[..], &data[..], "bytes travel unencoded");
        assert_eq!(epoch, 7);
        let v: serde_json::Value =
            serde_json::from_str(&Snap::header(raw.len(), epoch, grid, overflow_gap)).unwrap();
        assert_eq!(v["type"], "scrollback");
        assert_eq!(v["binary"], true);
        assert_eq!(v["len"], data.len());
        assert_eq!(v["epoch"], 7);
        assert!(v.get("data").is_none(), "no base64 copy in the header");
    }

    #[test]
    fn older_clients_and_empty_snapshots_keep_the_json_form() {
        let v: serde_json::Value =
            serde_json::from_str(Snap::build(b"abc".to_vec(), 2, false).json()).unwrap();
        assert_eq!(B64.decode(v["data"].as_str().unwrap()).unwrap(), b"abc");
        // An empty snapshot (no live PTY) is ignored by clients: no payload frame.
        let v: serde_json::Value =
            serde_json::from_str(Snap::build(Vec::new(), 0, true).json()).unwrap();
        assert_eq!(v["data"], "");
    }

    /// The point of N3: a 4000-row snapshot costs its own size on the wire,
    /// not +33 % of base64 inside a JSON string the client must parse.
    #[test]
    fn the_binary_form_saves_the_base64_overhead() {
        let data = vec![b'x'; 1_500_000];
        let json = Snap::build(data.clone(), 1, false).json().len();
        let Snap::Binary {
            data: raw,
            epoch,
            grid,
            overflow_gap,
        } = Snap::build(data, 1, true)
        else {
            panic!("binary form expected");
        };
        let binary = raw.len() + Snap::header(raw.len(), epoch, grid, overflow_gap).len();
        let ratio = json as f64 / binary as f64;
        assert!(
            ratio > 1.33,
            "base64-in-JSON is {ratio:.3}× the binary form (binary {binary} B, json {json} B)"
        );
    }
}

#[cfg(test)]
mod lookup_status_tests {
    use super::*;

    /// Review S1-26: a transient DB error on the attach's session lookup is
    /// not "session gone".
    #[test]
    fn only_a_missing_session_is_404() {
        assert_eq!(
            lookup_failure_status(&Error::NotFound("session".into())),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            lookup_failure_status(&Error::Internal("database is locked".into())),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[test]
    fn coalesce_burst_surfaces_broadcast_lag_for_resync() {
        let (tx, mut rx) = broadcast::channel::<Bytes>(2);
        tx.send(Bytes::from_static(b"a")).unwrap();
        tx.send(Bytes::from_static(b"b")).unwrap();
        let first = rx.try_recv().unwrap();
        // Overfill the ring so the receiver lags before try_recv in coalesce_burst.
        tx.send(Bytes::from_static(b"c")).unwrap();
        tx.send(Bytes::from_static(b"d")).unwrap();
        tx.send(Bytes::from_static(b"e")).unwrap();
        let err = coalesce_burst(first, &mut rx).expect_err("lag must surface");
        assert!(err >= 2, "expected dropped chunks >= 2, got {err}");

        // Normal burst coalesces without dropping.
        let (tx2, mut rx2) = broadcast::channel::<Bytes>(8);
        tx2.send(Bytes::from_static(b"hi ")).unwrap();
        tx2.send(Bytes::from_static(b"there")).unwrap();
        let first2 = rx2.try_recv().unwrap();
        assert_eq!(
            coalesce_burst(first2, &mut rx2).unwrap(),
            Bytes::from_static(b"hi there")
        );
    }

    #[tokio::test]
    async fn deferred_input_ignores_empty_frames_when_budget_full() {
        let (q, _rx) = spawn_input_queue(|_, _| async { Ok(()) }, |_| {});
        let mut deferred = DeferredInput::default();
        // Saturate the queue budget with a large frame so subsequent frames defer.
        deferred.push(&q, vec![b'x'; INPUT_BUDGET_BYTES + 1], true, None);
        let initial_len = deferred.jobs.len();
        for _ in 0..1000 {
            deferred.push(&q, Vec::new(), true, None);
        }
        assert_eq!(deferred.jobs.len(), initial_len);
    }

    #[test]
    fn wake_input_buffer_preserves_order_and_enforces_64kib_cap() {
        let mut buf = WakeInputBuffer::default();
        assert!(buf.is_empty());
        assert!(!buf.push(Vec::new(), true, None));
        assert!(buf.push(b"hello ".to_vec(), true, Some((120, 40))));
        assert!(buf.push(b"world\r".to_vec(), true, None));
        assert!(!buf.is_empty());

        // Pushing past the 64 KiB cap is rejected without corrupting buffered input.
        assert!(!buf.push(vec![b'a'; WAKE_INPUT_CAP], true, None));
        // Exact remaining space still fits.
        let rem = WAKE_INPUT_CAP - b"hello world\r".len();
        assert!(buf.push(vec![b'z'; rem], true, None));
        assert!(!buf.push(vec![b'!'], true, None));

        let drained = buf.drain();
        assert!(buf.is_empty());
        assert_eq!(drained.len(), 3);
        assert_eq!(drained[0].bytes, b"hello ");
        assert_eq!(drained[0].size, Some((120, 40)));
        assert_eq!(drained[1].bytes, b"world\r");
        assert_eq!(drained[2].bytes.len(), rem);

        // Clear resets byte count so subsequent pushes work.
        assert!(buf.push(vec![b'x'; WAKE_INPUT_CAP], true, None));
        buf.clear();
        assert!(buf.is_empty());
        assert!(buf.push(b"after-clear".to_vec(), true, None));
    }

    #[tokio::test]
    async fn problem_scrubs_internal_detail_and_strips_public_sentinel() {
        use axum::body::to_bytes;
        let resp = problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Error::Internal("/secret/db/path".into()),
        );
        let bytes = to_bytes(resp.into_body(), 4096).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let msg = v["message"].as_str().unwrap_or("");
        assert!(!msg.contains("/secret/db/path"), "leaked internal: {msg}");

        let resp2 = problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Error::internal_public("friendly error"),
        );
        let bytes2 = to_bytes(resp2.into_body(), 4096).await.unwrap();
        let v2: serde_json::Value = serde_json::from_slice(&bytes2).unwrap();
        assert_eq!(v2["message"].as_str(), Some("friendly error"));
    }
}
