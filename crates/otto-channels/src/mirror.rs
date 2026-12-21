//! Per-session activity feed + typing indicator + final reply poster.
//!
//! `Mirror` keeps one tailer task per session. It watches the claude JSONL
//! transcript, maintains a rolling "🧠 working…" feed of the agent's steps
//! (edited in place, capped at [`MAX_ACTIVITY_LINES`] and trimmed to fit the
//! channel's message-length limit) and sends a periodic "typing…" chat action.
//! On `Final` it rewrites the feed to "done — N steps" and, unless `agent_reply`
//! is set, posts the reply text itself via the adapter (the bot that received
//! the message) — inline, or a short head + `investigation.md` upload when long.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

use otto_core::domain::{Channel, SessionStatus};
use otto_core::Id;
use otto_sessions::SessionManager;

use crate::adapter::Adapter;
use crate::attach_guard::{AttachmentPolicy, MAX_ATTACHMENT_BYTES};
use crate::secrets_redact::redact_secrets;
use crate::transcript::{self, TranscriptEvent};

/// Hook that runs Otto's self-improvement on a just-finished channel
/// interaction and returns a short human-readable summary to post back in the
/// thread (e.g. "🛠️ Self-improvement: updated skill `frb-grant-failure`").
///
/// Injected by otto-server (which owns the improvement engine), mirroring the
/// `SwarmTrigger` pattern — so otto-channels needs no dependency on otto-improve.
/// Returns `None` when self-improvement is disabled for the workspace, nothing
/// changed, or the interaction was too trivial to learn from.
#[async_trait::async_trait]
pub trait InteractionImprover: Send + Sync {
    async fn evolve_interaction(&self, session_id: &Id) -> Option<String>;
}

/// Maximum number of activity lines to retain in the rolling feed. High so a
/// long investigation (100+ tool calls) shows its full trail of steps.
const MAX_ACTIVITY_LINES: usize = 250;
/// Minimum gap between edits of the rolling feed message. Kept well above ~1/s
/// so a long investigation's frequent tool events don't trip Telegram/Slack
/// message-edit rate limits (429s).
const EDIT_THROTTLE: Duration = Duration::from_millis(2500);
/// Hard char budget for the rolling feed body, kept under the channels' single
/// message limits (Telegram 4096). When the feed is longer we keep the most
/// recent lines that fit and note how many earlier steps were elided.
const FEED_CHAR_BUDGET: usize = 3500;
/// How long to poll for `provider_session_id` to appear.
const PSID_TIMEOUT: Duration = Duration::from_secs(120);
/// Poll cadence for `provider_session_id` polling.
const PSID_POLL: Duration = Duration::from_millis(500);
/// Character count above which we post a short head and attach the full reply
/// as an `investigation.md` file instead of inlining it.
const LONG_REPLY_THRESHOLD: usize = 1800;
/// How many characters of the full reply to include in the inline head.
const LONG_REPLY_HEAD_CHARS: usize = 1500;
/// How often to send the typing indicator while the agent is working.
const TYPING_INTERVAL: Duration = Duration::from_secs(4);
/// Maximum consecutive failed feed sends/edits (of any kind) before the feed
/// is disabled for the rest of the turn. A safety net on top of the permanent-
/// error detection: even an error we misclassify as transient can't retry
/// unboundedly.
const MAX_FEED_FAILURES: u32 = 5;
/// How long to pause feed sends after the channel rate-limits us (HTTP 429 /
/// Slack `ratelimited`). Well above [`EDIT_THROTTLE`] so a limited tailer backs
/// off instead of re-hitting the limit on its next tick.
const RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(60);
/// How many status ticks between session-liveness probes (~30s at
/// [`STATUS_TICK`]). A tailer whose session was deleted/archived/exited must
/// wind down instead of posting (and retrying) forever as a zombie.
const LIVENESS_EVERY_TICKS: u32 = 8;
/// Between turns the status ticker is paused; this slower timer keeps the
/// session-liveness probe running so a parked tailer still winds down when its
/// session is deleted/archived/exited.
const IDLE_LIVENESS: Duration = Duration::from_secs(30);
/// How often the rolling feed's header advances to the next liveness phrase
/// while a turn is in progress. Kept above [`EDIT_THROTTLE`] so a status tick is
/// always a legitimate (non-throttled) edit. Slack has no typing indicator, so
/// this rotating header is the only "still working" signal there.
const STATUS_TICK: Duration = Duration::from_millis(3500);

/// A turn with no transcript activity for this long is treated as over: an
/// interrupted or crashed turn never writes its `Final` line, which used to
/// leave the 300 ms transcript poll, the status ticker and the typing loop
/// running until the session exited (perf §15 N6). `begin_turn` re-arms them,
/// and so does any later `Tool` event (see [`TurnWatchdog`]).
const TURN_STALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// The stall watchdog for the tailer's live turn. A stall is a guess, not a
/// verdict: a legitimately silent tool (a 15-minute build or test run) looks
/// exactly like a crashed turn until it reports back. So a stall only parks
/// the turn — the next `Tool` event re-arms it (fast poll, typing, rotating
/// status header) instead of letting the turn finish with no liveness signal.
struct TurnWatchdog {
    timeout: Duration,
    /// Last transcript event (or turn start) — the watchdog's clock.
    last_activity: Instant,
    /// The live turn was parked by this watchdog (not ended by its `Final`).
    stalled: bool,
}

impl TurnWatchdog {
    fn new(timeout: Duration, now: Instant) -> Self {
        Self {
            timeout,
            last_activity: now,
            stalled: false,
        }
    }

    /// A fresh turn (`begin_turn`): restart the clock, forget any stall.
    fn begin_turn(&mut self, now: Instant) {
        self.last_activity = now;
        self.stalled = false;
    }

    /// A transcript event arrived. A `Tool` event on a stalled turn re-enters
    /// the active state; a `Final` just ends the turn (its arm idles it).
    fn on_activity(
        &mut self,
        now: Instant,
        is_final: bool,
        turn: &tokio::sync::watch::Sender<bool>,
    ) {
        self.last_activity = now;
        if std::mem::take(&mut self.stalled) && !is_final {
            turn.send_replace(true);
        }
    }

    /// Keep the original liveness probe cadence, but avoid repeatedly
    /// editing an unchanged tool feed when nothing new has arrived.
    fn status_due(&self, now: Instant, last_edit: Option<Instant>) -> bool {
        let interval =
            if now.saturating_duration_since(self.last_activity) >= Duration::from_secs(15) {
                Duration::from_secs(60)
            } else {
                EDIT_THROTTLE
            };
        last_edit.is_none_or(|t| now.saturating_duration_since(t) >= interval)
    }

    /// A status wake during a live turn: has it gone quiet for `timeout`? If
    /// so, park it (drop to the idle cadence) and return `true`.
    fn check_stall(&mut self, now: Instant, turn: &tokio::sync::watch::Sender<bool>) -> bool {
        if now.saturating_duration_since(self.last_activity) < self.timeout {
            return false;
        }
        self.stalled = true;
        turn.send_replace(false);
        true
    }
}

/// The typing indicator loop. Persistent across turns: sends the typing
/// action every [`TYPING_INTERVAL`] while a turn is in flight, and between
/// turns parks on the `active` watch instead of waking every few seconds.
/// Adapters whose `typing` is the no-op default (Slack) never get a call —
/// the task just waits for the turn to end. Exits when `stop` is set or the
/// watch's senders are gone.
fn spawn_typing_loop(
    stop: Arc<AtomicBool>,
    mut active: tokio::sync::watch::Receiver<bool>,
    dest: Arc<StdMutex<Destination>>,
    every: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if active.wait_for(|on| *on).await.is_err() {
                return;
            }
            let d = current_dest(&dest);
            if !d.adapter.supports_typing() {
                if active.wait_for(|on| !*on).await.is_err() {
                    return;
                }
                continue;
            }
            let _ = d.adapter.typing(&d.chat).await;
            tokio::time::sleep(every).await;
        }
    })
}

/// The status loop's next wake: a [`STATUS_TICK`] while a turn is live
/// (`false` = refresh the header), only the [`IDLE_LIVENESS`] probe between
/// turns (`true` = idle — no feed edit).
async fn next_status_wake(
    turn_live: bool,
    ticker: &mut tokio::time::Interval,
    idle_probe: Duration,
) -> bool {
    if turn_live {
        ticker.tick().await;
        false
    } else {
        tokio::time::sleep(idle_probe).await;
        true
    }
}

/// Rotating "still working" phrases shown in the feed header (cycled on each
/// [`STATUS_TICK`]). Generic by design — they signal liveness without claiming
/// progress the mirror can't actually observe.
const STATUS_PHRASES: &[&str] = &[
    "Analyzing…",
    "Looking into it…",
    "Working through it…",
    "Gathering context…",
    "Reviewing the details…",
    "Summarizing findings…",
    "Finding answers…",
    "Putting it together…",
];

struct SessionEntry {
    cancel: Arc<AtomicBool>,
    /// Set by `begin_turn` when a new inbound comment arrives for this session;
    /// the tailer then resets the feed (a fresh "working…" message) for the new
    /// turn instead of editing the previous turn's (now scrolled-up) message.
    new_turn: Arc<AtomicBool>,
    /// Whether a turn is in flight (on from `begin_turn`, off after its Final).
    /// Drives the typing indicator, the status ticker and the transcript poll
    /// cadence; a `watch` so all three sleep between turns and wake on the flip.
    typing_active: Arc<tokio::sync::watch::Sender<bool>>,
    /// Where the feed + reply go. Replaced by every `attach`, so the LATEST
    /// turn's destination wins: a webhook caller's own callback URL (a new
    /// `WebhookAdapter` per request — two automations sharing a conversation
    /// must not get each other's replies), and a Slack/Telegram adapter built
    /// with the current (possibly rotated) token instead of a revoked one.
    dest: Arc<StdMutex<Destination>>,
}

/// A session's channel destination (see [`SessionEntry::dest`]).
#[derive(Clone)]
struct Destination {
    adapter: Arc<dyn Adapter>,
    chat: String,
    thread: Option<String>,
    agent_reply: bool,
}

/// The longest the bridge holds a session's turn lock waiting for the turn's
/// Final (see [`Mirror::wait_turn_done`]) — the stall timeout, after which
/// the watchdog would end the turn anyway.
pub const TURN_HOLD_CAP: Duration = TURN_STALL_TIMEOUT;

/// Wait for a turn watch to read "idle" (false), at most `cap`; a dropped
/// sender (the tailer stopped) ends the wait too. Pure plumbing — tested.
async fn wait_until_idle(mut rx: tokio::sync::watch::Receiver<bool>, cap: Duration) {
    let _ = tokio::time::timeout(cap, rx.wait_for(|live| !*live)).await;
}

/// Snapshot the current destination (never held across an `.await`; a
/// poisoned lock still yields the last value written).
fn current_dest(dest: &StdMutex<Destination>) -> Destination {
    dest.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Shared mirror state — holds one entry per tracked session.
pub struct Mirror {
    sessions: Mutex<HashMap<Id, SessionEntry>>,
    manager: Arc<SessionManager>,
    /// Optional self-improvement hook: when set, a finished channel turn is fed
    /// to Otto's improvement engine and the result posted back in the thread.
    improver: Option<Arc<dyn InteractionImprover>>,
}

impl Mirror {
    pub fn new(manager: Arc<SessionManager>) -> Arc<Self> {
        Arc::new(Self {
            sessions: Mutex::new(HashMap::new()),
            manager,
            improver: None,
        })
    }

    /// Builder variant that wires the self-improvement hook (otto-server provides
    /// the implementation). `None` leaves the mirror's behaviour unchanged.
    pub fn new_with_improver(
        manager: Arc<SessionManager>,
        improver: Option<Arc<dyn InteractionImprover>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            sessions: Mutex::new(HashMap::new()),
            manager,
            improver,
        })
    }

    /// Attach (or re-attach) a channel destination to `session_id` and ensure
    /// a tailer task is running for it.
    ///
    /// `agent_reply = true` means the agent will post its own final reply;
    /// we only post the activity feed, not the final text.
    pub async fn attach(
        self: &Arc<Self>,
        session_id: Id,
        adapter: Arc<dyn Adapter>,
        chat: String,
        thread: Option<String>,
        agent_reply: bool,
    ) {
        let destination = Destination {
            adapter,
            chat,
            thread,
            agent_reply,
        };
        let mut guard = self.sessions.lock().await;

        // A live tailer already exists: just point it at this turn's
        // destination (it re-reads it when `begin_turn` starts the turn). A
        // CANCELLED entry is a tailer that has not woken to tear down yet (it
        // sleeps up to `IDLE_LIVENESS`) — reusing it would leave this turn
        // untailed once it does, so it counts as absent and is replaced below
        // (its teardown only removes its own entry, see `remove_own`).
        if let Some(entry) = guard.get(&session_id) {
            if !entry.cancel.load(Ordering::Relaxed) {
                *entry.dest.lock().unwrap_or_else(|p| p.into_inner()) = destination;
                return;
            }
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let new_turn = Arc::new(AtomicBool::new(false));
        let typing_active = Arc::new(tokio::sync::watch::Sender::new(true));
        let dest = Arc::new(StdMutex::new(destination));
        guard.insert(
            session_id.clone(),
            SessionEntry {
                cancel: Arc::clone(&cancel),
                new_turn: Arc::clone(&new_turn),
                typing_active: Arc::clone(&typing_active),
                dest: Arc::clone(&dest),
            },
        );
        drop(guard);

        // Transcript lines older than this attach belong to earlier turns — a
        // tailer re-attached to a live session's existing transcript must not
        // replay (and re-post) them. The bridge attaches BEFORE it submits the
        // turn's input, so every line of this turn is stamped at or after it.
        let since = chrono::Utc::now();
        let mirror = Arc::clone(self);
        tokio::spawn(async move {
            mirror
                .run_tailer(session_id, dest, since, cancel, new_turn, typing_active)
                .await;
        });
    }

    /// Signal that a new inbound comment started a fresh turn for `session_id`
    /// (reused sessions): the tailer posts a new activity feed and resumes the
    /// typing indicator. No-op if the session isn't tracked.
    pub async fn begin_turn(&self, session_id: &Id) {
        if let Some(e) = self.sessions.lock().await.get(session_id) {
            e.new_turn.store(true, Ordering::Relaxed);
            e.typing_active.send_replace(true);
        }
    }

    /// Wait until `session_id`'s current turn has ended — its Final reply
    /// posted, or the watchdog declared it stalled — at most `cap`. Returns at
    /// once when the session is not tracked (or its tailer stops). The bridge
    /// holds the session's turn lock across this, so turn N+1's `attach` /
    /// `begin_turn` never resets the mirror while turn N runs (N's feed stuck
    /// on "Analyzing…", N's reply ending N+1's typing — and, for a webhook,
    /// N's answer going to N+1's callback URL).
    pub async fn wait_turn_done(&self, session_id: &Id, cap: Duration) {
        let rx = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .map(|e| e.typing_active.subscribe());
        if let Some(rx) = rx {
            wait_until_idle(rx, cap).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_tailer(
        &self,
        session_id: Id,
        dest: Arc<StdMutex<Destination>>,
        since: chrono::DateTime<chrono::Utc>,
        cancel: Arc<AtomicBool>,
        new_turn: Arc<AtomicBool>,
        typing_active: Arc<tokio::sync::watch::Sender<bool>>,
    ) {
        // --- Step 1: wait for provider_session_id and cwd ---
        let (cwd, path, provider) = match self.wait_for_artifact(&session_id, &cancel).await {
            Some(v) => v,
            None => {
                if !cancel.load(Ordering::Relaxed) {
                    let d = current_dest(&dest);
                    let _ = d.adapter.send_notice(&d.chat, d.thread.as_deref(),
                        "Otto could not read this agent's reply transcript. Open its session in Otto to see the result.").await;
                }
                debug!(session = %session_id, "mirror: cancelled or timed-out waiting for transcript");
                self.remove_own(&session_id, &cancel).await;
                return;
            }
        };

        info!(session = %session_id, ?path, "mirror: starting transcript tailer");

        // --- Step 2: run the tailer ---
        // Bounded channel so a runaway transcript burst cannot grow RAM without limit.
        const TRANSCRIPT_EVENT_CAP: usize = 2048;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<TranscriptEvent>(TRANSCRIPT_EVENT_CAP);
        let cancel_clone = Arc::clone(&cancel);
        let poll_active = typing_active.subscribe();

        tokio::spawn(async move {
            transcript::tail_adaptive(
                path,
                Some(since),
                move |evt| {
                    if let Err(tokio::sync::mpsc::error::TrySendError::Full(_)) = tx.try_send(evt) {
                        warn!("mirror transcript channel full; dropping event under backpressure");
                    }
                },
                cancel_clone,
                poll_active,
                &provider,
            )
            .await;
        });

        // --- Step 3: spawn the typing indicator task (parks between turns) ---
        let typing_stop = Arc::new(AtomicBool::new(false));
        spawn_typing_loop(
            Arc::clone(&typing_stop),
            typing_active.subscribe(),
            Arc::clone(&dest),
            TYPING_INTERVAL,
        );

        // This turn's destination; refreshed from `dest` whenever a new turn
        // starts (a later `attach` may have replaced it).
        let Destination {
            mut adapter,
            mut chat,
            mut thread,
            mut agent_reply,
        } = current_dest(&dest);

        // Process events: maintain a rolling feed of the agent's steps (edited in
        // place) whose header rotates through "still working" phrases on a timer
        // so the user sees liveness even during a long think with no tool calls
        // (Slack has no typing indicator). On Final, freeze the header to
        // "done — N steps", post the reply, and run self-improvement if wired.
        let mut activity_lines: VecDeque<String> = VecDeque::with_capacity(MAX_ACTIVITY_LINES + 1);
        let mut rolling_msg_id: Option<String> = None;
        // Allow the first edit immediately without subtracting from `Instant::now()`
        // (which can underflow on short-uptime hosts/containers).
        let mut last_edit: Option<Instant> = None;
        // Queued identity prevents duplicate transcript records from enqueueing
        // the same reply; delivery success is tracked per part below.
        let mut last_queued_final: Option<String> = None;
        let mut pending_replies: VecDeque<PendingReply> = VecDeque::new();
        let mut status_idx: usize = 0;
        // Feed health: a permanent send error (e.g. the thread can't be replied
        // to) or too many consecutive failures disables the feed for the rest
        // of the turn — without this, every status tick would retry the doomed
        // send forever, flooding the channel API into 429s.
        let mut feed = FeedHealth::new();
        let mut ticks_since_liveness: u32 = 0;
        // Slack renders mrkdwn (``` code fences) in chat.update text; Telegram's
        // in-place edit carries no parse mode, so fences would show literally —
        // there the command preview is rendered as plain indented lines instead.
        let mut code_blocks = matches!(adapter.channel(), Channel::Slack);

        // Liveness ticker: advances the header phrase while a turn is in flight.
        // Paused between turns (see the select below), where only the slower
        // IDLE_LIVENESS probe runs.
        let mut status_ticker = tokio::time::interval(STATUS_TICK);
        status_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut turn_rx = typing_active.subscribe();
        let mut turn_started = Instant::now();
        let mut watchdog = TurnWatchdog::new(TURN_STALL_TIMEOUT, turn_started);

        loop {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            // A new inbound comment starts a fresh turn: reset the feed so the
            // next activity posts a NEW "working…" message (rather than editing
            // the previous turn's), resume the rotating status, and resume typing.
            if new_turn.swap(false, Ordering::Relaxed) {
                rolling_msg_id = None;
                activity_lines.clear();
                last_queued_final = None;
                status_idx = 0;
                last_edit = None; // post the new turn's first update at once
                feed = FeedHealth::new();
                typing_active.send_replace(true);
                turn_started = Instant::now();
                watchdog.begin_turn(turn_started);
                let d = current_dest(&dest);
                adapter = d.adapter;
                chat = d.chat;
                thread = d.thread;
                agent_reply = d.agent_reply;
                code_blocks = matches!(adapter.channel(), Channel::Slack);
            }

            // Seen-mark the current turn state so `changed()` below only fires
            // on a flip that happened after this point.
            let turn_live = *turn_rx.borrow_and_update();
            let retry_at = pending_replies
                .front()
                .map(|p| p.retry_at)
                .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3600));
            tokio::select! {
                _ = sleep_until_or_cancel(retry_at, &cancel), if !pending_replies.is_empty() => {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let Some(mut pending) = pending_replies.pop_front() else {
                        continue;
                    };
                    match pending.delivery.attempt(&pending.adapter, &pending.chat, pending.thread.as_deref()).await {
                        Ok(()) => pending.record_delivery(&self.manager, &session_id).await,
                        Err(error) if classify_send_error(&error) == FeedSend::RateLimited => {
                            if cancel.load(Ordering::Relaxed) {
                                break;
                            }
                            if pending.record_rate_limit(&error, tokio::time::Instant::now()) {
                                // A definite rejection is safe to retry. Retain completed
                                // parts and the original destination across later turns.
                                pending_replies.push_front(pending);
                            } else {
                                warn!(
                                    session = %session_id,
                                    attempts = pending.rate_limit_retries,
                                    "mirror reply delivery dropped after repeated rate limits: {error}"
                                );
                                let _ = pending.adapter.send_notice(
                                    &pending.chat,
                                    pending.thread.as_deref(),
                                    "Otto could not deliver the full reply after repeated rate limits. Open the session in Otto for the answer.",
                                ).await;
                            }
                        }
                        Err(error) => {
                            warn!(session = %session_id, "mirror reply delivery failed: {error}");
                            let _ = pending.adapter.send_notice(&pending.chat, pending.thread.as_deref(),
                                "Otto could not confirm delivery of the full reply. Open the session in Otto for the answer; sending it again may duplicate an accepted message.").await;
                        }
                    }
                }
                maybe_evt = rx.recv() => {
                    let Some(evt) = maybe_evt else { break; };
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    // Re-arms a stalled turn on its next Tool event.
                    let is_final = matches!(evt, TranscriptEvent::Final { .. });
                    watchdog.on_activity(Instant::now(), is_final, &typing_active);
                    match evt {
                        TranscriptEvent::Tool { name: _, display: display_line, code } => {
                            let line = render_tool_line(&display_line, code.as_deref(), code_blocks);
                            debug!(
                                session = %session_id,
                                activity = display_line.as_str(),
                                "mirror: transcript tool event"
                            );
                            activity_lines.push_back(line);
                            if activity_lines.len() > MAX_ACTIVITY_LINES {
                                activity_lines.pop_front();
                            }
                            if feed.can_send()
                                && last_edit.is_none_or(|t| t.elapsed() >= EDIT_THROTTLE)
                            {
                                last_edit = Some(Instant::now());
                                let body = render_feed_lines(
                                    &status_header(status_idx),
                                    activity_lines.iter().map(String::as_str),
                                );
                                feed.apply(post_or_edit_feed(&adapter, &chat, thread.as_deref(), &mut rolling_msg_id, &body).await);
                            }
                        }
                        TranscriptEvent::Final { text } => {
                            let received_at = Instant::now();
                            info!(
                                session = %session_id,
                                chars = text.chars().count(),
                                steps = activity_lines.len(),
                                agent_reply,
                                "mirror: transcript final event"
                            );
                            // Turn finished — pause typing + status rotation until
                            // the next comment resumes it (via begin_turn).
                            typing_active.send_replace(false);

                            // Freeze the rolling feed to a final "done — N steps".
                            let n = activity_lines.len();
                            let header = format!("🧠 done — {n} step{}", if n == 1 { "" } else { "s" });
                            let done_body = render_feed_lines(
                                &header,
                                activity_lines.iter().map(String::as_str),
                            );
                            last_edit = Some(Instant::now());
                            if feed.can_send() {
                                feed.apply(post_or_edit_feed(&adapter, &chat, thread.as_deref(), &mut rolling_msg_id, &done_body).await);
                            }

                            // Otto posts the reply itself via the adapter (the bot that
                            // received the message) — the agent never uses .env/tokens.
                            // With agent_reply on, send only the agent's ⟦otto-send⟧
                            // blocks if it marked any; otherwise (and when off) send the
                            // whole final message. Dedup repeated Final events.
                            let messages: Vec<String> = {
                                let blocks = if agent_reply {
                                    extract_send_blocks(&text)
                                } else {
                                    Vec::new()
                                };
                                if blocks.is_empty() {
                                    vec![text.clone()]
                                } else {
                                    blocks
                                }
                            };
                            // Explicit file attachments the agent requested via
                            // ⟦otto-file⟧<abs path>⟦/otto-file⟧ — extracted from the full
                            // text so it works whether or not it sits inside a send
                            // block, and the markup is stripped from the posted text.
                            let file_paths = extract_file_paths(&text);
                            let joined = messages.join("\u{1e}");
                            if last_queued_final.as_deref() != Some(joined.as_str()) {
                                for body in &messages {
                                    // Scrub tokens/passwords the agent may have
                                    // echoed (emails stay — they're content).
                                    let cleaned = redact_secrets(&strip_file_directives(body), true);
                                    let cleaned = cleaned.trim();
                                    if !cleaned.is_empty() {
                                        if pending_replies.len() < 64 {
                                            pending_replies.push_back(PendingReply {
                                                adapter: Arc::clone(&adapter),
                                                received_at,
                                                response_time: received_at.saturating_duration_since(turn_started),
                                                chat: chat.clone(),
                                                thread: thread.clone(),
                                                delivery: ReplyDelivery::new(cleaned.to_owned()),
                                                retry_at: tokio::time::Instant::now(),
                                                rate_limit_retries: 0,
                                            });
                                        } else {
                                            let _ = adapter.send_notice(&chat, thread.as_deref(),
                                                "Otto's reply delivery queue is full. Open the session in Otto for this answer.").await;
                                        }
                                    }
                                }
                                upload_file_paths(
                                    &adapter,
                                    &chat,
                                    thread.as_deref(),
                                    &file_paths,
                                    &cwd,
                                )
                                .await;
                                last_queued_final = Some(joined);

                                // Self-improvement: learn from this just-finished
                                // interaction and reply in-thread (spawned so the
                                // slow evolve never stalls the tailer). No-op when
                                // no improver is wired / self-improvement is off.
                                if let Some(improver) = self.improver.clone() {
                                    let adapter2 = Arc::clone(&adapter);
                                    let chat2 = chat.clone();
                                    let thread2 = thread.clone();
                                    let sid2 = session_id.clone();
                                    tokio::spawn(async move {
                                        if let Some(summary) = improver.evolve_interaction(&sid2).await {
                                            if let Err(error) = post_reply(&adapter2, &chat2, thread2.as_deref(), &summary).await {
                                                warn!("mirror improvement reply: {error}");
                                            }
                                        }
                                    });
                                }
                            }
                        }
                    }
                }
                // A turn flip (begin_turn / our own Final) — loop round so a
                // new turn is picked up at once even while the ticker is paused.
                changed = turn_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
                idle = next_status_wake(turn_live, &mut status_ticker, IDLE_LIVENESS) => {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    // A turn that never wrote its Final (interrupt / crash)
                    // drops back to the idle cadence instead of polling at
                    // 300 ms and ticking the header until the session exits.
                    // The next Tool event re-arms it (see `TurnWatchdog`).
                    if !idle && watchdog.check_stall(Instant::now(), &typing_active) {
                        info!(session = %session_id, "mirror: turn stalled, pausing feed + typing");
                        continue;
                    }
                    // Liveness probe: a tailer must not outlive its session. The
                    // task is a detached spawn whose cancel flag is only set on
                    // shutdown, so without this check a deleted/archived/exited
                    // session leaves a zombie tailer posting (and retrying) into
                    // the channel forever. Every IDLE_LIVENESS tick between turns;
                    // every LIVENESS_EVERY_TICKS status ticks during one.
                    ticks_since_liveness += 1;
                    if idle || ticks_since_liveness >= LIVENESS_EVERY_TICKS {
                        ticks_since_liveness = 0;
                        match self.manager.get(&session_id).await {
                            Ok(s) if !s.archived && s.status != SessionStatus::Exited => {}
                            _ if !pending_replies.is_empty()
                                && !cancel.load(Ordering::Relaxed) =>
                            {
                                // A completed/exited agent must not discard a
                                // reply still waiting out the provider's cooldown.
                                typing_active.send_replace(false);
                                continue;
                            }
                            _ => {
                                info!(session = %session_id, "mirror: session gone, stopping tailer");
                                break;
                            }
                        }
                    }
                    // While the turn is live, refresh the header (creating the feed
                    // even before the first tool call so a long opening think still
                    // shows "Analyzing…"), then advance the phrase for next time.
                    // `interval`'s first tick fires immediately, so rendering before
                    // the increment makes "Analyzing…" (idx 0) the opening phrase.
                    if !idle {
                        if feed.can_send()
                            && watchdog.status_due(Instant::now(), last_edit)
                        {
                            last_edit = Some(Instant::now());
                            let body = render_feed_lines(
                                &status_header(status_idx),
                                activity_lines.iter().map(String::as_str),
                            );
                            feed.apply(post_or_edit_feed(&adapter, &chat, thread.as_deref(), &mut rolling_msg_id, &body).await);
                        }
                        status_idx = status_idx.wrapping_add(1);
                    }
                }
            }
        }

        // Tailer winding down — stop the typing task, and the transcript poller
        // (it only exits on `cancel`; a liveness-probe exit used to leave it
        // polling forever, one leaked poller per re-attach).
        typing_stop.store(true, Ordering::Relaxed);
        cancel.store(true, Ordering::Relaxed);

        self.remove_own(&session_id, &cancel).await;
        debug!(session = %session_id, "mirror: tailer finished");
    }

    /// Drop `session_id`'s entry only if it is still THIS tailer's (same
    /// `cancel` flag). An `attach` after a cancel installs a fresh entry with
    /// its own tailer before the old one wakes; removing by key alone would
    /// orphan that newer tailer's turn (no `begin_turn`, no `wait_turn_done`).
    async fn remove_own(&self, session_id: &Id, cancel: &Arc<AtomicBool>) {
        let mut guard = self.sessions.lock().await;
        if guard
            .get(session_id)
            .is_some_and(|e| Arc::ptr_eq(&e.cancel, cancel))
        {
            guard.remove(session_id);
        }
    }

    /// Wait for the session manager's provider/account-aware artifact lookup.
    /// Returns cwd, transcript path and provider; unsupported providers are
    /// reported explicitly by the caller instead of tailing a fictitious file.
    async fn wait_for_artifact(
        &self,
        session_id: &Id,
        cancel: &Arc<AtomicBool>,
    ) -> Option<(String, PathBuf, String)> {
        let deadline = Instant::now() + PSID_TIMEOUT;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if let Ok(session) = self.manager.get(session_id).await {
                // A custom slug (`claudework`) tails its CLI family's transcript.
                let family = self
                    .manager
                    .providers()
                    .model_family_for(&session.provider)
                    .unwrap_or(session.provider);
                if !matches!(family.as_str(), "claude" | "codex") {
                    return None;
                }
                if let Some(path) = self.manager.activity_artifact(session_id).await {
                    return Some((session.cwd, path, family));
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(PSID_POLL).await;
        }
    }

    /// Cancel a tailer (best-effort, used on shutdown).
    pub async fn cancel(&self, session_id: &Id) {
        if let Some(entry) = self.sessions.lock().await.get(session_id) {
            entry.cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// The rolling-feed header for liveness phrase `idx` (cycled through
/// [`STATUS_PHRASES`]). Prefixed with 🧠 to match the "done" header's style.
fn status_header(idx: usize) -> String {
    let phrase = STATUS_PHRASES[idx % STATUS_PHRASES.len()];
    format!("🧠 {phrase}")
}

/// Render one tool step for the feed. A plain step is its `display` line; a step
/// with a `code` preview (a terminal command) renders the command beneath the
/// label — as a ``` fenced block when the channel renders mrkdwn (`code_blocks`)
/// or as indented plain lines otherwise (Telegram's in-place edit has no parse
/// mode, so a literal fence would just be noise).
fn render_tool_line(display: &str, code: Option<&str>, code_blocks: bool) -> String {
    match code {
        None => display.to_string(),
        Some(cmd) if code_blocks => format!("{display}\n```\n{cmd}\n```"),
        Some(cmd) => {
            let indented = cmd
                .lines()
                .map(|l| format!("    {l}"))
                .collect::<Vec<_>>()
                .join("\n");
            format!("{display}\n{indented}")
        }
    }
}

/// Outcome of a rolling-feed send/edit attempt, driving the caller's retry
/// policy: `Permanent` kills the feed for the rest of the turn, `RateLimited`
/// backs off for [`RATE_LIMIT_COOLDOWN`], `Transient` just waits for the next
/// throttled tick.
#[derive(Debug, PartialEq)]
pub(crate) enum FeedSend {
    Ok,
    Transient,
    RateLimited,
    Permanent,
}

/// Channel errors that will never succeed on retry for this feed — the thread
/// target refuses replies (Slack rejects threading onto join/system messages),
/// or the destination itself is gone. Matched on the adapter's error string,
/// which embeds the Slack API error code / the Telegram `description` verbatim.
pub(crate) fn classify_send_error(e: &anyhow::Error) -> FeedSend {
    let s = e.to_string();
    // Telegram refuses an edit whose text is unchanged — the feed already
    // shows exactly this, so it is a success, not a failure to count.
    if s.contains("message is not modified") {
        return FeedSend::Ok;
    }
    const PERMANENT: &[&str] = &[
        // Telegram Bot API descriptions.
        "chat not found",
        "bot was blocked by the user",
        "bot was kicked",
        "user is deactivated",
        "message to be replied not found",
        "message to edit not found",
        "not enough rights to send",
        "have no rights to send",
        "Unauthorized",
        // Slack Web API error codes.
        "cannot_reply_to_message",
        "thread_not_found",
        "message_not_found",
        "channel_not_found",
        "is_archived",
        "not_in_channel",
        "account_inactive",
        "token_revoked",
        "invalid_auth",
    ];
    if PERMANENT.iter().any(|p| s.contains(p)) {
        FeedSend::Permanent
    } else if s.contains("Too Many Requests") || s.contains("ratelimited") {
        FeedSend::RateLimited
    } else {
        FeedSend::Transient
    }
}

/// Per-turn feed retry policy. Trips permanently on a [`FeedSend::Permanent`]
/// error or [`MAX_FEED_FAILURES`] consecutive failures, and backs off for
/// [`RATE_LIMIT_COOLDOWN`] after a rate limit. Rebuilt each turn — a new turn
/// may target a different (repliable) thread.
struct FeedHealth {
    dead: bool,
    failures: u32,
    cooldown_until: Instant,
}

impl FeedHealth {
    fn new() -> Self {
        Self {
            dead: false,
            failures: 0,
            cooldown_until: Instant::now(),
        }
    }

    fn can_send(&self) -> bool {
        !self.dead && Instant::now() >= self.cooldown_until
    }

    fn apply(&mut self, outcome: FeedSend) {
        match outcome {
            FeedSend::Ok => self.failures = 0,
            FeedSend::Permanent => {
                self.dead = true;
                warn!("mirror feed: permanent send error — feed disabled for this turn");
            }
            FeedSend::RateLimited => {
                self.failures += 1;
                self.cooldown_until = Instant::now() + RATE_LIMIT_COOLDOWN;
            }
            FeedSend::Transient => self.failures += 1,
        }
        if !self.dead && self.failures >= MAX_FEED_FAILURES {
            self.dead = true;
            warn!(
                "mirror feed: {MAX_FEED_FAILURES} consecutive send failures — feed disabled for this turn"
            );
        }
    }
}

/// Post `body` as a new rolling-feed message, or edit the existing one in place.
/// Best-effort: send/edit failures are logged and swallowed, but the returned
/// [`FeedSend`] tells the caller whether retrying can ever work.
async fn post_or_edit_feed(
    adapter: &Arc<dyn Adapter>,
    chat: &str,
    thread: Option<&str>,
    rolling_msg_id: &mut Option<String>,
    body: &str,
) -> FeedSend {
    match rolling_msg_id.as_deref() {
        None => match adapter.send(chat, thread, body).await {
            Ok(mid) => {
                *rolling_msg_id = Some(mid);
                FeedSend::Ok
            }
            Err(e) => {
                warn!("mirror feed send: {e}");
                classify_send_error(&e)
            }
        },
        Some(mid) => match adapter.edit(chat, mid, body).await {
            Ok(()) => FeedSend::Ok,
            Err(e) => {
                warn!("mirror feed edit: {e}");
                classify_send_error(&e)
            }
        },
    }
}

/// Render the rolling feed: a header line plus the activity lines, trimmed from
/// the oldest end so the whole body stays under [`FEED_CHAR_BUDGET`] (channels
/// reject over-long messages). Whole lines are dropped and a note records how
/// many earlier steps were elided.
#[cfg(test)]
fn render_feed(header: &str, lines: &[String]) -> String {
    render_feed_lines(header, lines.iter().map(String::as_str))
}

fn render_feed_lines<'a, I>(header: &str, lines: I) -> String
where
    I: ExactSizeIterator<Item = &'a str> + DoubleEndedIterator + Clone,
{
    let n = lines.len();
    let full_chars = header.chars().count()
        + 1
        + if n == 0 {
            0
        } else {
            lines.clone().map(|l| l.chars().count()).sum::<usize>() + (n - 1)
        };
    if full_chars <= FEED_CHAR_BUDGET {
        let cap =
            header.len() + 1 + lines.clone().map(str::len).sum::<usize>() + n.saturating_sub(1);
        let mut out = String::with_capacity(cap);
        out.push_str(header);
        out.push('\n');
        for (i, line) in lines.enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(line);
        }
        return out;
    }
    // Keep the most recent lines that fit, counting from the end.
    let mut kept: Vec<&str> = Vec::new();
    let mut used = header.chars().count() + 1; // header + newline
    for line in lines.rev() {
        let cost = line.chars().count() + 1;
        if used + cost > FEED_CHAR_BUDGET {
            break;
        }
        used += cost;
        kept.push(line);
    }
    kept.reverse();
    let hidden = n - kept.len();
    format!(
        "{header}\n…({hidden} earlier step{} hidden)\n{}",
        if hidden == 1 { "" } else { "s" },
        kept.join("\n")
    )
}

/// Truncate `s` to at most `max_chars` Unicode scalar values.  Does NOT append
/// `…` — the caller adds a continuation note instead.
use otto_core::text::prefix_chars as truncate_to_char_boundary;

/// Extract the agent's explicit reply blocks marked with ⟦otto-send⟧ … ⟦/otto-send⟧.
/// Empty blocks are skipped; unterminated markers are ignored.
fn extract_send_blocks(text: &str) -> Vec<String> {
    const OPEN: &str = "⟦otto-send⟧";
    const CLOSE: &str = "⟦/otto-send⟧";
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(o) = rest.find(OPEN) {
        let after = &rest[o + OPEN.len()..];
        let Some(c) = after.find(CLOSE) else { break };
        let block = after[..c].trim();
        if !block.is_empty() {
            out.push(block.to_string());
        }
        rest = &after[c + CLOSE.len()..];
    }
    out
}

/// Extract absolute file paths the agent asked to attach, marked with
/// ⟦otto-file⟧ … ⟦/otto-file⟧. Each path is trimmed; empty/unterminated markers
/// are ignored (mirrors [`extract_send_blocks`]).
fn extract_file_paths(text: &str) -> Vec<String> {
    const OPEN: &str = "⟦otto-file⟧";
    const CLOSE: &str = "⟦/otto-file⟧";
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(o) = rest.find(OPEN) {
        let after = &rest[o + OPEN.len()..];
        let Some(c) = after.find(CLOSE) else { break };
        let path = after[..c].trim();
        if !path.is_empty() {
            out.push(path.to_string());
        }
        rest = &after[c + CLOSE.len()..];
    }
    out
}

/// Remove every ⟦otto-file⟧ … ⟦/otto-file⟧ directive from `text` so the marker
/// never appears in the posted chat message. Unterminated markers are left as-is.
fn strip_file_directives(text: &str) -> String {
    const OPEN: &str = "⟦otto-file⟧";
    const CLOSE: &str = "⟦/otto-file⟧";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(o) = rest.find(OPEN) {
        out.push_str(&rest[..o]);
        let after = &rest[o + OPEN.len()..];
        match after.find(CLOSE) {
            Some(c) => rest = &after[c + CLOSE.len()..],
            None => {
                out.push_str(OPEN);
                rest = after;
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Maximum number of `⟦otto-file⟧` attachments uploaded from a single agent
/// reply, preventing a prompt-injected or runaway reply from flooding the chat.
pub(crate) const MAX_ATTACHMENTS_PER_REPLY: usize = 10;

/// Upload up to [`MAX_ATTACHMENTS_PER_REPLY`] files requested in one reply,
/// posting a single notice if additional directives were dropped.
async fn upload_file_paths(
    adapter: &Arc<dyn Adapter>,
    chat: &str,
    thread: Option<&str>,
    file_paths: &[String],
    cwd: &str,
) {
    for path in file_paths.iter().take(MAX_ATTACHMENTS_PER_REPLY) {
        upload_file_path(adapter, chat, thread, path, cwd).await;
    }
    if file_paths.len() > MAX_ATTACHMENTS_PER_REPLY {
        let skipped = file_paths.len() - MAX_ATTACHMENTS_PER_REPLY;
        warn!(
            total = file_paths.len(),
            cap = MAX_ATTACHMENTS_PER_REPLY,
            "mirror: capped ⟦otto-file⟧ attachments for reply"
        );
        let note = format!(
            "⚠️ Otto attached only the first {MAX_ATTACHMENTS_PER_REPLY} files ({skipped} more skipped)."
        );
        if let Err(e) = adapter.send(chat, thread, &note).await {
            warn!("mirror: attachment-cap note: {e}");
        }
    }
}

/// Read a local file the agent asked to attach (via ⟦otto-file⟧) and upload it
/// to the chat. Best-effort: a missing/unreadable path is logged, not fatal.
///
/// The path is agent output, i.e. attacker-influenced (prompt injection), and
/// the upload is the DAEMON's egress — so it is confined by
/// [`AttachmentPolicy`] (session cwd, /tmp, Otto artifact dirs; never secrets,
/// keys or Otto's own DB/credentials) before a single byte is read. A refusal
/// is logged with the resolved reason and noted in the thread.
async fn upload_file_path(
    adapter: &Arc<dyn Adapter>,
    chat: &str,
    thread: Option<&str>,
    path: &str,
    cwd: &str,
) {
    let filename = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment")
        .to_string();
    let path_owned = path.to_string();
    let cwd_owned = cwd.to_string();
    // Vet and open with O_NOFOLLOW + fstat (dev, ino, nlink) verification off
    // the async worker pool so a TOCTOU swap cannot redirect the open.
    let opened = tokio::task::spawn_blocking(move || {
        let policy = AttachmentPolicy::for_session(&cwd_owned);
        policy.open_vetted(&path_owned, &cwd_owned)
    })
    .await
    .map_err(|e| format!("attachment check task failed: {e}"))
    .and_then(|r| r);
    let (canon, std_file) = match opened {
        Ok(pair) => pair,
        Err(reason) => {
            warn!(
                path,
                cwd,
                reason = reason.as_str(),
                "mirror: refused ⟦otto-file⟧ attachment"
            );
            let note = format!("⚠️ Otto did not attach `{filename}`: {reason}.");
            if let Err(e) = adapter.send(chat, thread, &note).await {
                warn!("mirror: attachment-refusal note: {e}");
            }
            return;
        }
    };
    // Read from the ALREADY-VETTED file descriptor (never re-opening by path)
    // and re-apply the size cap on the bytes actually read.
    let f = tokio::fs::File::from_std(std_file);
    let mut bytes = Vec::new();
    if let Err(e) = f
        .take(MAX_ATTACHMENT_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
    {
        warn!(
            "mirror: could not read file to attach {}: {e}",
            canon.display()
        );
        return;
    }
    if bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
        warn!(path = %canon.display(), "mirror: refused ⟦otto-file⟧ attachment: grew past the size cap");
        return;
    }
    // Upload the raw bytes verbatim — a UTF-8 round-trip would corrupt
    // binary attachments (images, PDFs, …).
    if upload_or_note(adapter, chat, thread, &filename, &bytes).await {
        info!(
            file = filename.as_str(),
            resolved = %canon.display(),
            bytes = bytes.len(),
            "mirror: uploaded agent file attachment"
        );
    }
}

/// Longest rate-limit hint an attachment upload waits out before its one
/// retry; a longer one goes straight to the thread note.
const UPLOAD_RETRY_MAX: Duration = Duration::from_secs(60);

/// Upload `bytes`, retrying ONCE after the adapter's rate-limit hint; on a
/// final failure say so in the thread like the refusal path does. A failed
/// upload used to be only a daemon log line, so the chat saw a reply that
/// referred to a file that never came (integrations-5-05). True on success.
async fn upload_or_note(
    adapter: &Arc<dyn Adapter>,
    chat: &str,
    thread: Option<&str>,
    filename: &str,
    bytes: &[u8],
) -> bool {
    let mut result = adapter.upload(chat, thread, filename, bytes).await;
    if let Some(wait) = result.as_ref().err().and_then(retry_after_hint) {
        if wait <= UPLOAD_RETRY_MAX {
            tokio::time::sleep(wait).await;
            result = adapter.upload(chat, thread, filename, bytes).await;
        }
    }
    let Err(e) = result else {
        return true;
    };
    warn!(file = filename, "mirror: file upload failed: {e}");
    let why = otto_core::text::clip_chars(&e.to_string(), 200);
    let note = format!("⚠️ Otto could not attach `{filename}`: {why}");
    if let Err(e) = adapter.send(chat, thread, &note).await {
        warn!("mirror: attachment-failure note: {e}");
    }
    false
}

/// Attempts for one final-reply post (the first try + retries).
const REPLY_ATTEMPTS: u32 = 3;
/// Wait before re-posting a rate-limited reply when the channel named no delay.
const REPLY_RETRY_DEFAULT: Duration = Duration::from_secs(5);
/// Retry-After is a minimum imposed by the server; never shorten it.
fn reply_retry_delay(error: &anyhow::Error) -> Duration {
    retry_after_hint(error).unwrap_or(REPLY_RETRY_DEFAULT)
}

/// The delay a rate-limit error asks for — `… (retry after Ns)`, as the Slack
/// adapter words an HTTP 429 with its `Retry-After`. `None` when absent.
pub fn retry_after_hint(e: &anyhow::Error) -> Option<Duration> {
    let s = e.to_string();
    let rest = &s[s.find("retry after ")? + "retry after ".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().ok().map(Duration::from_secs)
}

/// Maximum consecutive rate-limit retries per pending reply before giving up,
/// warning/notifying, and dropping it so a permanently throttled destination
/// cannot wedge the tailer forever.
const MAX_PENDING_REPLY_RETRIES: u32 = 5;

/// Wait until `deadline` or until `cancel` flips true (checked in 250 ms
/// slices), so a long `Retry-After` never blocks shutdown or tailer exit.
async fn sleep_until_or_cancel(deadline: tokio::time::Instant, cancel: &AtomicBool) {
    loop {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return;
        }
        let step = deadline.min(now + Duration::from_millis(250));
        tokio::time::sleep_until(step).await;
    }
}

/// A reply waiting for transport acceptance, with its original destination.
struct PendingReply {
    received_at: Instant,
    response_time: Duration,
    adapter: Arc<dyn Adapter>,
    chat: String,
    thread: Option<String>,
    delivery: ReplyDelivery,
    retry_at: tokio::time::Instant,
    rate_limit_retries: u32,
}

impl PendingReply {
    /// Snapshot this queued turn's own sender and timing, even when a
    /// later inbound has already replaced the tailer's destination.
    async fn record_delivery(&self, manager: &SessionManager, session_id: &Id) {
        let response_ms = self.response_time.as_millis() as u64;
        let relay_ms = self.received_at.elapsed().as_millis() as u64;
        let retries = self.rate_limit_retries;
        info!(session = %session_id, response_ms, relay_ms, retries, "mirror: reply delivered");
        let at = chrono::Utc::now();
        let mut receipt = serde_json::json!({"channel_receipt": {
            "response_ms": response_ms, "relay_ms": relay_ms, "retries": retries,
            "source_id": self.adapter.source_message_id(),
            "chat": self.chat, "thread": self.thread, "at": at,
        }});
        let Ok(session) = manager.get(session_id).await else {
            return;
        };
        // A late delivery cannot replace another chat's timing or history.
        if session.meta["source"] != "channel"
            || session.meta["channel"] != self.adapter.channel().as_str()
            || session.meta["chat"].as_str() != Some(self.chat.as_str())
            || session.meta["thread"].as_str() != self.thread.as_deref()
        {
            return;
        }
        receipt["channel_sources"] = crate::relay_history::remember(
            &session.meta,
            crate::relay_history::Source {
                source_id: self.adapter.source_message_id().map(str::to_owned),
                at,
                response_ms,
                relay_ms,
                retries,
            },
        );
        if let Err(error) = manager.update_meta(session_id, receipt).await {
            warn!(%session_id, %error, "mirror: could not record delivery timing");
        }
    }

    /// Record a `FeedSend::RateLimited` attempt. Returns `true` and schedules
    /// the next `retry_at` while under [`MAX_PENDING_REPLY_RETRIES`], or
    /// `false` once the retry cap is reached (caller warns, notifies & drops).
    fn record_rate_limit(&mut self, error: &anyhow::Error, now: tokio::time::Instant) -> bool {
        self.rate_limit_retries += 1;
        if self.rate_limit_retries >= MAX_PENDING_REPLY_RETRIES {
            return false;
        }
        let delay = reply_retry_delay(error).max(Duration::from_secs(1));
        let Some(deadline) = now.checked_add(delay) else {
            // An unrepresentable hint can't be honored. Give up on this
            // reply rather than losing the tailer and its entire queue.
            return false;
        };
        self.retry_at = deadline;
        true
    }
}

/// Keep successful parts when a later part is rejected. Upload first: the
/// inline message can truthfully claim an attachment only after acceptance.
/// An upload refused for good (not a rate limit — `missing_scope`, a group
/// that restricts media, a timeout) abandons the attachment, never the
/// answer: the head still goes out, saying the rest is in Otto
/// (integrations-6-03). Nothing was sent yet, so this cannot duplicate.
struct ReplyDelivery {
    text: String,
    uploaded: bool,
    /// Why the attachment was abandoned (short, one line), once it was.
    attach_failed: Option<String>,
    sent: bool,
}

/// One short line of an upload error for the chat note.
fn short_error(e: &anyhow::Error) -> String {
    let line = e.to_string();
    let line = line.lines().next().unwrap_or_default().trim();
    let mut out = truncate_to_char_boundary(line, 120).to_string();
    if out.len() < line.len() {
        out.push('…');
    }
    out
}

impl ReplyDelivery {
    fn new(text: String) -> Self {
        Self {
            text,
            uploaded: false,
            attach_failed: None,
            sent: false,
        }
    }

    async fn attempt(
        &mut self,
        adapter: &Arc<dyn Adapter>,
        chat: &str,
        thread: Option<&str>,
    ) -> anyhow::Result<()> {
        let long = self.text.chars().count() > LONG_REPLY_THRESHOLD;
        if long && !self.uploaded && self.attach_failed.is_none() {
            match adapter
                .upload(chat, thread, "investigation.md", self.text.as_bytes())
                .await
            {
                Ok(()) => self.uploaded = true,
                // A rate limit is retried by the caller with every part intact.
                Err(e) if classify_send_error(&e) == FeedSend::RateLimited => return Err(e),
                Err(e) => {
                    warn!("mirror: reply attachment abandoned: {e}");
                    self.attach_failed = Some(short_error(&e));
                }
            }
        }
        if !self.sent {
            let head = truncate_to_char_boundary(&self.text, LONG_REPLY_HEAD_CHARS);
            let body = match (long, &self.attach_failed) {
                (false, _) => self.text.clone(),
                (true, None) => format!("{head}\n\n📎 full reply attached as investigation.md"),
                (true, Some(why)) => format!(
                    "{head}\n\n⚠️ the full reply could not be attached ({why}); \
                     open the session in Otto for the rest."
                ),
            };
            adapter.send_formatted(chat, thread, &body).await?;
            self.sent = true;
        }
        Ok(())
    }
}

async fn post_reply(
    adapter: &Arc<dyn Adapter>,
    chat: &str,
    thread: Option<&str>,
    text: &str,
) -> anyhow::Result<()> {
    let mut delivery = ReplyDelivery::new(text.to_owned());
    let mut attempt = 1;
    loop {
        match delivery.attempt(adapter, chat, thread).await {
            Ok(()) => return Ok(()),
            Err(error)
                if attempt < REPLY_ATTEMPTS
                    && classify_send_error(&error) == FeedSend::RateLimited =>
            {
                tokio::time::sleep(reply_retry_delay(&error)).await;
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn attach_after_cancel_replaces_the_dying_tailer() {
        let directory =
            std::env::temp_dir().join(format!("otto-mirror-reattach-{}", otto_core::new_id()));
        let pool = otto_state::db::open(&directory.join("state.sqlite"))
            .await
            .unwrap();
        let (events, _) = tokio::sync::broadcast::channel(16);
        let manager = Arc::new(SessionManager::new(
            otto_state::SessionsRepo::new(pool),
            events,
            otto_sessions::providers::ProviderRegistry::new(None),
        ));
        let mirror = Mirror::new(manager);
        let adapter: Arc<dyn Adapter> = Arc::new(CountingAdapter::default());
        // An unknown session keeps its tailer parked in `wait_for_artifact`,
        // which only re-checks `cancel` every `PSID_POLL`.
        let sid: Id = otto_core::new_id();
        mirror
            .attach(sid.clone(), adapter.clone(), "c".into(), None, false)
            .await;
        let first = Arc::clone(&mirror.sessions.lock().await[&sid].cancel);
        mirror.cancel(&sid).await;
        // Turn N+1 attaches before the cancelled tailer has woken.
        mirror
            .attach(sid.clone(), adapter, "c".into(), None, false)
            .await;
        let second = Arc::clone(&mirror.sessions.lock().await[&sid].cancel);
        assert!(
            !Arc::ptr_eq(&first, &second),
            "a cancelled entry is replaced"
        );
        // Let the old tailer wake, see its cancel and tear down.
        tokio::time::sleep(PSID_POLL * 3).await;
        let guard = mirror.sessions.lock().await;
        let entry = guard.get(&sid).expect("the new tailer's entry survives");
        assert!(Arc::ptr_eq(&entry.cancel, &second));
        assert!(!entry.cancel.load(Ordering::Relaxed));
        drop(guard);
        mirror.cancel(&sid).await;
    }

    #[tokio::test]
    async fn channel_receipt_persists_separate_timings_only_for_its_chat_and_thread() {
        let directory =
            std::env::temp_dir().join(format!("otto-mirror-receipt-{}", otto_core::new_id()));
        let pool = otto_state::db::open(&directory.join("state.sqlite"))
            .await
            .unwrap();
        let user = otto_state::UsersRepo::new(pool.clone())
            .create("owner", "", "Owner", true)
            .await
            .unwrap();
        let ws = otto_state::WorkspacesRepo::new(pool.clone())
            .create("Studio", directory.to_str().unwrap(), &user.id)
            .await
            .unwrap();
        let repo = otto_state::SessionsRepo::new(pool);
        let session = repo.create(otto_state::sessions::NewSession {
            workspace_id:ws.id, kind:otto_core::domain::SessionKind::Agent,
            provider:"claude".into(),title:"Ticket 94".into(),cwd:directory.to_string_lossy().into_owned(),
            provider_session_id:None,connection_id:None,created_by:user.id,
            meta:serde_json::json!({"source":"channel","channel":"telegram","chat":"7","thread":"42","keep":"value"}),
        }).await.unwrap();
        let (events, _) = tokio::sync::broadcast::channel(16);
        let manager = SessionManager::new(
            repo.clone(),
            events,
            otto_sessions::providers::ProviderRegistry::new(None),
        );
        let mut pending = PendingReply {
            received_at: Instant::now() - Duration::from_millis(250),
            response_time: Duration::from_millis(17),
            adapter: Arc::new(CountingAdapter::default()),
            chat: "7".into(),
            thread: Some("42".into()),
            delivery: ReplyDelivery::new("no transport".into()),
            retry_at: tokio::time::Instant::now(),
            rate_limit_retries: 2,
        };
        pending.record_delivery(&manager, &session.id).await;
        let saved = repo.get(&session.id).await.unwrap().meta;
        assert_eq!(saved["keep"], "value");
        let receipt = &saved["channel_receipt"];
        assert_eq!(receipt["response_ms"], 17);
        assert!(receipt["relay_ms"].as_u64().unwrap() >= 250);
        assert_eq!(receipt["retries"], 2);
        assert_eq!(receipt["chat"], "7");
        assert_eq!(receipt["thread"], "42");
        for field in ["at", "response_ms", "relay_ms", "retries"] {
            assert_eq!(saved["channel_sources"][0][field], receipt[field]);
        }
        pending.response_time = Duration::from_millis(999);
        for (chat, thread) in [("8", Some("42")), ("7", Some("43")), ("7", None)] {
            pending.chat = chat.into();
            pending.thread = thread.map(str::to_owned);
            pending.record_delivery(&manager, &session.id).await;
            assert_eq!(repo.get(&session.id).await.unwrap().meta, saved);
        }
    }

    #[test]
    fn unrepresentable_retry_after_drops_only_the_pending_reply() {
        let now = tokio::time::Instant::now();
        let mut pending = PendingReply {
            received_at: Instant::now(),
            response_time: Duration::ZERO,
            adapter: Arc::new(CountingAdapter::default()),
            chat: "C1".into(),
            thread: None,
            delivery: ReplyDelivery::new("hello".into()),
            retry_at: now,
            rate_limit_retries: 0,
        };
        let err = anyhow::anyhow!("ratelimited (retry after {}s)", u64::MAX);
        assert!(!pending.record_rate_limit(&err, now));
        assert_eq!(pending.retry_at, now);
    }

    #[test]
    fn reply_delay_never_shortens_server_cooldown() {
        assert_eq!(
            reply_retry_delay(&anyhow::anyhow!("ratelimited (retry after 120s)")),
            Duration::from_secs(120)
        );
        assert_eq!(
            reply_retry_delay(&anyhow::anyhow!("Too Many Requests: retry after 90")),
            Duration::from_secs(90)
        );
    }

    #[derive(Default)]
    struct UploadAdapter {
        uploads: std::sync::atomic::AtomicU32,
        messages: StdMutex<Vec<String>>,
        head_failures: std::sync::atomic::AtomicU32,
    }
    #[async_trait::async_trait]
    impl Adapter for UploadAdapter {
        async fn send(&self, _: &str, _: Option<&str>, text: &str) -> anyhow::Result<String> {
            if self
                .head_failures
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n: u32| {
                    n.checked_sub(1)
                })
                .is_ok()
            {
                anyhow::bail!("ratelimited (retry after 120s)");
            }
            self.messages.lock().unwrap().push(text.into());
            Ok("head".into())
        }
        async fn edit(&self, _: &str, _: &str, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn channel(&self) -> Channel {
            Channel::Slack
        }
        async fn upload(&self, _: &str, _: Option<&str>, _: &str, _: &[u8]) -> anyhow::Result<()> {
            if self.uploads.fetch_add(1, Ordering::Relaxed) == 0 {
                anyhow::bail!("ratelimited (retry after 120s)");
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn failed_long_reply_upload_retains_state_without_a_false_attachment_claim() {
        let a = Arc::new(UploadAdapter::default());
        let adapter = a.clone() as Arc<dyn Adapter>;
        let mut delivery = ReplyDelivery::new("x".repeat(LONG_REPLY_THRESHOLD + 1));
        assert!(delivery.attempt(&adapter, "C1", None).await.is_err());
        assert!(!delivery.uploaded);
        assert!(
            a.messages.lock().unwrap().is_empty(),
            "must not claim attachment before upload succeeds"
        );
        delivery.attempt(&adapter, "C1", None).await.unwrap();
        assert!(delivery.uploaded);
        assert_eq!(a.uploads.load(Ordering::Relaxed), 2);
        assert_eq!(a.messages.lock().unwrap().len(), 1);
        delivery.attempt(&adapter, "C1", None).await.unwrap();
        assert_eq!(a.uploads.load(Ordering::Relaxed), 2);
        assert_eq!(
            a.messages.lock().unwrap().len(),
            1,
            "settled parts are not repeated"
        );
    }

    #[tokio::test]
    async fn accepted_upload_is_not_repeated_when_the_head_is_rate_limited() {
        let a = Arc::new(UploadAdapter::default());
        a.uploads.store(1, Ordering::Relaxed); // upload endpoint is healthy
        a.head_failures.store(1, Ordering::Relaxed);
        let adapter = a.clone() as Arc<dyn Adapter>;
        let mut delivery = ReplyDelivery::new("x".repeat(LONG_REPLY_THRESHOLD + 1));
        assert!(delivery.attempt(&adapter, "C1", None).await.is_err());
        assert!(delivery.uploaded);
        delivery.attempt(&adapter, "C1", None).await.unwrap();
        assert_eq!(
            a.uploads.load(Ordering::Relaxed),
            2,
            "one accepted upload total"
        );
        assert_eq!(a.messages.lock().unwrap().len(), 1);
    }

    /// An upload refused for good (`missing_scope`): the head still goes out,
    /// once, with the note in place of the attachment claim.
    #[tokio::test]
    async fn a_permanently_refused_upload_still_posts_the_head_with_a_note() {
        #[derive(Default)]
        struct NoScope {
            uploads: std::sync::atomic::AtomicU32,
            messages: StdMutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl Adapter for NoScope {
            async fn send(&self, _: &str, _: Option<&str>, text: &str) -> anyhow::Result<String> {
                self.messages.lock().unwrap().push(text.into());
                Ok("m".into())
            }
            async fn edit(&self, _: &str, _: &str, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn channel(&self) -> Channel {
                Channel::Slack
            }
            async fn upload(
                &self,
                _: &str,
                _: Option<&str>,
                _: &str,
                _: &[u8],
            ) -> anyhow::Result<()> {
                self.uploads.fetch_add(1, Ordering::Relaxed);
                anyhow::bail!("slack files.uploadV2: missing_scope")
            }
        }
        let a = Arc::new(NoScope::default());
        let adapter = a.clone() as Arc<dyn Adapter>;
        let text = format!("HEAD-{}", "x".repeat(LONG_REPLY_THRESHOLD + 1));
        let mut delivery = ReplyDelivery::new(text);
        delivery.attempt(&adapter, "C1", None).await.unwrap();
        // Settled: a later attempt neither re-uploads nor re-sends.
        delivery.attempt(&adapter, "C1", None).await.unwrap();
        assert_eq!(a.uploads.load(Ordering::Relaxed), 1);
        let messages = a.messages.lock().unwrap();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].starts_with("HEAD-"), "{}", messages[0]);
        assert!(
            messages[0].contains("the full reply could not be attached (slack files.uploadV2: missing_scope); open the session in Otto for the rest."),
            "{}",
            messages[0]
        );
        assert!(!messages[0].contains("📎"), "no false attachment claim");
    }

    /// Fails `upload` with each queued error, then succeeds; records notes.
    #[derive(Default)]
    struct AttachAdapter {
        errors: StdMutex<Vec<String>>,
        uploads: std::sync::atomic::AtomicU32,
        notes: StdMutex<Vec<String>>,
    }
    #[async_trait::async_trait]
    impl Adapter for AttachAdapter {
        async fn send(&self, _: &str, _: Option<&str>, text: &str) -> anyhow::Result<String> {
            self.notes.lock().unwrap().push(text.into());
            Ok("n".into())
        }
        async fn edit(&self, _: &str, _: &str, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn channel(&self) -> Channel {
            Channel::Slack
        }
        async fn upload(&self, _: &str, _: Option<&str>, _: &str, _: &[u8]) -> anyhow::Result<()> {
            self.uploads.fetch_add(1, Ordering::Relaxed);
            let mut errs = self.errors.lock().unwrap();
            if errs.is_empty() {
                Ok(())
            } else {
                Err(anyhow::anyhow!(errs.remove(0)))
            }
        }
    }

    fn attach(errors: &[&str]) -> (Arc<AttachAdapter>, Arc<dyn Adapter>) {
        let a = Arc::new(AttachAdapter {
            errors: StdMutex::new(errors.iter().map(|s| s.to_string()).collect()),
            ..Default::default()
        });
        let d: Arc<dyn Adapter> = a.clone();
        (a, d)
    }

    /// integrations-5-05: a rate-limited upload is retried once after its
    /// hint and lands with no note.
    #[tokio::test]
    async fn rate_limited_upload_is_retried_once() {
        let (a, d) = attach(&["slack upload PUT: ratelimited (retry after 0s)"]);
        assert!(upload_or_note(&d, "C1", Some("1.2"), "r.pdf", b"x").await);
        assert_eq!(a.uploads.load(Ordering::Relaxed), 2);
        assert!(a.notes.lock().unwrap().is_empty());
    }

    /// integrations-5-05: an upload that keeps failing (or fails with no
    /// rate-limit hint) posts a thread note naming the file and the cause.
    #[tokio::test]
    async fn failed_upload_posts_a_thread_note() {
        let (a, d) = attach(&["ratelimited (retry after 0s)"; 2]);
        assert!(!upload_or_note(&d, "C1", None, "r.pdf", b"x").await);
        assert_eq!(a.uploads.load(Ordering::Relaxed), 2, "one retry only");
        let notes = a.notes.lock().unwrap().clone();
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].contains("could not attach `r.pdf`"),
            "{}",
            notes[0]
        );
        assert!(notes[0].contains("ratelimited"), "{}", notes[0]);

        let (a, d) = attach(&["slack upload PUT: operation timed out"]);
        assert!(!upload_or_note(&d, "C1", None, "big.zip", b"x").await);
        assert_eq!(a.uploads.load(Ordering::Relaxed), 1, "no hint, no retry");
        assert_eq!(a.notes.lock().unwrap().len(), 1);
    }

    /// Fails `send_formatted` with each queued error, then succeeds.
    struct FlakyAdapter {
        errors: StdMutex<Vec<String>>,
        calls: std::sync::atomic::AtomicU32,
    }

    #[async_trait::async_trait]
    impl Adapter for FlakyAdapter {
        async fn send(&self, _c: &str, _t: Option<&str>, _x: &str) -> anyhow::Result<String> {
            unreachable!("replies go through send_formatted")
        }
        async fn send_formatted(
            &self,
            _c: &str,
            _t: Option<&str>,
            _x: &str,
        ) -> anyhow::Result<String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let mut errs = self.errors.lock().unwrap();
            if errs.is_empty() {
                Ok("ts1".into())
            } else {
                Err(anyhow::anyhow!(errs.remove(0)))
            }
        }
        async fn edit(&self, _c: &str, _m: &str, _x: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn channel(&self) -> Channel {
            Channel::Slack
        }
    }

    fn flaky(errors: &[&str]) -> Arc<FlakyAdapter> {
        Arc::new(FlakyAdapter {
            errors: StdMutex::new(errors.iter().map(|s| s.to_string()).collect()),
            calls: std::sync::atomic::AtomicU32::new(0),
        })
    }

    /// Counts typing / edit calls; reports `supports_typing() == true` (the
    /// Telegram shape, the one with a live typing loop).
    #[derive(Default)]
    struct CountingAdapter {
        typing: std::sync::atomic::AtomicU32,
        edits: std::sync::atomic::AtomicU32,
    }

    #[async_trait::async_trait]
    impl Adapter for CountingAdapter {
        async fn send(&self, _c: &str, _t: Option<&str>, _x: &str) -> anyhow::Result<String> {
            Ok("m1".into())
        }
        async fn edit(&self, _c: &str, _m: &str, _x: &str) -> anyhow::Result<()> {
            self.edits.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        fn channel(&self) -> Channel {
            Channel::Telegram
        }
        async fn typing(&self, _c: &str) -> anyhow::Result<()> {
            self.typing.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        fn supports_typing(&self) -> bool {
            true
        }
    }

    /// perf §15 N2: between turns the typing loop is parked on the watch —
    /// zero typing calls while no turn is live — and a turn start
    /// (`begin_turn` flips the watch) resumes it at once, once per interval,
    /// until the turn ends again. Real clock, scaled cadence (40 ms for 4 s).
    #[tokio::test]
    async fn typing_loop_parks_between_turns_and_resumes_on_begin_turn() {
        let every = Duration::from_millis(40);
        let a = Arc::new(CountingAdapter::default());
        let dest = Arc::new(StdMutex::new(Destination {
            adapter: a.clone(),
            chat: "c".into(),
            thread: None,
            agent_reply: false,
        }));
        let active = tokio::sync::watch::Sender::new(false);
        let stop = Arc::new(AtomicBool::new(false));
        let task = spawn_typing_loop(stop.clone(), active.subscribe(), dest, every);
        // 15 intervals with no turn: parked.
        tokio::time::sleep(every * 15).await;
        assert_eq!(a.typing.load(Ordering::Relaxed), 0, "parked between turns");

        active.send_replace(true);
        tokio::time::sleep(every / 4).await;
        assert_eq!(a.typing.load(Ordering::Relaxed), 1, "resumes at once");
        tokio::time::sleep(every * 5).await;
        let live = a.typing.load(Ordering::Relaxed);
        assert!((4..=7).contains(&live), "about one per interval: {live}");

        active.send_replace(false);
        tokio::time::sleep(every * 2).await;
        let after = a.typing.load(Ordering::Relaxed);
        tokio::time::sleep(every * 15).await;
        assert_eq!(a.typing.load(Ordering::Relaxed), after, "parked again");

        stop.store(true, Ordering::Relaxed);
        drop(active);
        task.await.unwrap();
        assert_eq!(a.edits.load(Ordering::Relaxed), 0);
    }

    /// perf §15 N2: between turns the status loop wakes only for the slow
    /// liveness probe (an idle wake never refreshes the feed header); during
    /// a turn it ticks every STATUS_TICK. Real clock, scaled cadence.
    /// S5-06: the turn hold ends on the Final (idle), on a stopped tailer,
    /// or at the cap — never earlier while the turn is live.
    #[tokio::test]
    async fn a_turn_hold_waits_for_the_final() {
        let tx = tokio::sync::watch::Sender::new(true);
        let rx = tx.subscribe();
        let wait = tokio::spawn(wait_until_idle(rx, Duration::from_secs(5)));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!wait.is_finished(), "still live: the next turn must wait");
        tx.send_replace(false); // the Final
        tokio::time::timeout(Duration::from_secs(1), wait)
            .await
            .expect("released on the Final")
            .unwrap();
        // A stopped tailer (sender gone) releases it as well…
        let tx = tokio::sync::watch::Sender::new(true);
        let rx = tx.subscribe();
        drop(tx);
        tokio::time::timeout(
            Duration::from_secs(1),
            wait_until_idle(rx, Duration::from_secs(5)),
        )
        .await
        .expect("released when the tailer stops");
        // …and the cap bounds a turn that never ends.
        let tx = tokio::sync::watch::Sender::new(true);
        let started = Instant::now();
        wait_until_idle(tx.subscribe(), Duration::from_millis(150)).await;
        assert!(started.elapsed() >= Duration::from_millis(150));
    }

    #[tokio::test]
    async fn status_wakes_park_between_turns() {
        let tick = Duration::from_millis(20);
        let probe = Duration::from_millis(150);
        let mut ticker = tokio::time::interval(tick);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let start = Instant::now();
        let (mut header_refreshes, mut wakes) = (0, 0);
        while start.elapsed() < probe * 3 {
            wakes += 1;
            if !next_status_wake(false, &mut ticker, probe).await {
                header_refreshes += 1;
            }
        }
        assert_eq!(header_refreshes, 0, "no feed edits between turns");
        assert_eq!(wakes, 3, "only the liveness probe");

        let start = Instant::now();
        let mut live = 0;
        while start.elapsed() < tick * 10 {
            if !next_status_wake(true, &mut ticker, probe).await {
                live += 1;
            }
        }
        assert!(live >= 8, "{live} header ticks in 10 intervals");
    }

    #[test]
    fn long_tools_quiet_the_mirror_until_activity_resumes() {
        let start = Instant::now();
        let mut watch = TurnWatchdog::new(TURN_STALL_TIMEOUT, start);
        let edit = start + Duration::from_secs(10);
        assert!(!watch.status_due(start + Duration::from_secs(25), Some(edit)));
        assert!(watch.status_due(start + Duration::from_secs(70), Some(edit)));
        watch.begin_turn(start + Duration::from_secs(30));
        assert!(watch.status_due(start + Duration::from_secs(33), Some(edit)));
    }

    /// perf §15 N6: a turn that never writes its Final drops to idle after
    /// the stall timeout without transcript activity.
    #[test]
    fn a_silent_turn_stalls_after_the_timeout() {
        let t0 = Instant::now();
        let turn = tokio::sync::watch::Sender::new(true);
        let mut w = TurnWatchdog::new(TURN_STALL_TIMEOUT, t0);
        assert!(!w.check_stall(t0, &turn));
        assert!(!w.check_stall(t0 + TURN_STALL_TIMEOUT - Duration::from_secs(1), &turn));
        assert!(*turn.borrow(), "still live just under the timeout");
        // A clock that went "backwards" (activity stamped after `now`) is fresh.
        let mut ahead = TurnWatchdog::new(TURN_STALL_TIMEOUT, t0 + Duration::from_secs(5));
        assert!(!ahead.check_stall(t0, &turn));
        assert!(w.check_stall(t0 + TURN_STALL_TIMEOUT, &turn));
        assert!(!*turn.borrow(), "a stalled turn drops to idle");
    }

    /// perf §15 S3: a stall is not the end of the turn. A legitimately silent
    /// tool (a long build) reports back later; its Tool event must re-enter
    /// the active state (fast poll, typing, status header) — every watcher of
    /// the turn flag (tailer poll, typing loop, status ticker) sees the flip.
    /// A Final while stalled, or activity on a turn that never stalled, must
    /// not (re-)arm anything. Shortened stall interval.
    #[test]
    fn a_stalled_turn_re_arms_on_new_tool_activity() {
        let stall = Duration::from_millis(50);
        let t0 = Instant::now();
        let turn = tokio::sync::watch::Sender::new(true);
        let mut poll = turn.subscribe();
        let mut w = TurnWatchdog::new(stall, t0);

        // Live activity just keeps the clock fresh — no spurious flips.
        w.on_activity(t0 + stall / 2, false, &turn);
        assert!(!w.check_stall(t0 + stall, &turn));
        assert!(!poll.has_changed().unwrap(), "no flip while live");

        // Silent past the timeout → idle.
        let t1 = t0 + stall / 2 + stall;
        assert!(w.check_stall(t1, &turn));
        assert!(poll.has_changed().unwrap());
        assert!(!*poll.borrow_and_update(), "stalled → idle cadence");

        // The long tool finishes: its Tool event re-arms the turn.
        let t2 = t1 + stall * 4;
        w.on_activity(t2, false, &turn);
        assert!(poll.has_changed().unwrap(), "watchers woken");
        assert!(*poll.borrow_and_update(), "new activity → active again");
        // …with a fresh clock: not instantly re-stalled, but it can stall again.
        assert!(!w.check_stall(t2 + stall / 2, &turn));
        assert!(w.check_stall(t2 + stall, &turn));
        assert!(!*poll.borrow_and_update());

        // A Final that arrives while stalled ends the turn — it stays idle.
        w.on_activity(t2 + stall * 2, true, &turn);
        assert!(!poll.has_changed().unwrap(), "Final never re-arms");
        // And after that, stray activity doesn't resurrect the ended turn.
        w.on_activity(t2 + stall * 3, false, &turn);
        assert!(!*turn.borrow());

        // begin_turn forgets the stall state.
        w.check_stall(t2 + stall * 10, &turn);
        w.begin_turn(t2 + stall * 10);
        turn.send_replace(true);
        poll.borrow_and_update();
        w.on_activity(t2 + stall * 11, false, &turn);
        assert!(
            !poll.has_changed().unwrap(),
            "fresh turn — nothing to re-arm"
        );
    }

    #[tokio::test]
    async fn a_rate_limited_final_reply_is_re_posted() {
        let a = flaky(&[
            "slack chat.postMessage (formatted): ratelimited (retry after 0s)",
            "slack chat.postMessage (formatted): ratelimited (retry after 0s)",
        ]);
        let dyn_a: Arc<dyn Adapter> = a.clone();
        post_reply(&dyn_a, "C1", Some("1.2"), "the answer")
            .await
            .expect("delivered on the third attempt");
        assert_eq!(a.calls.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn retries_are_bounded_and_only_for_rate_limits() {
        // Three 429s in a row: gives up after REPLY_ATTEMPTS.
        let a = flaky(&["ratelimited (retry after 0s)"; 3]);
        let dyn_a: Arc<dyn Adapter> = a.clone();
        assert!(post_reply(&dyn_a, "C1", None, "x").await.is_err());
        assert_eq!(a.calls.load(Ordering::Relaxed), REPLY_ATTEMPTS);
        // A permanent error, or a timeout that may have landed, is not re-sent.
        for err in [
            "slack chat.postMessage: channel_not_found",
            "error sending request: operation timed out",
        ] {
            let a = flaky(&[err]);
            let dyn_a: Arc<dyn Adapter> = a.clone();
            assert!(post_reply(&dyn_a, "C1", None, "x").await.is_err());
            assert_eq!(a.calls.load(Ordering::Relaxed), 1, "{err}");
        }
    }

    #[test]
    fn retry_after_hint_reads_the_adapter_wording() {
        let e = anyhow::anyhow!("slack chat.postMessage: ratelimited (retry after 7s)");
        assert_eq!(retry_after_hint(&e), Some(Duration::from_secs(7)));
        let e = anyhow::anyhow!("HTTP status client error (429 Too Many Requests)");
        assert_eq!(retry_after_hint(&e), None);
        assert_eq!(classify_send_error(&e), FeedSend::RateLimited);
    }

    #[test]
    fn render_feed_short_is_verbatim() {
        let lines = vec!["one".to_string(), "two".to_string()];
        assert_eq!(render_feed("🧠 working…", &lines), "🧠 working…\none\ntwo");
    }

    #[test]
    fn status_header_cycles_through_phrases() {
        // First phrase, and wraps around after the last.
        assert_eq!(status_header(0), format!("🧠 {}", STATUS_PHRASES[0]));
        assert_eq!(
            status_header(STATUS_PHRASES.len()),
            format!("🧠 {}", STATUS_PHRASES[0])
        );
        assert_eq!(
            status_header(STATUS_PHRASES.len() + 1),
            format!("🧠 {}", STATUS_PHRASES[1])
        );
    }

    #[test]
    fn render_tool_line_plain_step_is_just_the_display() {
        assert_eq!(
            render_tool_line("📖 read: ~/x.md", None, true),
            "📖 read: ~/x.md"
        );
    }

    #[test]
    fn render_tool_line_terminal_uses_fenced_block_on_slack() {
        // Slack (code_blocks=true) → command rendered as a ``` fenced block so it
        // shows as a bordered code preview, matching the reference design.
        assert_eq!(
            render_tool_line("💻 terminal", Some("python ~/app.py"), true),
            "💻 terminal\n```\npython ~/app.py\n```"
        );
    }

    #[test]
    fn render_tool_line_terminal_indents_on_plain_channel() {
        // Telegram (code_blocks=false) → indented plain lines, no literal fences.
        assert_eq!(
            render_tool_line("💻 terminal", Some("cd ~/app\nmake build"), false),
            "💻 terminal\n    cd ~/app\n    make build"
        );
    }

    #[test]
    fn extract_send_blocks_parses_marked_replies() {
        // Multiple blocks, trimmed; prose around them ignored.
        let text = "thinking…\n⟦otto-send⟧ Hello! ⟦/otto-send⟧ more\n⟦otto-send⟧line one\nline two⟦/otto-send⟧";
        assert_eq!(
            extract_send_blocks(text),
            vec!["Hello!".to_string(), "line one\nline two".to_string()]
        );
        // No markers → no blocks (caller falls back to the whole message).
        assert!(extract_send_blocks("just a normal reply").is_empty());
        // Unterminated marker is ignored.
        assert!(extract_send_blocks("⟦otto-send⟧ oops no close").is_empty());
        // Empty block skipped.
        assert!(extract_send_blocks("⟦otto-send⟧   ⟦/otto-send⟧").is_empty());
    }

    #[test]
    fn extract_file_paths_parses_marked_attachments() {
        // Multiple directives, trimmed; works alongside send blocks and prose.
        let text = "summary ⟦otto-send⟧hi⟦/otto-send⟧\n⟦otto-file⟧ /tmp/a.md ⟦/otto-file⟧ and \
                    ⟦otto-file⟧/tmp/b.md⟦/otto-file⟧";
        assert_eq!(
            extract_file_paths(text),
            vec!["/tmp/a.md".to_string(), "/tmp/b.md".to_string()]
        );
        // No markers / empty / unterminated → nothing to upload.
        assert!(extract_file_paths("no attachments here").is_empty());
        assert!(extract_file_paths("⟦otto-file⟧   ⟦/otto-file⟧").is_empty());
        assert!(extract_file_paths("⟦otto-file⟧/tmp/x.md no close").is_empty());
    }

    #[test]
    fn strip_file_directives_removes_markup_keeps_prose() {
        assert_eq!(
            strip_file_directives("Done. ⟦otto-file⟧/tmp/r.md⟦/otto-file⟧ See report."),
            "Done.  See report."
        );
        // Plain text is untouched.
        assert_eq!(strip_file_directives("just text"), "just text");
        // Unterminated marker is left verbatim (so it's visible, not silently eaten).
        assert_eq!(
            strip_file_directives("oops ⟦otto-file⟧/tmp/x"),
            "oops ⟦otto-file⟧/tmp/x"
        );
    }

    #[test]
    fn classify_send_error_matches_slack_error_codes() {
        // Slack API errors embedded by the adapter (verbatim error code).
        for code in [
            "cannot_reply_to_message",
            "thread_not_found",
            "channel_not_found",
            "is_archived",
        ] {
            let e = anyhow::anyhow!("slack chat.postMessage: {code}");
            assert_eq!(classify_send_error(&e), FeedSend::Permanent, "{code}");
        }
        // HTTP 429 (reqwest error_for_status Display) and Slack's own code.
        let e = anyhow::anyhow!(
            "HTTP status client error (429 Too Many Requests) for url (https://slack.com/api/chat.postMessage)"
        );
        assert_eq!(classify_send_error(&e), FeedSend::RateLimited);
        let e = anyhow::anyhow!("slack chat.postMessage: ratelimited");
        assert_eq!(classify_send_error(&e), FeedSend::RateLimited);
        // Anything else (network blips, timeouts) retries on the next tick.
        let e = anyhow::anyhow!("error sending request: connection reset by peer");
        assert_eq!(classify_send_error(&e), FeedSend::Transient);
    }

    #[test]
    fn classify_send_error_matches_telegram_descriptions() {
        for desc in [
            "Bad Request: chat not found",
            "Forbidden: bot was blocked by the user",
            "Forbidden: bot was kicked from the group chat",
            "Bad Request: message to be replied not found",
            "Unauthorized",
        ] {
            let e = anyhow::anyhow!("Telegram sendMessage failed: {desc}");
            assert_eq!(classify_send_error(&e), FeedSend::Permanent, "{desc}");
        }
        let e =
            anyhow::anyhow!("Telegram editMessageText failed: Too Many Requests: retry after 5");
        assert_eq!(classify_send_error(&e), FeedSend::RateLimited);
        // An unchanged edit is a no-op success, not a failure to count.
        let e = anyhow::anyhow!(
            "Telegram editMessageText failed: Bad Request: message is not modified: specified new message content and reply markup are exactly the same"
        );
        assert_eq!(classify_send_error(&e), FeedSend::Ok);
    }

    #[test]
    fn feed_health_trips_on_permanent_error() {
        let mut feed = FeedHealth::new();
        assert!(feed.can_send());
        feed.apply(FeedSend::Permanent);
        assert!(
            !feed.can_send(),
            "permanent error kills the feed for the turn"
        );
    }

    #[test]
    fn feed_health_trips_after_max_consecutive_failures() {
        let mut feed = FeedHealth::new();
        for _ in 0..MAX_FEED_FAILURES - 1 {
            feed.apply(FeedSend::Transient);
        }
        // A success in between resets the counter.
        feed.apply(FeedSend::Ok);
        assert!(feed.can_send());
        for _ in 0..MAX_FEED_FAILURES {
            feed.apply(FeedSend::Transient);
        }
        assert!(
            !feed.can_send(),
            "cap on consecutive failures trips the feed"
        );
    }

    #[test]
    fn feed_health_backs_off_on_rate_limit() {
        let mut feed = FeedHealth::new();
        feed.apply(FeedSend::RateLimited);
        assert!(!feed.can_send(), "rate limit starts a cooldown");
        assert!(!feed.dead, "rate limit alone does not kill the feed");
        // Cooldown elapsed → sending resumes.
        feed.cooldown_until = Instant::now() - Duration::from_secs(1);
        assert!(feed.can_send());
    }

    #[test]
    fn render_feed_trims_oldest_to_fit_budget() {
        // ~95 chars/line × 200 lines ≫ FEED_CHAR_BUDGET, forcing a trim.
        let lines: Vec<String> = (0..200)
            .map(|i| format!("step {i}: {}", "x".repeat(88)))
            .collect();
        let out = render_feed("🧠 done — 200 steps", &lines);

        assert!(
            out.chars().count() <= FEED_CHAR_BUDGET + 64,
            "stays within the channel char budget (plus the elision note)"
        );
        assert!(
            out.contains("earlier step"),
            "notes how many steps were elided"
        );
        assert!(out.contains("step 199:"), "keeps the most recent step");
        assert!(!out.contains("step 0:"), "drops the oldest step");
    }

    #[tokio::test]
    async fn upload_file_paths_caps_attachments_per_reply() {
        #[derive(Default)]
        struct RecordingAdapter {
            uploads: StdMutex<Vec<String>>,
            notes: StdMutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl Adapter for RecordingAdapter {
            async fn send(&self, _: &str, _: Option<&str>, text: &str) -> anyhow::Result<String> {
                self.notes.lock().unwrap().push(text.to_string());
                Ok("m".into())
            }
            async fn edit(&self, _: &str, _: &str, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            async fn upload(
                &self,
                _: &str,
                _: Option<&str>,
                filename: &str,
                _: &[u8],
            ) -> anyhow::Result<()> {
                self.uploads.lock().unwrap().push(filename.to_string());
                Ok(())
            }
            fn channel(&self) -> Channel {
                Channel::Slack
            }
        }

        let dir = std::env::temp_dir().join(format!("otto-mirror-cap-{}", otto_core::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Vec::new();
        for i in 0..(MAX_ATTACHMENTS_PER_REPLY + 4) {
            let p = dir.join(format!("report-{i}.md"));
            std::fs::write(&p, format!("file {i}")).unwrap();
            paths.push(p.to_string_lossy().into_owned());
        }

        let rec = Arc::new(RecordingAdapter::default());
        let adapter: Arc<dyn Adapter> = rec.clone();
        upload_file_paths(&adapter, "C1", Some("1.0"), &paths, dir.to_str().unwrap()).await;

        assert_eq!(rec.uploads.lock().unwrap().len(), MAX_ATTACHMENTS_PER_REPLY);
        let notes = rec.notes.lock().unwrap();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("4 more skipped"), "{notes:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn pending_reply_caps_consecutive_rate_limit_retries_and_honors_cancel() {
        struct DummyAdapter;
        #[async_trait::async_trait]
        impl Adapter for DummyAdapter {
            async fn send(&self, _: &str, _: Option<&str>, _: &str) -> anyhow::Result<String> {
                Ok(String::new())
            }
            async fn edit(&self, _: &str, _: &str, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn channel(&self) -> Channel {
                Channel::Slack
            }
        }

        let now = tokio::time::Instant::now();
        let mut pending = PendingReply {
            received_at: Instant::now(),
            response_time: Duration::ZERO,
            adapter: Arc::new(DummyAdapter),
            chat: "C1".into(),
            thread: None,
            delivery: ReplyDelivery::new("hello".into()),
            retry_at: now,
            rate_limit_retries: 0,
        };
        let err = anyhow::anyhow!("Slack HTTP 429 Too Many Requests (retry after 3)");
        for attempt in 1..MAX_PENDING_REPLY_RETRIES {
            assert!(
                pending.record_rate_limit(&err, now),
                "attempt {attempt} should still schedule a retry"
            );
            assert!(pending.retry_at >= now + Duration::from_secs(3));
        }
        assert!(
            !pending.record_rate_limit(&err, now),
            "hitting MAX_PENDING_REPLY_RETRIES must stop retrying and drop"
        );
        assert_eq!(pending.rate_limit_retries, MAX_PENDING_REPLY_RETRIES);

        // A long retry sleep wakes promptly on cancel instead of blocking shutdown.
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_flip = Arc::clone(&cancel);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel_flip.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        sleep_until_or_cancel(
            tokio::time::Instant::now() + Duration::from_secs(600),
            &cancel,
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "sleep_until_or_cancel should exit promptly on cancel, took {:?}",
            started.elapsed()
        );
    }
}
