//! Workflow execution engine: topologically runs a node graph, threading each
//! node's JSON output to its successors. Heavy/long node kinds (agent turns)
//! execute for real; the game-build / verify kinds are structured scaffolds
//! (they need an external engine that isn't bundled).
//!
//! A run executes in a background task that persists progress to `workflow_runs`
//! after every node, so the UI can poll run status live.
//!
//! ## Events
//! The engine broadcasts `Event::WorkflowRunUpdated` on the shared event bus at
//! every node transition (start/finish) and at run completion, letting the UI
//! replace its 700ms poll loop with a WS subscription. A capped poll is kept as
//! a fallback in case events are missed (network drop, reconnect).
//!
//! ## No node-result caching
//! Every node executes in its own run. Cross-run caching was removed (it
//! replayed outputs whose real input — repos, worktrees, external state — had
//! changed); read the "Cross-run node-result caching removed" note above
//! `RUN_WALL_CLOCK_TIMEOUT` before re-adding anything like it.
//! `workflow_node_cache` is a dormant table.

#[cfg(test)]
use otto_review::engine::checks_review_agent;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use otto_agent_run::phase_feed::bound_activity;
use otto_brokers::types::{ConsumeReq, ValueFormat};
use otto_core::domain::{Channel, User, Workspace};
use otto_core::event::Event;
use otto_core::paths::expand_tilde;
use otto_core::text::clip_bytes as truncate;
use otto_core::workflows::{
    NodeActivity, NodeRunState, NodeStatus, RunScope, RunStatus, Workflow, WorkflowGraph,
    WorkflowNode, WorkflowRun,
};
use otto_core::{Id, Result};
use otto_dbviewer::QueryRequest;
use otto_state::WorkflowsRepo;
use serde_json::{json, Value};

use crate::state::ServerCtx;
use crate::turn_oracle::{self, cap_node_logs, CompleteVia, Phase};
use otto_workflows::catalog::validate_node_output;
pub use otto_workflows::catalog::{is_known_kind, node_catalog};
pub(crate) use otto_workflows::graph::descendants_inclusive;
use otto_workflows::graph::{assemble_input, eval_outgoing, outgoing_edges, topo_order};
pub(crate) use otto_workflows::location::{
    ensure_path_in_workspace, git_main_worktree, looks_like_path, match_repo_path,
};
use otto_workflows::retry::{
    is_outer_retryable as is_retryable, outcome_error, resolve_retry, retry_backoff,
};
use otto_workflows::run_queue::{
    max_parallel_runs, resolve_chat_target, result_workspace, ChatTarget,
};
use otto_workflows::step_util::{
    brief_summary, canvas_node_ext, extract_code_block, harvest_session_ids, is_reportable,
    merge_published_refs, node_display_name, node_label, node_skill_names, normalize_prompt,
    param_str_list, seed_input_from_entries, short_id,
};
use otto_workflows::step_util::{
    build_run_summary, canvas_rel, collect_pr_targets, find_step_handoff, loop_checkpoint,
    node_cwd, parse_checks, skipped_hooks_note,
};
pub(crate) use run::hold;

/// Session and review associations share the ordered progress stream. Reviews
/// are recorded as soon as they exist, even when the step does not await them.
enum AgentAssociation {
    Session(String),
    Review(String),
    /// A runtime thread's progress and record (`step_thread`).
    Step(step_thread::StepNote),
    /// A review's rows as the step's sub-threads: `(review_id, rows)`.
    Children(String, Vec<otto_core::workflows::ChildThread>),
}

fn record_association(state: &mut NodeRunState, association: AgentAssociation) -> bool {
    let (ids, id) = match association {
        AgentAssociation::Session(id) => (&mut state.sessions, id),
        AgentAssociation::Review(id) => (&mut state.review_ids, id),
        AgentAssociation::Step(n) => return step_thread::record(state, n),
        AgentAssociation::Children(review, rows) => {
            return otto_review::thread_run::merge_children(&mut state.children, &review, rows)
        }
    };
    if ids.contains(&id) {
        return false;
    }
    ids.push(id);
    true
}

/// Cap on a node's kept log lines. Phase lines are chatty (a 20-agent sweep
/// changes its count 40 times), so they are kept only up to here — and the cap
/// evicts ONLY phase lines, never a `▶`/`✓`/`⚠`/`↻`/`✗`, retry, edge or persist
/// line. Keeps `nodes_json` and `NODE_EVENT_MAX_BYTES` bounded. See design R5.5.
const NODE_LOG_CAP: usize = 200;

/// While a node RUNS its live log is capped here (same phase-only eviction as
/// [`NODE_LOG_CAP`], which still applies at node end): a chatty step used to
/// grow the vector without bound, and every persist re-serializes it.
const NODE_LIVE_LOG_CAP: usize = 5 * NODE_LOG_CAP;

/// Live log lines are persisted at most this often per node (plus a flush
/// every [`LOG_PERSIST_LINES`] lines): each persist rewrites the whole run's
/// `nodes_json` (O(run size)), so one write per line made a 500-step run cost
/// O(lines × run size). The run view refetches on the persisted rev, so a line
/// shows up at most this late.
const LOG_PERSIST_EVERY: Duration = Duration::from_millis(250);
/// A running node's backstop status read, in 2 s cancel-poll ticks (perf W1):
/// the first tick, then every 30 s. Cancels normally arrive as an
/// announcement (`otto_state::workflows::subscribe_cancels`) and wake the node
/// at once; this only covers a status flip that bypassed `request_cancel`.
const CANCEL_SAFETY_TICKS: u32 = 15;
/// A running node's cancel-poll tick (see [`CancelWatch`]).
#[cfg(not(test))]
const CANCEL_POLL: Duration = Duration::from_secs(2);
#[cfg(test)]
const CANCEL_POLL: Duration = Duration::from_millis(80);

/// What a running node's [`CancelWatch`] woke for.
#[derive(Debug, PartialEq, Eq)]
enum CancelWake {
    /// The run's status is `canceled`: stop the node.
    Canceled,
    /// A chat `skip` marker for this step was consumed; whether the run is
    /// parked at an approval (a gate is never skippable).
    Skip { parked_at_approval: bool },
}

/// A running node's cancel watch (perf W1). It used to `get_run` — `SELECT *`
/// plus a parse of 50–200 KB of `nodes_json` — every 2 s for the life of every
/// running node. Now a cancel is ANNOUNCED by `request_cancel`
/// (`otto_state::workflows::subscribe_cancels`) and wakes the node at once;
/// the periodic tick only consumes the in-memory chat `skip` marker, and reads
/// the run's STATUS (never its body) on the first tick, every
/// [`CANCEL_SAFETY_TICKS`] after, and when a skip needs the approval flag.
struct CancelWatch {
    run_id: Id,
    rx: tokio::sync::broadcast::Receiver<Id>,
    poll: tokio::time::Interval,
    ticks: u32,
    /// An announcement for this run was received but its status check has
    /// not completed yet. A `select!` that drops [`Self::next`] mid-check
    /// (a log line won the race) used to lose the consumed announcement —
    /// the stop then waited for the 30 s safety read while the agent worked.
    pending: bool,
}

impl CancelWatch {
    fn new(run_id: &Id, period: Duration) -> Self {
        Self {
            run_id: run_id.clone(),
            rx: otto_state::workflows::subscribe_cancels(),
            poll: tokio::time::interval(period),
            ticks: 0,
            pending: false,
        }
    }

    /// Resolve on the next cancel or consumed skip marker. Cancel-safe for a
    /// `select!` arm: dropping it mid-way loses nothing but a status read.
    async fn next(&mut self, repo: &WorkflowsRepo, take_skip: impl Fn() -> bool) -> CancelWake {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            if self.pending {
                if repo.is_canceled(&self.run_id).await {
                    return CancelWake::Canceled;
                }
                self.pending = false;
            }
            tokio::select! {
                ev = self.rx.recv() => {
                    // Ours, or a lag (re-check). Closed can't happen: the bus
                    // is a static.
                    let ours = match ev {
                        Ok(id) => id == self.run_id,
                        Err(RecvError::Lagged(_)) => true,
                        Err(RecvError::Closed) => false,
                    };
                    // Checked at the top of the loop, so a drop mid-check
                    // keeps the announcement for the next call.
                    self.pending |= ours;
                }
                _ = self.poll.tick() => {
                    let safety = self.ticks.is_multiple_of(CANCEL_SAFETY_TICKS);
                    self.ticks = self.ticks.wrapping_add(1);
                    let skip = take_skip();
                    let mut parked_at_approval = false;
                    if safety || skip {
                        if let Ok(Some((status, waiting))) = repo.run_status(&self.run_id).await {
                            if status == RunStatus::Canceled {
                                return CancelWake::Canceled;
                            }
                            parked_at_approval = waiting;
                        }
                    }
                    if skip {
                        return CancelWake::Skip { parked_at_approval };
                    }
                }
            }
        }
    }
}
const LOG_PERSIST_LINES: usize = 20;

/// Block until an event `is_wake` accepts arrives, the bus lags (ours may have
/// been dropped — re-check), or `wake_at` passes. Other events are skipped; a
/// closed bus degrades to sleeping until `wake_at`. The building block of the
/// event-driven waits (a long-poll subscribes BEFORE its first read, then
/// re-reads only when this returns) that replaced fixed-interval row polls.
pub(crate) async fn wake_on_event(
    rx: &mut tokio::sync::broadcast::Receiver<Event>,
    is_wake: impl Fn(&Event) -> bool,
    wake_at: tokio::time::Instant,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match tokio::time::timeout_at(wake_at, rx.recv()).await {
            Err(_) => return,                        // safety / deadline tick
            Ok(Ok(ev)) if is_wake(&ev) => return,    // ours
            Ok(Ok(_)) => continue,                   // someone else's
            Ok(Err(RecvError::Lagged(_))) => return, // may have missed ours
            Ok(Err(RecvError::Closed)) => {
                tokio::time::sleep_until(wake_at).await;
                return;
            }
        }
    }
}

/// Slowest re-read of a parked `human_approval` gate. The decision is
/// announced (`approve_run` → `Event::WorkflowRunUpdated` for the gate node)
/// and wakes the gate at once; this only covers a decision written by a path
/// that does not announce.
const APPROVAL_SAFETY_RECHECK: Duration = Duration::from_secs(30);

/// The approval gate `run_id` waits at (its notice is keyed on it).
pub(crate) fn approval_gate(run_id: &str) -> Option<String> {
    nodes::human_approval::waiting_gate(run_id).map(|(gate, _)| gate)
}

/// Whether `ev` announces a decision on `run_id`'s approval gate `node_id`:
/// `approve_run` emits a NON-waiting update for the gate node (the engine's
/// own pause announcement for it is a waiting one).
fn is_gate_decision(ev: &Event, run_id: &str, node_id: &str) -> bool {
    matches!(ev, Event::WorkflowRunUpdated {
        run_id: rid,
        node_id: Some(nid),
        waiting_approval: false,
        ..
    } if rid == run_id && nid == node_id)
}

/// Slowest re-read of an awaited `review_run` review. Status transitions are
/// announced (`Event::ReviewChanged`); this read also surfaces reviewer
/// sessions as they spawn, which is not announced.
const REVIEW_WAIT_SAFETY_RECHECK: Duration = Duration::from_secs(5);

/// Live-log persist coalescing for one running node (see
/// [`LOG_PERSIST_EVERY`]): the first line after a quiet spell is written at
/// once, a burst is written every [`LOG_PERSIST_LINES`] lines or on a trailing
/// flush [`LOG_PERSIST_EVERY`] after the previous log write.
#[derive(Debug, Default)]
struct LogPersist {
    /// Lines appended but not yet written.
    unpersisted: usize,
    /// When the last write for a LOG line happened.
    last: Option<Instant>,
    /// Trailing flush deadline while lines are buffered.
    flush_at: Option<Instant>,
}

impl LogPersist {
    /// A line was appended at `now`: `true` = write the run now.
    fn on_line(&mut self, now: Instant) -> bool {
        self.unpersisted += 1;
        let due = self.unpersisted >= LOG_PERSIST_LINES
            || self
                .last
                .is_none_or(|t| now.saturating_duration_since(t) >= LOG_PERSIST_EVERY);
        if due {
            self.wrote_log(now);
        } else if self.flush_at.is_none() {
            self.flush_at = self.last.map(|t| t + LOG_PERSIST_EVERY);
        }
        due
    }

    /// The trailing flush (or an `on_line` write) went out at `now`.
    fn wrote_log(&mut self, now: Instant) {
        self.last = Some(now);
        self.unpersisted = 0;
        self.flush_at = None;
    }

    /// Some other write of the run (session association, activity) carried
    /// the buffered lines too.
    fn carried(&mut self) {
        self.unpersisted = 0;
        self.flush_at = None;
    }
}

/// True in the offline E2E daemon (same test as `agent_session`'s short-circuit).
fn otto_e2e() -> bool {
    otto_core::e2e::isolated()
}

/// A changed node bigger than this (serialized) is dropped from the event; the
/// UI falls back to a rev-guarded refetch. Keeps broadcast frames bounded when a
/// step output is huge (long agent replies, big JSON products).
const NODE_EVENT_MAX_BYTES: usize = 32 * 1024;

/// Broadcast a `WorkflowRunUpdated` event (best-effort; log on failure).
///
/// `rev` is the run revision returned by the `update_run` that persisted this
/// change (0 when that write failed — clients then fall back to a refetch).
/// `node` rides the event so clients can merge the changed step in place
/// without refetching the whole run; `states` feeds the `nodes_done` /
/// `nodes_total` progress the "Running" sidebar shows (pass `&[]` when the
/// caller doesn't hold the run's states — clients keep their last counts).
#[allow(clippy::too_many_arguments)]
fn emit_run_updated(
    ctx: &ServerCtx,
    workspace_id: &Id,
    run_id: &Id,
    status: &str,
    node_id: Option<&str>,
    rev: i64,
    node: Option<&NodeRunState>,
    states: &[NodeRunState],
    waiting_approval: bool,
) {
    let run = (workspace_id, run_id, status, rev);
    emit_run_updated_with(ctx, run, node_id, node, states, waiting_approval, None);
}

/// [`emit_run_updated`] carrying the run's overview (the engine's publishes).
fn emit_run_updated_with(
    ctx: &ServerCtx,
    (workspace_id, run_id, status, rev): (&Id, &Id, &str, i64),
    node_id: Option<&str>,
    node: Option<&NodeRunState>,
    states: &[NodeRunState],
    waiting_approval: bool,
    overview: Option<&otto_core::workflows::RunOverview>,
) {
    // The node's SUMMARY (perf W5): what `/progress` serves for it — logs and
    // output stripped, `detail_version` set — so the run view applies it in
    // place instead of refetching, and the WS frame carries a few hundred
    // bytes, not up to 32 KiB of logs. Bounded by construction (error clipped,
    // activity capped); the size rule stays as a backstop. Served from the
    // projection the write that preceded this emit memoized (perf N3): no
    // second `to_value` + SHA-256, and the size comes with it.
    let node = node.and_then(|n| {
        let index = states
            .iter()
            .position(|s| std::ptr::eq(s, n))
            .or_else(|| states.iter().position(|s| s.node_id == n.node_id))?;
        otto_state::workflow_progress::memoized_node_summary(run_id, index, n)
            .ok()
            .filter(|(_, len)| *len <= NODE_EVENT_MAX_BYTES)
            .map(|(v, _)| v)
    });
    let ev = Event::WorkflowRunUpdated {
        workspace_id: workspace_id.clone(),
        run_id: run_id.clone(),
        status: status.to_string(),
        node_id: node_id.map(|s| s.to_string()),
        rev,
        node,
        nodes_done: states
            .iter()
            .filter(|n| matches!(n.status, NodeStatus::Success | NodeStatus::Skipped))
            .count() as u32,
        nodes_total: states.len() as u32,
        waiting_approval,
        overview: overview.map(|o| Box::new(o.clone())),
    };
    if ctx.events.send(ev).is_err() {
        tracing::debug!(%run_id, "no WS subscribers for WorkflowRunUpdated");
    }
}

// ---------------------------------------------------------------------------
// Live progress streaming (Slack/Telegram thread the run was triggered from)
// ---------------------------------------------------------------------------

/// One queued progress delivery: a text line, or a step's handoff file
/// attached beneath the step's "done" line (the user reads the summary in the
/// thread and opens the file for the full detail).
enum ProgressItem {
    Text(String),
    File {
        name: String,
        path: std::path::PathBuf,
        caption: String,
    },
    StatusUpdated,
    Post(String),
    Flush(tokio::sync::oneshot::Sender<()>),
}

/// Cap on an attached step file — a runaway reply shouldn't turn into a
/// multi-megabyte chat upload; the full file stays in the run's context dir.
const PROGRESS_FILE_CAP: usize = 1024 * 1024;

#[derive(Clone)]
struct ProgressSink {
    tx: Option<tokio::sync::mpsc::Sender<ProgressItem>>,
    latest_status: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    live: bool,
    target: Option<(Channel, String, Option<String>)>,
}

impl ProgressSink {
    fn disabled() -> Self {
        Self {
            tx: None,
            latest_status: std::sync::Arc::new(std::sync::Mutex::new(None)),
            live: false,
            target: None,
        }
    }
    fn send(&self, item: ProgressItem) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(item);
        }
    }
    fn post(&self, msg: impl Into<String>) {
        if !self.live {
            self.send(ProgressItem::Text(msg.into()));
        }
    }
    fn status(&self, text: String) {
        if self.live && self.tx.is_some() {
            let mut slot = self.latest_status.lock().unwrap_or_else(|e| e.into_inner());
            let notify = slot.is_none();
            *slot = Some(text);
            drop(slot);
            if notify {
                self.send(ProgressItem::StatusUpdated);
            }
        }
    }
    fn announce(&self, text: String) {
        if self.live {
            self.send(ProgressItem::Post(text));
        }
    }
    fn post_step_file_as(
        &self,
        files: &crate::workflow_context::RunContextFiles,
        base_name: &str,
        caption: String,
    ) {
        if self.live && crate::workflow_context::is_iteration_handoff(base_name) {
            return;
        }
        let Some(path) = self.tx.as_ref().and(files.step_md_path(base_name)) else {
            return;
        };
        let name = format!("{base_name}.md");
        self.send(ProgressItem::File {
            name,
            path,
            caption,
        });
    }
    fn enabled(&self) -> bool {
        self.tx.is_some()
    }
    fn targets(&self, channel: Channel, chat: &str, thread: Option<&str>) -> bool {
        let Some((ch, c, th)) = &self.target else {
            return false;
        };
        let norm_thread = thread.map(str::trim).filter(|s| !s.is_empty());
        *ch == channel && c == chat.trim() && th.as_deref() == norm_thread
    }
    /// Wait until every item queued ahead of this call has been processed by
    /// the pump (no-op when disabled, after the pump exits, or when the
    /// destination differs from the pump's own channel/chat/thread).
    /// Guarantees posted `per_step` lines, completed step uploads, and any
    /// already-sent live card precede a direct send; retains the 3 s live edit
    /// coalescer rather than forcing an unthrottled edit.
    async fn flush_for(&self, channel: Channel, chat: &str, thread: Option<&str>) {
        if !self.targets(channel, chat, thread) {
            return;
        }
        let Some(tx) = &self.tx else {
            return;
        };
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let _ = tokio::time::timeout(Duration::from_secs(10), async {
            if tx.send(ProgressItem::Flush(done_tx)).await.is_ok() {
                let _ = done_rx.await;
            }
        })
        .await;
    }
}

/// Spawn the progress pump: a single task that owns the receiver and the run's
/// [`ChatThread`](otto_workflows::chat_status::ChatThread), and posts each
/// queued item, in order (redacted, best-effort): lines and files as today in
/// `per_step`; in `live` the status card edited in place (at most one edit per
/// 3 s, with a trailing edit; its id stored in `chat_status_json`), captioned
/// files and new posts. Drop the sink to close the channel and end the pump.
fn spawn_progress_pump(
    ctx: ServerCtx,
    run_id: Id,
    target: ChatTarget,
    style: otto_workflows::chat_status::ChatUpdates,
) -> (ProgressSink, tokio::task::JoinHandle<()>) {
    let dest = (
        target.channel,
        target.chat.trim().to_string(),
        target
            .thread
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel::<ProgressItem>(64);
    let latest_status = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let pump_status = latest_status.clone();
    let redact = |s: &str| otto_core::redact::redact_text(s).value;
    let mut prelude = CHAT_PRELUDE
        .try_with(|slot| slot.borrow_mut().take())
        .ok()
        .flatten();
    let handle = tokio::spawn(async move {
        run::chat::drain(&mut prelude).await;
        let thread = match target.chat.trim().is_empty() {
            true => None,
            false => run::chat::thread(&ctx, &run_id, &target, style).await,
        };
        let Some(mut thread) = thread else {
            // Nothing to post to: drain so the task ends with the sink.
            while rx.recv().await.is_some() {}
            return;
        };
        loop {
            let item = match thread.flush_in() {
                Some(wait) => tokio::select! {
                    item = rx.recv() => item,
                    () = tokio::time::sleep(wait) => {
                        if thread.flush().await {
                            run::chat::persist(&ctx, &run_id, &thread).await;
                        }
                        continue;
                    }
                },
                None => rx.recv().await,
            };
            let Some(item) = item else { break };
            match item {
                ProgressItem::Text(msg) => thread.line(&redact(&msg)).await,
                ProgressItem::File {
                    name,
                    path,
                    caption,
                } => {
                    let Ok(text) =
                        otto_workflows::context::read_chat_file(&path, PROGRESS_FILE_CAP).await
                    else {
                        continue;
                    };
                    let (text, caption) = (redact(&text), redact(&caption));
                    thread.step_file(&name, text.as_bytes(), &caption).await;
                }
                ProgressItem::StatusUpdated => {}
                ProgressItem::Post(text) => {
                    if thread.post(&redact(&text)).await {
                        run::chat::persist(&ctx, &run_id, &thread).await;
                    }
                }
                ProgressItem::Flush(done) => {
                    let _ = done.send(());
                }
            }
            let text = pump_status.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(text) = text {
                if thread.status(redact(&text)).await {
                    run::chat::persist(&ctx, &run_id, &thread).await;
                }
            }
        }
        if thread.flush().await {
            run::chat::persist(&ctx, &run_id, &thread).await;
        }
    });
    let live = style == otto_workflows::chat_status::ChatUpdates::Live;
    (
        ProgressSink {
            tx: Some(tx),
            latest_status,
            live,
            target: Some(dest),
        },
        handle,
    )
}

/// Prepend each resolved skill (body + references) ahead of `base`, in the same
/// shape the review engine uses (`{skill}\n\n---\n\n{prompt}`). Lets any
/// agent-backed step run a specific skill/method "via prompt".
fn prepend_skills(ctx: &ServerCtx, params: &Value, base: &str) -> String {
    let names = node_skill_names(params);
    if names.is_empty() {
        return base.to_string();
    }
    let mut out = String::new();
    for name in &names {
        let txt = crate::modules::resolve_skill_inline(&ctx.context_library, name);
        if !txt.is_empty() {
            out.push_str(&txt);
            out.push_str("\n\n---\n\n");
        }
    }
    out.push_str(base);
    out
}

// (Cross-run node-result caching removed: the cache keyed only on
// (node, params, upstream JSON input), but agent nodes' REAL input includes the
// run's repos/worktrees and external state — a multi-repo run replayed a prior
// single-repo run's checkout/vault outputs verbatim ("Success (cached)", 0ms)
// and reviewed the wrong scope. Every node now executes in its own run;
// `workflow_node_cache` stays only as a dormant table (migrations are
// append-only).)

/// Global wall-clock budget for a whole run. A run can't execute forever: once
/// the cumulative time across all nodes exceeds this, the run is failed at the
/// next node boundary (a node already executing finishes first, bounded by the
/// per-turn agent timeout). 10h is a deliberate, generous backstop — long
/// multi-step agent pipelines (write tests → review → fix-until-passing → PR) can
/// legitimately run for hours; the operator stops a run manually if they want it
/// to end sooner. This only guarantees eventual termination, it does not curtail
/// real work.
const RUN_WALL_CLOCK_TIMEOUT: Duration = Duration::from_secs(10 * 60 * 60);

/// Cap on automatic restart-resumes per run: a run that keeps getting
/// interrupted (a crash-looping daemon, or a step that itself brings the
/// daemon down) must not re-execute forever — after this many resumes the
/// reconciler fails it for a human to look at.
pub const MAX_RESUME_ATTEMPTS: i64 = 2;

use otto_workflows::resume::{classify_resume, settle_interrupted_nodes, ResumeDecision};

/// Reconcile every run a previous daemon process left in flight: resume where
/// the workflow's `on_restart` policy and the interrupted step's kind allow,
/// fail otherwise. Replaces the old unconditional hard-fail (`Interrupted by a
/// daemon restart — re-run the workflow.`) — per-node progress was already
/// persisted after every step, so a restart no longer discards a run's work.
/// Returns `(resumed, failed_or_finished)`. Called once on daemon startup,
/// BEFORE [`resume_queued_runs`] (resumed rows go back to `pending` with node
/// progress, which the queue query ignores) and BEFORE
/// [`sweep_stale_run_worktrees`] (back-to-pending rows keep their worktrees).
pub async fn reconcile_interrupted_runs(ctx: &ServerCtx) -> (usize, usize) {
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    let rows = match repo.interrupted_run_headers().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("workflow recovery: listing interrupted runs: {e}");
            return (0, 0);
        }
    };
    let (mut resumed, mut settled) = (0, 0);
    for (id, scope_json) in rows {
        let Ok(mut run) = repo.get_run(&id).await else {
            continue;
        };
        match repo.goal_checkpoints(&run.id).await {
            Ok(checkpoints) => run.checkpoints = checkpoints,
            Err(error) => {
                tracing::warn!(run = %run.id, "cannot inspect loop checkpoints: {error}");
                // No evidence permits replay; the classifier rejects loops.
            }
        }
        let prior_scope: std::result::Result<Option<RunScope>, _> =
            scope_json.as_deref().map(serde_json::from_str).transpose();
        // Workflow-level gates first: policy, retry cap, orphaned definition.
        let loaded = match repo.definition_for_run(&run).await {
            Ok(wf) => match ctx.workspaces.get(&wf.workspace_id).await {
                Ok(ws) => Ok((wf, ws)),
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        let decision = match &loaded {
            Err(e) => ResumeDecision::Fail {
                nodes: run.nodes.clone(),
                error: format!("Interrupted by a daemon restart and cannot resume: {e}"),
            },
            Ok(_) if prior_scope.is_err() => ResumeDecision::Fail {
                nodes: run.nodes.clone(),
                error: "Interrupted by a daemon restart and the persisted execution scope could not be read.".into(),
            },
            Ok((wf, _)) if wf.on_restart == "fail" => ResumeDecision::Fail {
                nodes: run.nodes.clone(),
                error: "Interrupted by a daemon restart; resume is disabled for this workflow (on_restart = fail) — re-run it manually.".into(),
            },
            // A run parked at a human approval re-parks without side effects:
            // it never spends (or is failed for exhausting) the resume budget.
            Ok(_) if !run.waiting_approval && run.resume_attempts >= MAX_RESUME_ATTEMPTS => ResumeDecision::Fail {
                nodes: run.nodes.clone(),
                error: format!(
                    "Interrupted by a daemon restart; automatic resume exhausted after {MAX_RESUME_ATTEMPTS} attempts — use \"retry from this step\" or re-run."
                ),
            },
            Ok((wf, _)) => {
                let mut d = classify_resume(&wf.graph, &run, prior_scope.ok().flatten());
                // Done-file oracle: the interrupted agent step may have
                // actually FINISHED between the last progress write and the
                // crash — its handoff `.md` (written by the agent, cleared
                // before every attempt) is the positive proof. Adopt it as
                // the step's output instead of re-running the whole turn.
                if let ResumeDecision::Resume { scope, nodes } = &mut d {
                    apply_done_file_oracle(ctx, &run, &wf.graph, scope, nodes).await;
                }
                d
            }
        };
        match decision {
            ResumeDecision::Resume { scope, nodes } => {
                let scope_json = serde_json::to_string(&scope).unwrap_or_else(|_| "{}".into());
                match repo
                    .prepare_resume(&run.id, &nodes, &scope_json, !run.waiting_approval)
                    .await
                {
                    Ok(rev) => {
                        let Ok((wf, ws)) = loaded else {
                            tracing::warn!(
                                run = %run.id,
                                "workflow recovery: resume skipped because workflow was not loaded"
                            );
                            continue;
                        };
                        tracing::info!(
                            run = %run.id, workflow = %wf.name,
                            attempt = run.resume_attempts + 1,
                            start = scope.start_node.as_deref().unwrap_or("(whole graph)"),
                            "workflow recovery: resuming interrupted run"
                        );
                        emit_run_updated(
                            ctx,
                            &run.workspace_id,
                            &run.id,
                            "pending",
                            None,
                            rev,
                            None,
                            &nodes,
                            false,
                        );
                        spawn_run(
                            ctx.clone(),
                            ws,
                            wf,
                            run.id.clone(),
                            run.input.clone(),
                            scope,
                            Some(nodes),
                        );
                        resumed += 1;
                    }
                    Err(e) => {
                        tracing::warn!(run = %run.id, "workflow recovery: prepare resume failed: {e}");
                        let _ = repo
                            .update_run(
                                &run.id,
                                RunStatus::Error,
                                &settle_interrupted_nodes(run.nodes.clone()),
                                Some("Interrupted by a daemon restart; resume bookkeeping failed — re-run the workflow."),
                                true,
                            )
                            .await;
                        settled += 1;
                    }
                }
            }
            ResumeDecision::Fail { nodes, error } => {
                // A failed run must not keep a step `running` forever (the UI
                // timer counts up and the step can't be retried): the policy
                // gates above hand over the raw snapshot.
                let nodes = settle_interrupted_nodes(nodes);
                let rev = repo
                    .update_run(&run.id, RunStatus::Error, &nodes, Some(&error), true)
                    .await
                    .unwrap_or(0);
                emit_run_updated(
                    ctx,
                    &run.workspace_id,
                    &run.id,
                    "error",
                    None,
                    rev,
                    None,
                    &nodes,
                    false,
                );
                // Tell the chat thread that started it — its last message was
                // otherwise "▶ … started" forever.
                if let Ok((wf, _)) = &loaded {
                    spawn_recovery_delivery(
                        ctx,
                        wf,
                        &run.id,
                        &nodes,
                        RunStatus::Error,
                        &run.input,
                        None,
                    );
                }
                settled += 1;
            }
            ResumeDecision::Finish {
                status,
                nodes,
                error,
            } => {
                let attachment = match (&loaded, status) {
                    (Ok((wf, _)), RunStatus::Success) => {
                        run::finalize::recover_final_output(ctx, wf, &run.id, &nodes).await
                    }
                    _ => None,
                };
                let rev = repo
                    .update_run(&run.id, status, &nodes, error.as_deref(), true)
                    .await
                    .unwrap_or(0);
                emit_run_updated(
                    ctx,
                    &run.workspace_id,
                    &run.id,
                    status.as_str(),
                    None,
                    rev,
                    None,
                    &nodes,
                    false,
                );
                if let Ok((wf, _)) = &loaded {
                    spawn_recovery_delivery(
                        ctx, wf, &run.id, &nodes, status, &run.input, attachment,
                    );
                }
                settled += 1;
            }
        }
    }
    (resumed, settled)
}

/// Report a run settled by boot recovery back to its chat/webhook origin in
/// the BACKGROUND. Recovery runs before the listener serves; delivering inline
/// (a Keychain read + Slack/Telegram/webhook HTTP per run, serially) kept the
/// daemon and UI unreachable for as long as a post-reboot network flap or a
/// slow webhook lasted, multiplied by the interrupted runs (S3-06). Only the
/// DB writes stay on the boot path.
fn spawn_recovery_delivery(
    ctx: &ServerCtx,
    wf: &Workflow,
    run_id: &Id,
    nodes: &[NodeRunState],
    status: RunStatus,
    input: &Value,
    attachment: Option<Vec<u8>>,
) {
    let (ctx, wf, nodes, input) = (ctx.clone(), wf.clone(), nodes.to_vec(), input.clone());
    let run_id = run_id.clone();
    otto_core::supervise::spawn_boxed(async move {
        deliver_run_result(
            &ctx,
            &wf,
            &run_id,
            &nodes,
            status,
            &input,
            attachment.as_deref(),
        )
        .await;
    });
}

/// If the resume entry is an `agent_prompt` whose handoff `.md` exists in the
/// run's context dir and postdates the step's start, the step actually
/// finished — adopt it as Success (output = the handoff content) and set
/// `adopt_start` so the re-entry runs only its descendants. A single-step
/// (`only_node`) scope with a proven-done step leaves nothing to run — the
/// downstream Finish/adoption path handles that naturally since the node is
/// Success and the engine recomputes final status over adopted states.
async fn apply_done_file_oracle(
    ctx: &ServerCtx,
    run: &WorkflowRun,
    graph: &WorkflowGraph,
    scope: &mut RunScope,
    nodes: &mut [NodeRunState],
) {
    // Every step the restart caught (several run side by side, §11.3).
    let mut ids: Vec<String> = run
        .nodes
        .iter()
        .filter(|n| n.status == NodeStatus::Running)
        .map(|n| n.node_id.clone())
        .collect();
    if ids.is_empty() {
        ids.extend(scope.start_node.clone());
    }
    for id in ids {
        adopt_finished_step(ctx, run, graph, scope, nodes, &id).await;
    }
}

/// [`apply_done_file_oracle`] for one interrupted PTY agent step (a thread
/// step re-enters through its thread instead).
async fn adopt_finished_step(
    ctx: &ServerCtx,
    run: &WorkflowRun,
    graph: &WorkflowGraph,
    scope: &mut RunScope,
    nodes: &mut [NodeRunState],
    entry_id: &str,
) {
    let Some(node) = graph.nodes.iter().find(|n| n.id == entry_id) else {
        return;
    };
    if node.kind != "agent_prompt" {
        return;
    }
    let Some(state) = nodes.iter_mut().find(|n| n.node_id == entry_id) else {
        return;
    };
    if state.thread.as_ref().is_some_and(|t| t.runner == "threads") {
        return;
    }
    let Some(started_at) = state.started_at else {
        return;
    };
    let Some(base) = state.step_file.clone().or_else(|| {
        state.step_no.map(|step_no| {
            crate::workflow_context::step_base_name(
                step_no as usize,
                node_display_name(node),
                None,
                None,
            )
        })
    }) else {
        return;
    };
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    let receipt = repo
        .handoff_completed_at(&run.id, &state.node_id, &base)
        .await
        .ok()
        .flatten();
    let dir = ctx.data_dir.join("workflow-context").join(&run.id);
    let found = crate::offload::blocking(move || find_step_handoff(&dir, &base, started_at)).await;
    let Some((content, modified)) = found else {
        return;
    };
    let mut completed = receipt.is_some_and(|at| at >= modified);
    for sid in state.sessions.last().into_iter() {
        let Ok(s) = ctx.manager.get(sid).await else {
            continue;
        };
        let Some(psid) = s.provider_session_id.filter(|_| s.provider == "claude") else {
            continue;
        };
        let cwd = s.cwd;
        let scan = crate::offload::blocking(move || {
            let cwd = std::fs::canonicalize(&cwd)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(cwd);
            let path = otto_orchestrator::claude_pty::session_jsonl_path(&cwd, &psid);
            turn_oracle::ClaudeTail::new(path).poll()
        })
        .await;
        if let Some(scan) = scan {
            if scan
                .last_message_at
                .is_some_and(|at| at >= std::time::SystemTime::from(modified))
                && scan.pending.is_empty()
                && scan.tail_is_assistant_end_turn
                && scan.api_error.is_none()
            {
                completed = true;
            }
        }
    }
    if !completed {
        return;
    }
    state.status = NodeStatus::Success;
    state.error = None;
    state.output = Some(json!({ "reply": content }));
    state
        .logs
        .push("✓ adopted after daemon restart — the step's handoff file shows it finished".into());
    if !scope.continue_unfinished {
        scope.adopt_start = true;
    }
}

tokio::task_local! {
    /// The run-gate permit of the run executing on this task — set by
    /// [`spawn_run`] around [`run_workflow`]. A `human_approval` gate hands it
    /// back while it waits for a human ([`release_run_permit`]) and re-takes
    /// it after the decision ([`reacquire_run_permit`]): a run parked for
    /// approval (up to 24h) used to hold one of the 2 daemon-wide slots the
    /// whole time, queueing every other workflow behind it.
    /// Beside it, the gate it came from: a long-lane run re-takes from its own lane.
    static RUN_PERMIT: std::cell::RefCell<(&'static tokio::sync::Semaphore, Option<tokio::sync::SemaphorePermit<'static>>)>;
    static CHAT_PRELUDE: std::cell::RefCell<Option<tokio::task::JoinHandle<()>>>;
}

/// Give this task's run-gate permit back while the run is parked. Returns
/// whether a permit was released (false off a `spawn_run` task, or when it
/// was already released) — pass it to [`reacquire_run_permit`].
fn release_run_permit() -> bool {
    RUN_PERMIT
        .try_with(|cell| cell.borrow_mut().1.take())
        .ok()
        .flatten()
        .is_some()
}

/// Re-take the run-gate permit released by [`release_run_permit`] — FIFO
/// behind runs that queued meanwhile. No-op when nothing was released.
async fn reacquire_run_permit(released: bool) {
    if !released {
        return;
    }
    let Ok(gate) = RUN_PERMIT.try_with(|cell| cell.borrow().0) else {
        return;
    };
    if let Ok(permit) = gate.acquire().await {
        let _ = RUN_PERMIT.try_with(|cell| cell.borrow_mut().1 = Some(permit));
    }
}

/// Key of a chat `skip` marker in `ServerCtx::wf_skip_current`: ONE step of
/// one run, so a marker can only ever skip the step it was aimed at.
pub(crate) fn skip_marker_key(run_id: &str, node_id: &str) -> String {
    format!("{run_id}/{node_id}")
}

/// Consume the skip marker for `(run_id, node_id)`; true when one was set.
fn take_skip_marker(ctx: &ServerCtx, run_id: &str, node_id: &str) -> bool {
    ctx.wf_skip_current
        .lock()
        .map(|mut s| s.remove(&skip_marker_key(run_id, node_id)))
        .unwrap_or(false)
}

/// Drop every skip marker of a run at run end — an unconsumed marker must not
/// fire on a later retry of the same run id.
fn clear_skip_markers(ctx: &ServerCtx, run_id: &str) {
    let prefix = format!("{run_id}/");
    if let Ok(mut s) = ctx.wf_skip_current.lock() {
        s.retain(|k| !k.starts_with(&prefix));
    }
}

/// The daemon side of the `otto-workflows` seam: the pieces of the workflow
/// subsystem that already live there (event triggers) reach the server
/// through these handles only.
impl otto_workflows::WorkflowCtx for ServerCtx {
    fn clone_arc(&self) -> std::sync::Arc<dyn otto_workflows::WorkflowCtx> {
        std::sync::Arc::new(self.clone())
    }
    fn pool(&self) -> &otto_state::DbPool {
        &self.pool
    }
    fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
    fn events(&self) -> &tokio::sync::broadcast::Sender<Event> {
        &self.events
    }
    fn workspaces(&self) -> &otto_state::WorkspacesRepo {
        &self.workspaces
    }
    fn issues_store(&self) -> &otto_state::IssuesRepo {
        &self.issues_store
    }
    fn outbound(
        &self,
    ) -> &std::sync::Arc<dyn otto_channels::improve_notify::OutboundAdapterFactory> {
        &self.outbound
    }
    fn spawn_run(&self, ws: Workspace, wf: Workflow, run_id: Id, input: Value, scope: RunScope) {
        spawn_run(self.clone(), ws, wf, run_id, input, scope, None);
    }
    fn request_skip_current(&self, run_id: &str, node_id: &str) {
        if let Ok(mut s) = self.wf_skip_current.lock() {
            s.insert(skip_marker_key(run_id, node_id));
        }
    }
    fn check_run_location<'a>(
        &'a self,
        ws: &'a Workspace,
        input: &'a Value,
    ) -> otto_workflows::BoxFut<'a, std::result::Result<(), String>> {
        Box::pin(async move {
            ensure_run_location(self, ws, input)
                .await
                .map_err(|e| match e {
                    otto_core::Error::Invalid(m) => m,
                    other => other.to_string(),
                })
        })
    }
    fn origin_names<'a>(
        &'a self,
        input: &'a Value,
    ) -> otto_workflows::BoxFut<'a, otto_channels::slack_names::OriginNames> {
        Box::pin(crate::origin_names::for_input(self, input))
    }
}

#[cfg(test)]
use otto_workflows::run_queue::wait::park_until_permit_or_cancel;

const TRIGGER_EXPIRED: &str = "Maximum queue age exceeded before the first step";

async fn refuse_trigger_run(ctx: &ServerCtx, workspace: &Id, run_id: &Id, reason: &str) {
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    match repo.fail_pending_run(run_id, reason).await {
        Ok(Some(rev)) => {
            emit_run_updated(ctx, workspace, run_id, "error", None, rev, None, &[], false)
        }
        Ok(None) => {}
        Err(e) => tracing::warn!(%run_id, "could not refuse queued trigger run: {e}"),
    }
}

/// Spawn a workflow run through the daemon-wide concurrency gate. This is THE
/// way to launch [`run_workflow`] — every trigger path (manual run, retry,
/// webhook, schedule/event trigger, chat, scheduled task) goes through it so
/// at most [`max_parallel_runs`] runs execute at once and the rest wait FIFO.
///
/// The queue is PERSISTENT with no extra table: a queued run is exactly its
/// already-created `workflow_runs` row still in `pending` with no node
/// progress. If the daemon dies while runs wait, startup re-enqueues them via
/// [`resume_queued_runs`] in the same (creation) order. A run canceled while
/// queued is honored here — the permit is released without executing.
///
/// A SCOPED entry (`scope.start_node` set — a retry-a-step or a restart
/// resume) persists its scope on the row first, so a daemon death mid-retry
/// leaves enough on disk for [`reconcile_interrupted_runs`] to re-enter with
/// the same scope instead of failing the run.
pub fn spawn_run(
    ctx: ServerCtx,
    ws: Workspace,
    workflow: Workflow,
    run_id: Id,
    input: Value,
    scope: RunScope,
    prior_nodes: Option<Vec<NodeRunState>>,
) {
    // Registered BEFORE the task starts, so a retry request can never slip in
    // between "spawned" and "driver alive".
    let driver = DriverGuard::register(&run_id);
    otto_core::supervise::spawn_boxed(async move {
        let _driver = driver;
        {
            let scope_json = serde_json::to_string(&scope).unwrap_or_else(|_| "{}".into());
            if let Err(e) = WorkflowsRepo::new(ctx.pool.clone())
                .set_run_resume_scope(&run_id, Some(&scope_json))
                .await
            {
                tracing::error!(%run_id, "persisting run scope failed: {e}");
                let nodes = prior_nodes.as_deref().unwrap_or(&[]);
                let Ok(Some(rev)) = WorkflowsRepo::new(ctx.pool.clone())
                    .update_run_if(
                        &run_id,
                        &[RunStatus::Pending, RunStatus::Running],
                        RunStatus::Error,
                        nodes,
                        Some(&format!("cannot persist execution scope: {e}")),
                        true,
                    )
                    .await
                else {
                    return;
                };
                emit_run_updated(
                    &ctx,
                    &workflow.workspace_id,
                    &run_id,
                    "error",
                    None,
                    rev,
                    None,
                    nodes,
                    false,
                );
                return;
            }
        }
        let ws_id = workflow.workspace_id.clone();
        let wf_name = workflow.name.clone();
        let lane = otto_workflows::run_queue::lane_of(&workflow.graph);
        let _ = WorkflowsRepo::new(ctx.pool.clone())
            .set_run_lane(&run_id, lane)
            .await;
        let (gate, mut parked_at) = (otto_workflows::run_queue::gate_for(lane), None);
        // Drop large workflow/input/prior_nodes payloads before parking in the
        // queue; reload on admission so 1,000 queued tasks keep minimal RAM.
        // The absolute event/schedule deadline survives both queues and a
        // restart. Once a step ran, a retry or approval resume is not new work.
        let deadline = input
            .get("trigger_deadline")
            .and_then(Value::as_i64)
            .filter(|_| {
                prior_nodes.as_ref().is_none_or(Vec::is_empty) && scope.start_node.is_none()
            });
        let mut payload = Some((workflow, input, prior_nodes));
        let mut queued_notice = None;
        let permit = match gate.try_acquire() {
            Ok(p) => p,
            Err(_) => {
                parked_at = Some(Instant::now());
                tracing::info!(
                    %run_id, workflow = %wf_name,
                    "workflow run queued ({} already executing)", max_parallel_runs()
                );
                emit_run_updated(&ctx, &ws_id, &run_id, "pending", None, 0, None, &[], false);
                if let Some((wf, inp, _)) = payload.take() {
                    if resolve_chat_target(&wf, &inp).is_some() {
                        let (ctx, run_id) = (ctx.clone(), run_id.clone());
                        queued_notice = Some(otto_core::supervise::spawn_boxed(async move {
                            run::chat::queued_card(&ctx, &wf, &run_id, &inp, false).await;
                        }));
                    }
                }
                match otto_workflows::run_queue::wait::wait_for_slot(
                    gate, &ctx.pool, &run_id, deadline,
                )
                .await
                {
                    Err(_) => {
                        refuse_trigger_run(&ctx, &ws_id, &run_id, TRIGGER_EXPIRED).await;
                        run::chat::drain(&mut queued_notice).await;
                        return;
                    }
                    Ok(Some(p)) => p,
                    Ok(None) => {
                        run::chat::drain(&mut queued_notice).await;
                        let repo = WorkflowsRepo::new(ctx.pool.clone());
                        if let Ok(r) = repo.get_run(&run_id).await {
                            if let Ok(wf) = repo.definition_for_run(&r).await {
                                run::chat::queued_card(&ctx, &wf, &run_id, &r.input, true).await;
                            }
                        }
                        return;
                    }
                }
            }
        };
        let pinned_repo = WorkflowsRepo::new(ctx.pool.clone());
        let admitted = async {
            if let Some((wf, _, _)) = &payload {
                match pinned_repo.pending_run_version(&run_id).await? {
                    Some(Some(pinned)) if pinned == wf.version => return Ok(payload.take()),
                    None => return Ok(None),
                    _ => {}
                }
            }
            let run = pinned_repo.get_run(&run_id).await?;
            if run.status != RunStatus::Pending {
                return Ok(None);
            }
            let definition = pinned_repo.definition_for_run(&run).await?;
            let (input, prior) = match payload.take() {
                Some((_, input, prior)) => (input, prior),
                None => (run.input, (!run.nodes.is_empty()).then_some(run.nodes)),
            };
            Ok::<_, otto_core::Error>(Some((definition, input, prior)))
        }
        .await;
        let (workflow, input, prior_nodes) = match admitted {
            Ok(Some(payload)) => payload,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(%run_id, "queued workflow run unavailable — failing it: {e}");
                if let Ok(Some(rev)) = pinned_repo
                    .fail_pending_run(&run_id, &format!("could not start the queued run: {e}"))
                    .await
                {
                    emit_run_updated(&ctx, &ws_id, &run_id, "error", None, rev, None, &[], false);
                }
                return;
            }
        };
        if otto_workflows::triggers::check_review_access(&ctx.pool, &workflow, &run_id, &input)
            .await
            .is_err()
        {
            refuse_trigger_run(
                &ctx,
                &ws_id,
                &run_id,
                "Review target or permissions are no longer available",
            )
            .await;
            run::chat::drain(&mut queued_notice).await;
            return;
        }
        if deadline.is_some_and(|until| chrono::Utc::now().timestamp() >= until) {
            refuse_trigger_run(&ctx, &ws_id, &run_id, TRIGGER_EXPIRED).await;
            run::chat::drain(&mut queued_notice).await;
            return;
        }
        let prelude = parked_at
            .filter(|_| resolve_chat_target(&workflow, &input).is_some())
            .map(|at| {
                let (ctx, workflow, run_id, input) =
                    (ctx.clone(), workflow.clone(), run_id.clone(), input.clone());
                otto_core::supervise::spawn_boxed(async move {
                    run::chat::drain(&mut queued_notice).await;
                    let style = run::chat::style(&workflow, &input);
                    otto_workflows::run_queue::announce_dequeued(
                        &ctx,
                        &workflow,
                        &run_id,
                        &input,
                        Some(at.elapsed()),
                        style,
                    )
                    .await;
                })
            });
        // The task-local permit can be released while waiting on a person.
        CHAT_PRELUDE
            .scope(
                std::cell::RefCell::new(prelude),
                RUN_PERMIT.scope(
                    std::cell::RefCell::new((gate, Some(permit))),
                    otto_core::heap(move || {
                        run_workflow(ctx, ws, workflow, run_id, input, scope, prior_nodes)
                    }),
                ),
            )
            .await;
    });
}

/// Run ids with a live driver task (count per id: a stale driver and its
/// successor may briefly overlap). A cancel flips the row at once but the
/// driver notices only at its next poll — mid retry-backoff that used to be a
/// minute — so "Retry" on a just-canceled run started a second driver next to
/// the first: two agents in one worktree, both writing the run's nodes.
fn live_drivers() -> &'static std::sync::Mutex<HashMap<Id, usize>> {
    static LIVE: std::sync::OnceLock<std::sync::Mutex<HashMap<Id, usize>>> =
        std::sync::OnceLock::new();
    LIVE.get_or_init(Default::default)
}

/// Whether a driver task for `run_id` is still running (see [`live_drivers`]).
pub fn driver_alive(run_id: &Id) -> bool {
    live_drivers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(run_id)
        .is_some_and(|n| *n > 0)
}

/// A run's TERMINAL CAS write, retried briefly: a transient failure (a busy
/// or locked DB) used to be logged and ignored — the row stayed
/// `pending`/`running` with no driver, and one-at-a-time admission refused
/// every later trigger of the workflow until a restart (S3-07). A write that
/// still fails is left to [`sweep_orphaned_runs`] once this driver exits.
async fn write_terminal(
    repo: &WorkflowsRepo,
    run_id: &Id,
    expected: &[RunStatus],
    status: RunStatus,
    nodes: &[NodeRunState],
    error: Option<&str>,
) -> otto_core::Result<Option<i64>> {
    write_status_retrying(repo, run_id, expected, status, nodes, error, true).await
}

/// [`write_terminal`]'s retry loop, shared with the run's START write
/// (Pending→Running): one transient failure there left the row `pending`
/// while the run executed — the UI showed it queued throughout, and every
/// `human_approval` gate answered 409 (approvals need `running`) until its
/// 24 h timeout failed the run.
async fn write_status_retrying(
    repo: &WorkflowsRepo,
    run_id: &Id,
    expected: &[RunStatus],
    status: RunStatus,
    nodes: &[NodeRunState],
    error: Option<&str>,
    terminal: bool,
) -> otto_core::Result<Option<i64>> {
    let mut attempt = 0u64;
    loop {
        match repo
            .update_run_if(run_id, expected, status, nodes, error, terminal)
            .await
        {
            Ok(r) => return Ok(r),
            Err(e) if attempt < 3 => {
                attempt += 1;
                tracing::warn!(%run_id, attempt, "workflow status write failed, retrying: {e}");
                tokio::time::sleep(Duration::from_millis(250 * attempt)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// How often [`start_orphan_run_sweep`] looks for driverless live runs.
const ORPHAN_SWEEP: Duration = Duration::from_secs(60);

/// Runs errored as orphaned since boot (metric; also logged per sweep).
pub static ORPHANED_RUNS_SWEPT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Start the runtime orphan-run sweep (post-listen): a `pending`/`running`
/// row with no live driver — even a queued run holds one, see [`spawn_run`]
/// — can never finish, and blocks its workflow's triggers (S3-07).
pub fn start_orphan_run_sweep(ctx: &ServerCtx) {
    let ctx = ctx.clone();
    otto_core::supervise::spawn_boxed(async move {
        let mut suspects = HashSet::new();
        loop {
            tokio::time::sleep(ORPHAN_SWEEP).await;
            suspects = sweep_orphaned_runs(&ctx, &suspects).await;
        }
    });
}

/// One sweep pass. A live row must be driverless on TWO consecutive passes
/// before it is errored, so a row created an instant before its
/// [`spawn_run`] is never mistaken for an orphan. Returns this pass's
/// suspects (driverless, first sighting).
pub(crate) async fn sweep_orphaned_runs(ctx: &ServerCtx, prev: &HashSet<Id>) -> HashSet<Id> {
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    let Ok(ids) = repo.list_active_run_ids_global().await else {
        return prev.clone();
    };
    let mut suspects = HashSet::new();
    for id in ids {
        if driver_alive(&id) {
            continue;
        }
        if !prev.contains(&id) {
            suspects.insert(id);
            continue;
        }
        let Ok(run) = repo.get_run(&id).await else {
            continue;
        };
        let nodes = settle_interrupted_nodes(run.nodes.clone());
        if let Ok(Some(rev)) = repo
            .update_run_if(
                &id,
                &[RunStatus::Pending, RunStatus::Running],
                RunStatus::Error,
                &nodes,
                Some("The run lost its engine driver and can't finish — re-run the workflow."),
                true,
            )
            .await
        {
            let total = ORPHANED_RUNS_SWEPT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            tracing::warn!(run = %id, orphaned_total = total, "workflow orphan sweep: errored a driverless run");
            emit_run_updated(
                ctx,
                &run.workspace_id,
                &id,
                "error",
                None,
                rev,
                None,
                &nodes,
                false,
            );
            // The same cleanup a cancel gets (S3-305): a panicked driver left
            // its agents running, its chat/webhook origin on "▶ started" and
            // its worktrees provisioned.
            kill_run_sessions(ctx, &nodes).await;
            if let Ok(wf) = repo.get(&run.workflow_id).await {
                spawn_recovery_delivery(
                    ctx,
                    &wf,
                    &run.id,
                    &nodes,
                    RunStatus::Error,
                    &run.input,
                    None,
                );
            }
            clear_skip_markers(ctx, &id);
            reap_run_worktrees(ctx, &id).await;
        }
    }
    suspects
}

/// Holds a run's [`live_drivers`] entry for the life of its driver task —
/// released on drop, including when the task panics or is aborted.
struct DriverGuard(Id);

impl DriverGuard {
    fn register(run_id: &Id) -> Self {
        *live_drivers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(run_id.clone())
            .or_insert(0) += 1;
        Self(run_id.clone())
    }
}

impl Drop for DriverGuard {
    fn drop(&mut self) {
        let mut live = live_drivers().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = live.get_mut(&self.0) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                live.remove(&self.0);
            }
        }
    }
}

/// Re-enqueue runs that were QUEUED (fresh `pending`) when the previous daemon
/// process died, oldest first — the persistent half of the run queue. Called
/// once on daemon startup, after [`reconcile_interrupted_runs`] has resumed or
/// settled every run with node progress. Returns how many runs were re-enqueued.
pub async fn resume_queued_runs(ctx: &ServerCtx) -> usize {
    use futures_util::StreamExt as _;
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    let ids = match repo.queued_run_ids().await {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!("workflow queue resume: listing queued runs: {e}");
            return 0;
        }
    };
    // Fetch a bounded set in parallel, but launch in the original FIFO order.
    let loaded = futures_util::stream::iter(ids)
        .map(|id| {
            let repo = &repo;
            async move {
                let result = async {
                    let run = repo.get_run(&id).await?;
                    let workflow = repo.definition_for_run(&run).await?;
                    let (workspace, scope) = tokio::try_join!(
                        ctx.workspaces.get(&workflow.workspace_id),
                        repo.run_scope(&id),
                    )?;
                    Ok::<_, otto_core::Error>((run, workflow, workspace, scope))
                }
                .await;
                (id, result)
            }
        })
        .buffered(8);
    tokio::pin!(loaded);
    let mut resumed = 0;
    while let Some((id, result)) = loaded.next().await {
        match result {
            Ok((run, workflow, workspace, scope)) => {
                spawn_run(ctx.clone(), workspace, workflow, id, run.input, scope, None);
                resumed += 1;
            }
            Err(e) => {
                let _ = repo
                    .fail_pending_run(&id, &format!("queued run can no longer start: {e}"))
                    .await;
            }
        }
    }
    resumed
}

// The node-kind catalog (`node_catalog`, `is_known_kind`, output schemas) lives in
// `otto_workflows::catalog`; re-exported above so `workflow_engine::node_catalog` keeps working.

/// Run a workflow to completion in the current task, persisting progress to the
/// `workflow_runs` row after every node. Spawn this on a background task.
///
/// Emits `Event::WorkflowRunUpdated` on the shared event bus at every node
/// transition and at run completion; the UI subscribes to these events and
/// replaces its 700ms poll loop with a WS-driven refresh (a capped poll is kept
/// as a fallback). Every node executes — there is no cross-run node cache
/// (see the "Cross-run node-result caching removed" note in this file).
#[allow(clippy::too_many_arguments)]
pub async fn run_workflow(
    ctx: ServerCtx,
    ws: Workspace,
    workflow: Workflow,
    run_id: Id,
    input: Value,
    scope: RunScope,
    // Retry-a-step re-entry (`POST /workflow-runs/{id}/retry-node`) and the
    // restart reconciler: the run's persisted node states. Out-of-scope nodes
    // ADOPT them — status, output, sessions — so the run keeps its history
    // (siblings stay Success/Skipped instead of flipping to "outside run
    // scope") and the final status still accounts for other nodes' failures.
    // `None` for every normal run.
    prior_nodes: Option<Vec<NodeRunState>>,
) {
    let budget = RUN_WALL_CLOCK_TIMEOUT;
    otto_core::heap(move || {
        run_workflow_with_budget(ctx, ws, workflow, run_id, input, scope, prior_nodes, budget)
    })
    .await;
}

/// The run driver: admission (graph, scope, identity, input, repo isolation,
/// context files — `run/admission.rs`), adoption of a retry's prior states,
/// the Pending→Running CAS, then the scheduler (`run::schedule::drive`,
/// nodes side by side in run order) and finally `run::finalize::finish`. The run's mutable bookkeeping is one
/// `RunState` (`run/state.rs`).
#[allow(clippy::too_many_arguments)]
async fn run_workflow_with_budget(
    ctx: ServerCtx,
    ws: Workspace,
    workflow: Workflow,
    run_id: Id,
    input: Value,
    scope: RunScope,
    prior_nodes: Option<Vec<NodeRunState>>,
    active_budget: Duration,
) {
    let mut workflow = workflow;
    let at = workflow.updated_at.to_rfc3339();
    migrate_db_writes(&ctx, &mut workflow.graph, Some(&at)).await;
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    let Some(run::admission::Admitted {
        order,
        run_set,
        continue_unfinished,
        mut rs,
        user,
        input,
        files,
        env,
    }) = otto_core::heap(|| {
        run::admission::admit(
            &ctx,
            &ws,
            &workflow,
            &run_id,
            input,
            scope,
            prior_nodes.as_deref(),
            &repo,
            active_budget,
        )
    })
    .await
    else {
        return;
    };
    rs.adopt_prior(
        prior_nodes.as_deref(),
        run_set.as_ref(),
        continue_unfinished,
    );
    rs.reconstruct_branches(&order, &workflow.graph, &files, &input);

    if !run::admission::mark_running(&ctx, &repo, &workflow, &run_id, &mut rs).await {
        return;
    }
    let (progress, progress_pump) =
        run::admission::open_progress(&ctx, &run_id, &workflow, &input, order.len(), rs.canceled);

    // The budget covers this execution, excluding parked approvals.
    let cx = run::schedule::RunCx {
        ctx: &ctx,
        ws: &ws,
        workflow: &workflow,
        run_id: &run_id,
        repo: &repo,
        user: &user,
        env: &env,
        input: &input,
        files: &files,
        progress: &progress,
        run_set: run_set.as_ref(),
        prior_nodes: prior_nodes.as_deref(),
        continue_unfinished,
    };
    otto_core::heap(|| run::schedule::drive(cx, &mut rs, &order)).await;
    let (states, canceled, timed_out) = (rs.states, rs.canceled, rs.timed_out);
    otto_core::heap(move || {
        run::finalize::finish(
            ctx,
            repo,
            workflow,
            run_id,
            states,
            input,
            files,
            progress,
            progress_pump,
            canceled,
            timed_out,
        )
    })
    .await;
}

async fn backoff_canceled(repo: &WorkflowsRepo, run_id: &Id, total: Duration) -> bool {
    otto_workflows::checkpoint::sleep_or_canceled(repo, run_id, total, None).await
}

/// The canceled finalize of [`run_workflow`]: cancel the run's reviews, kill
/// every session it spawned, mark unfinished steps skipped, write the
/// `canceled` terminal state (CAS — it never overwrites a run that settled
/// otherwise), report back and reap the worktrees. Shared by the in-loop
/// cancel, a cancel that landed during startup, and one that landed after the
/// last node boundary (the success/error CAS lost).
async fn stop_run_reviews(
    ctx: &ServerCtx,
    repo: &WorkflowsRepo,
    workspace_id: &Id,
    run_id: &Id,
    states: &[NodeRunState],
) {
    let mut ids: HashSet<Id> = states
        .iter()
        .flat_map(|s| s.review_ids.iter().cloned())
        .collect();
    if let Ok(reviews) = repo.checkpoint_review_ids(run_id).await {
        ids.extend(reviews);
    }
    for id in ids {
        if let Ok(review) = ctx.reviews_store.get_review(&id).await {
            crate::modules::cancel_running_review(ctx, &review, workspace_id).await;
        }
    }
}

async fn finalize_canceled_run(
    ctx: &ServerCtx,
    repo: &WorkflowsRepo,
    workflow: &Workflow,
    run_id: &Id,
    states: &mut [NodeRunState],
    input: &Value,
    pump: &mut Option<tokio::task::JoinHandle<()>>,
) {
    kill_run_sessions(ctx, states).await;
    stop_run_reviews(ctx, repo, &workflow.workspace_id, run_id, states).await;
    // A Pause that landed after the driver's own hold check holds the run.
    if run::hold::settle_held(ctx, repo, workflow, run_id, states, input, pump).await {
        return;
    }
    step_thread::retain_run(ctx, states, false).await;
    for s in states.iter_mut() {
        if matches!(s.status, NodeStatus::Pending | NodeStatus::Running) {
            s.status = NodeStatus::Skipped;
        }
    }
    // CAS on `canceled` ONLY — every caller got here because the row says
    // canceled. Accepting pending/running too let a stale driver overwrite a
    // RETRY the user started meanwhile (its fresh `pending` row got this
    // driver's old node states and a canceled status: the retry died silently).
    let rev = match write_terminal(
        repo,
        run_id,
        &[RunStatus::Canceled],
        RunStatus::Canceled,
        states,
        Some("canceled"),
    )
    .await
    {
        Ok(Some(rev)) => rev,
        Ok(None) => {
            tracing::info!(%run_id, "canceled run was re-opened by a retry — leaving it to the new driver");
            return;
        }
        Err(e) => {
            tracing::warn!(%run_id, "workflow cancel finalize write failed: {e}");
            0
        }
    };
    let ov = run::finalize::store_overview(repo, workflow, run_id, rev).await;
    let at = (&workflow.workspace_id, run_id, "canceled", rev);
    emit_run_updated_with(ctx, at, None, None, states, false, ov.as_ref());
    release_run_permit();
    run::chat::drain(pump).await;
    deliver_run_result(
        ctx,
        workflow,
        run_id,
        states,
        RunStatus::Canceled,
        input,
        None,
    )
    .await;
    clear_skip_markers(ctx, run_id);
    reap_run_worktrees(ctx, run_id).await;
}

/// Stop every agent session a run spawned — a cancel (or an orphaned run)
/// must halt the live agents (each is a real claude/codex PTY that would
/// otherwise keep working and burning tokens), not just flip the run row.
/// Includes agent steps AND review reviewers/summarizer (their ids are
/// harvested into `sessions`). Best-effort: a failure on one session is
/// logged and never blocks the rest.
async fn kill_run_sessions(ctx: &ServerCtx, states: &[NodeRunState]) {
    let session_ids: Vec<Id> = states
        .iter()
        .flat_map(|s| s.sessions.iter().cloned())
        .collect();
    for sid in session_ids {
        if let Err(e) = ctx.manager.kill_session(&sid).await {
            tracing::warn!("workflow: failed to kill run session {sid}: {e}");
        }
    }
}

/// Deliver a finished run's result to wherever it was triggered from: the chat
/// channel + thread that started it (Slack/Telegram — the main path), and/or a
/// `result_webhook`/`callback_url` in the run input. A brief status message is
/// posted with an attachment: `final-output.md` (the run's actual deliverable)
/// when `final_output` is `Some`, else the generated `summary.md`. Manual UI
/// runs (no origin) no-op. Best-effort; redacted before it leaves the machine.
async fn deliver_run_result(
    ctx: &ServerCtx,
    workflow: &Workflow,
    run_id: &Id,
    states: &[NodeRunState],
    status: RunStatus,
    input: &Value,
    final_output: Option<&[u8]>,
) {
    let obj = match input.as_object() {
        Some(o) => o,
        None => return,
    };
    // Target = the incoming-hook origin (channel/chat/thread the trigger came
    // from), unless explicitly overridden with `result_chat` (+ optional
    // `result_channel`/`result_thread`) — e.g. to post results to a #releases
    // channel, or to give a manual UI run a destination.
    let str_at = |k: &str| obj.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    // Token comes from the workflow's OWN workspace integration (see
    // `result_workspace`).
    let result_ws: String = result_workspace(workflow, str_at("origin_workspace_id"));
    let (channel, chat, thread) = match str_at("result_chat") {
        Some(c) => (
            str_at("result_channel").or_else(|| str_at("channel")),
            Some(c),
            str_at("result_thread"),
        ),
        None => (str_at("channel"), str_at("chat"), str_at("thread")),
    };
    let webhook = str_at("result_webhook").or_else(|| str_at("callback_url"));

    let has_chat = matches!(channel, Some("slack") | Some("telegram")) && chat.is_some();
    if !has_chat && webhook.is_none() {
        return; // no origin to report back to (e.g. a manual UI run)
    }

    let (mut brief, full) = build_run_summary(workflow, states, status);
    // Live style (§9.2): the final post says what was delivered, in words.
    if run::chat::style(workflow, input) == otto_workflows::chat_status::ChatUpdates::Live {
        let repo = WorkflowsRepo::new(ctx.pool.clone());
        if let Ok(mut run) = repo.get_run(run_id).await {
            if run.overview.is_none()
                && otto_workflows::goal_progress::has_goal_checks(&workflow.graph)
            {
                run.checkpoints = repo.goal_checkpoints(run_id).await.unwrap_or_default();
            }
            let ov = run.overview.take().unwrap_or_else(|| {
                otto_workflows::overview::run_overview(
                    &run,
                    &workflow.graph,
                    None,
                    None,
                    run.finished_at.unwrap_or_else(chrono::Utc::now),
                )
            });
            let view = run::chat::view(workflow);
            brief = otto_workflows::chat_status::render_final(
                &view,
                &ov,
                states,
                &workflow.graph,
                None,
            );
        }
    }
    let brief = otto_core::redact::redact_text(&brief).value;
    // The attachment: the run's actual deliverable when it produced one (the
    // last content-bearing step's handoff, copied to final-output.md), else
    // the per-step summary.md this function always generates. Same redaction
    // either way — this leaves the machine over chat/webhook.
    let (attach_name, bytes): (&str, Vec<u8>) = match final_output {
        Some(raw) => (
            "final-output.md",
            otto_core::redact::redact_text(&String::from_utf8_lossy(raw))
                .value
                .into_bytes(),
        ),
        None => (
            "summary.md",
            otto_core::redact::redact_text(&full).value.into_bytes(),
        ),
    };

    let mut failures = Vec::new();
    // --- chat (Slack / Telegram) ---
    if let (Some(ch), Some(chat)) = (channel, chat) {
        let chan = match ch {
            "slack" => Some(Channel::Slack),
            "telegram" => Some(Channel::Telegram),
            _ => None,
        };
        if let Some(chan) = chan {
            match otto_state::IntegrationsRepo::new(ctx.pool.clone())
                .get(&result_ws, chan)
                .await
            {
                Ok(Some(integ)) => {
                    let adapter = ctx.outbound.adapter(&integ).await;
                    let sent = match &adapter {
                        Some(a) if !chat.trim().is_empty() => {
                            a.send_formatted(chat, thread, &brief).await.is_ok()
                        }
                        _ => false,
                    };
                    if let (true, Some(adapter)) = (sent, adapter) {
                        if let Err(e) = adapter.upload(chat, thread, attach_name, &bytes).await {
                            failures.push("chat attachment");
                            tracing::warn!(%run_id, "workflow result: summary upload failed: {e}");
                        }
                    } else {
                        failures.push("chat message");
                    }
                }
                _ => failures.push("chat integration"),
            }
        }
    }

    // --- webhook (SSRF-guarded, reuses the scheduled-task delivery path) ---
    if let Some(url) = webhook {
        if let Err(e) =
            crate::scheduled_tasks_engine::deliver_webhook(url, &brief, attach_name, &bytes).await
        {
            failures.push("result webhook");
            tracing::warn!(%run_id, "workflow result: webhook delivery failed: {e}");
        }
    }
    if !failures.is_empty() {
        run::chat::notice_delivery_failure(ctx, workflow, run_id, &failures).await;
    }
}

/// Run-level execution environment shared by every node of one run: identity,
/// ambient cwd, the ambient PR/review base (`None` ⇒ resolve the repo's
/// default branch at the point of use — never a fabricated `"main"`), and the
/// per-run context files (instruction, `repos.json` registry, step files).
/// The registry on `files` — not node-input threading, which loses keys hop
/// by hop — is the source of truth for which repos/branches the run operates
/// on.
pub(crate) struct RunEnv {
    budget: budget::ActiveBudget,
    pub run_id: Id,
    /// The workflow's name — stamped into each agent session's title + meta so a
    /// session is attributable to its specific run (two concurrent runs of the
    /// same workflow otherwise spawn indistinguishable "Workflow: X" sessions).
    pub wf_name: String,
    pub run_cwd: String,
    pub run_base: Option<String>,
    pub files: std::sync::Arc<crate::workflow_context::RunContextFiles>,
    /// The workspace's effective default agent provider (per-workspace default →
    /// global default → "claude"), resolved once at run start. Agent-running
    /// nodes fall back to THIS when their `provider` param is empty — so a node
    /// left on "default" honors the user's configured default, not a bare
    /// hardcoded "claude".
    pub default_provider: String,
    /// The run's own input (what the trigger emitted / `POST /run` seeded),
    /// verbatim. Node inputs lose keys hop by hop (`assemble_input`), so a
    /// run-level override such as `review_mode` is read from HERE by the
    /// `review_run` arm, wherever that node sits in the graph.
    pub run_input: Value,
}

/// Where a node execution sits in the run's step-file numbering: the 1-based
/// executed-step number, plus the loop iteration / inner-step index for
/// `step{N}-{name}-iter{X}.md` naming inside `loop` nodes.
#[derive(Clone, Copy)]
pub(crate) struct StepScope {
    pub step_no: usize,
    pub iter: Option<u64>,
    pub inner_idx: Option<usize>,
}

/// Execute one node by kind. Returns `(output, logs)`.
///
/// `env.run_id` is used by stateful nodes (e.g. `human_approval`) to write
/// back to their own run row to record a pause / resume decision.
#[allow(clippy::too_many_arguments)]
async fn execute_node(
    ctx: &ServerCtx,
    ws: &Workspace,
    user: &User,
    node: &WorkflowNode,
    input: Value,
    env: &RunEnv,
    scope: &StepScope,
    session_tx: &tokio::sync::mpsc::UnboundedSender<AgentAssociation>,
    // Live per-node log lines: streamed to the run detail AS THE NODE RUNS (the
    // loop node uses this so the user sees iteration/sub-step progress instead of a
    // frozen "loop started"). Harvested next to `session_tx` in `run_workflow`.
    log_tx: &tokio::sync::mpsc::UnboundedSender<String>,
    // Live sub-agent / phase snapshot of a running agent step (R1.4). Harvested
    // next to `log_tx` in `run_workflow` and cleared when the node finishes.
    activity_tx: &tokio::sync::mpsc::UnboundedSender<NodeActivity>,
    progress: &ProgressSink,
) -> Result<(Value, Vec<String>)> {
    // The per-kind dispatch (and the few-line kinds) live in
    // `workflow_engine/nodes/mod.rs`; every kind takes the whole call.
    let call = nodes::NodeCall {
        ctx,
        ws,
        user,
        node,
        input,
        env,
        scope,
        session_tx,
        log_tx,
        activity_tx,
        progress,
    };
    nodes::dispatch(call).await
}

/// Completion protocol appended to EVERY agent-backed workflow step prompt.
/// R1.3: sub-agents are now ALLOWED (they are the mechanism R2 relies on) — the
/// turn oracle waits for every one of them to report back, so the rules tell the
/// agent how to finish rather than forbidding delegation. See design §1.1.
const WF_STEP_RULES: &str = "\n\n[workflow step — completion protocol]\n\
    You are one automated workflow step. You MAY delegate to sub-agents or background tasks.\n\
    - The step is finished only when EVERY sub-agent / background task you launched has reported back and you have folded its result into your work.\n\
    - Write your handoff file LAST — after all results are in. Never write it while anything you launched is still running.\n\
    - Do not end with \"waiting for …\": if you are waiting, keep waiting (the harness will wake you when a task finishes).\n\
    - Stop every background process you started (dev servers, watchers) before you finish.\n";

/// Stop each inner attempt before the checkpoint driver can retry it. Forward
/// associations immediately so run cancellation can still own every child.
#[allow(clippy::too_many_arguments)]
async fn execute_inner_attempt(
    ctx: &ServerCtx,
    ws: &Workspace,
    user: &User,
    node: &WorkflowNode,
    input: Value,
    env: &RunEnv,
    scope: &StepScope,
    session_tx: &tokio::sync::mpsc::UnboundedSender<AgentAssociation>,
    log_tx: &tokio::sync::mpsc::UnboundedSender<String>,
    activity_tx: &tokio::sync::mpsc::UnboundedSender<NodeActivity>,
    progress: &ProgressSink,
    active_deadline: impl std::future::Future<Output = ()>,
) -> Result<(Value, Vec<String>)> {
    if env.budget.expired() {
        return Err(otto_core::Error::Upstream(
            "workflow active time budget exhausted".into(),
        ));
    }
    run_owned_inner_attempt(
        ctx,
        ws,
        node,
        env,
        session_tx,
        log_tx,
        |local_tx| async move {
            tokio::select! {
                biased;
                () = active_deadline => Err(otto_core::Error::Invalid(otto_workflows::checkpoint::ACTIVE_LIMIT.into())),
                result = execute_node(
                ctx,
                ws,
                user,
                node,
                input,
                env,
                scope,
                &local_tx,
                log_tx,
                activity_tx,
                progress,
                ) => result,
            }
        },
    )
    .await
}

/// Own every child association until this attempt has settled and cleanup is
/// complete. The action receives the forwarding channel before it can spawn.
async fn run_owned_inner_attempt<F, Fut>(
    ctx: &ServerCtx,
    ws: &Workspace,
    node: &WorkflowNode,
    env: &RunEnv,
    session_tx: &tokio::sync::mpsc::UnboundedSender<AgentAssociation>,
    log_tx: &tokio::sync::mpsc::UnboundedSender<String>,
    action: F,
) -> Result<(Value, Vec<String>)>
where
    F: FnOnce(tokio::sync::mpsc::UnboundedSender<AgentAssociation>) -> Fut,
    Fut: std::future::Future<Output = Result<(Value, Vec<String>)>>,
{
    let (local_tx, mut local_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut sessions = Vec::new();
    let mut reviews = Vec::new();
    let result = {
        let mut forward = |association: AgentAssociation| {
            match &association {
                AgentAssociation::Session(id) => sessions.push(id.clone()),
                AgentAssociation::Review(id) => reviews.push(id.clone()),
                AgentAssociation::Step(_) => {}
                AgentAssociation::Children(..) => {}
            }
            let _ = session_tx.send(association);
        };
        let future = Box::pin(action(local_tx));
        let result = crate::workflow_node_driver::drive(future, async |mut done| {
        loop {
            tokio::select! {
                biased;
                Some(association) = local_rx.recv() => forward(association),
                result = &mut done => break result.unwrap_or_else(|_| Err(otto_core::Error::Internal("inner workflow driver closed".into()))),
            }
        }
    }).await;
        while let Ok(association) = local_rx.try_recv() {
            forward(association);
        }
        result
    };
    if result.is_err() {
        for review_id in reviews {
            if let Ok(review) = ctx.reviews_store.get_review(&review_id).await {
                crate::modules::cancel_running_review(ctx, &review, &ws.id).await;
            }
        }
    }
    let mut cleanup = Vec::new();
    if result.is_err() || stop_step_sessions_wanted(&node.kind, &node.params) {
        for id in sessions {
            stop_step_session(ctx, &id, &env.run_id, &mut cleanup).await;
        }
    }
    for line in &cleanup {
        let _ = log_tx.send(line.clone());
    }
    result.map(|(output, mut logs)| {
        logs.extend(cleanup);
        (output, logs)
    })
}

fn review_coverage_complete(
    review: &otto_core::domain::Review,
    allow_summary_fallback: bool,
) -> bool {
    otto_review::engine::review_run_complete(
        &review.agents,
        review.summary_fallback.unwrap_or(false) && !allow_summary_fallback,
    )
}

// Retry classification + backoff live in `otto_workflows::retry` (imported above).

/// R5.1: whether the engine stops the sessions a SUCCESSFUL step spawned.
/// `review_run`'s sessions belong to the review engine (it tears them down
/// itself), and `params.keep_session: true` opts a step out so an operator can
/// keep poking at the agent afterwards.
fn stop_step_sessions_wanted(kind: &str, params: &Value) -> bool {
    kind != "review_run"
        && !params
            .get("keep_session")
            .and_then(Value::as_bool)
            .unwrap_or(false)
}

/// Suspend a resumable provider's session, kill the rest. Suspending leaves the
/// row `Reconnectable`, so "Open session" on a finished step still resumes the
/// transcript; killing is the only option for a provider that cannot resume.
fn stop_action(supports_resume: bool) -> &'static str {
    if supports_resume {
        "suspend"
    } else {
        "kill"
    }
}

/// Stop ONE session a successful step spawned (R5.1). Best-effort and never an
/// error: a session the manager has no row for — the E2E stub's synthetic id, or
/// one the idle sweep already archived — is skipped silently, and a
/// suspend/kill failure is a `⚠` log line on the step.
async fn stop_step_session(ctx: &ServerCtx, sid: &Id, run_id: &Id, logs: &mut Vec<String>) {
    let s = match ctx.manager.get(sid).await {
        Ok(s) => s,
        Err(otto_core::Error::NotFound(_)) => return,
        Err(e) => {
            logs.push(format!("⚠ could not stop session {sid}: {e}"));
            return;
        }
    };
    // Only OUR run's workflow sessions — never an interactive one that happens
    // to be listed on the node.
    if s.meta.get("source").and_then(Value::as_str) != Some("workflow")
        || s.meta.get("run_id").and_then(Value::as_str) != Some(run_id.as_str())
    {
        return;
    }
    // Already parked (by the idle sweep, or a step that outlived it): suspending
    // again succeeds and writes a SECOND "Suspended" row into the user's session
    // history. Same skip as `review_session::stop_review_sessions`.
    if matches!(
        s.status,
        otto_core::domain::SessionStatus::Exited | otto_core::domain::SessionStatus::Reconnectable
    ) {
        return;
    }
    let action = stop_action(ctx.manager.providers().supports_resume(&s.provider));
    let res = if action == "suspend" {
        ctx.manager.suspend(sid).await
    } else {
        ctx.manager.kill_session(sid).await
    };
    if let Err(e) = res {
        logs.push(format!("⚠ could not stop session {sid}: {e}"));
    }
}

pub(crate) use otto_workflows::review_plan::resolve_review_mode_source;

/// Resolve the user a run acts as. Falls back to a synthetic user for system /
/// trigger-initiated runs whose `created_by` isn't a real account.
async fn resolve_run_user(ctx: &ServerCtx, created_by: &Id) -> User {
    otto_state::UsersRepo::new(ctx.pool.clone())
        .get(created_by)
        .await
        .unwrap_or_else(|_| User {
            id: created_by.clone(),
            username: "workflow".into(),
            display_name: "Workflow".into(),
            is_root: false,
            disabled: false,
            created_at: chrono::Utc::now(),
        })
}

/// One agent turn of a step on the run's latched step runner (DR-019): a
/// structured runtime thread (`step_thread`, the default) or a PTY session
/// (`step_pty`, frozen). Returns `(reply, thread or session id)`.
#[allow(clippy::too_many_arguments)]
async fn run_node_agent(
    ctx: &ServerCtx,
    ws: &Workspace,
    user: &User,
    node: &WorkflowNode,
    wf_name: &str,
    run_id: &Id,
    provider: &str,
    // Optional model alias (e.g. "opus"/"haiku"). Empty/None = provider default.
    model: Option<&str>,
    prompt: &str,
    cwd: &str,
    // The step's handoff `.md` (named by the preamble) as a completion MARKER;
    // `None` for steps whose reply must come from the transcript.
    done_file: Option<std::path::PathBuf>,
    session_tx: &tokio::sync::mpsc::UnboundedSender<AgentAssociation>,
    log_tx: &tokio::sync::mpsc::UnboundedSender<String>,
    activity_tx: &tokio::sync::mpsc::UnboundedSender<NodeActivity>,
) -> Result<(String, Id)> {
    // Each actual prompt (including checkers and retries) qualifies at
    // launch. Cached replies do not consume a reservation.
    crate::budget::unattended::admit(ctx).await?;
    if step_thread::runner_for(ctx, run_id, provider).await == "pty" {
        let task = crate::budget::admit_spend(&ctx.pool, &ctx.usage, &ws.id, provider).await?;
        if task.is_some() {
            let reason = "Task budget paused. Choose a structured agent with per-step usage.";
            crate::budget::runner::pause_task(&ctx.pool, run_id, &node.id, reason).await?;
            return Err(otto_core::Error::Invalid(reason.into()));
        }
        return otto_core::heap(|| {
            step_pty::run(
                ctx,
                ws,
                user,
                node,
                wf_name,
                run_id,
                provider,
                model,
                prompt,
                cwd,
                done_file,
                session_tx,
                log_tx,
                activity_tx,
            )
        })
        .await;
    }
    otto_core::heap(|| {
        step_thread::run(
            ctx,
            ws,
            user,
            node,
            wf_name,
            run_id,
            provider,
            model,
            prompt,
            cwd,
            done_file,
            session_tx,
            log_tx,
            activity_tx,
        )
    })
    .await
}

/// Resolve the repo_id a repo-needing step (`review_run`, `git_pr`) should use:
/// an explicit `repo_id` (step params → run input) wins; otherwise derive it from
/// the step's `worktree_path`, the run's `working_directory`, or `run_cwd`.
/// See design §B — this is what makes such steps resilient instead of failing
/// with a bare "missing repo_id".
///
/// An explicit `repo_id` must be a repo registered in Otto (S3-302) — in any
/// workspace, so one workflow can review a repo another workspace registered.
async fn resolve_step_repo_id(
    ctx: &ServerCtx,
    ws: &Workspace,
    p: &Value,
    input: &Value,
    run_cwd: &str,
) -> otto_core::Result<Option<String>> {
    let explicit = p
        .get("repo_id")
        .and_then(Value::as_str)
        .or_else(|| input.get("repo_id").and_then(Value::as_str))
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty());
    if let Some(id) = explicit {
        ensure_repo_registered(ctx, &id).await?;
        return Ok(Some(id));
    }
    let hint = p
        .get("worktree_path")
        .and_then(Value::as_str)
        .or_else(|| input.get("working_directory").and_then(Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| run_cwd.to_string());
    Ok(resolve_repo_id_for_path(ctx, &ws.id, &hint).await)
}

/// `repo_id` names a repo registered in Otto (any workspace) — else
/// `Invalid`. S3-302.
pub(crate) async fn ensure_repo_registered(
    ctx: &ServerCtx,
    repo_id: &str,
) -> otto_core::Result<()> {
    match ctx.git_store.get_repo(&repo_id.to_string()).await {
        Ok(_) => Ok(()),
        Err(_) => Err(otto_core::Error::Invalid(format!(
            "repo '{repo_id}' is not a registered repo"
        ))),
    }
}

/// S3-302: where a run may work. Its `working_directory` (comma-separated
/// paths), `repos` declarations (repo, worktree path, `repo_id`) and an
/// explicit `repo_id` must all name a repo registered in Otto — in ANY
/// workspace, so a shared workflow (e.g. a PR reviewer) can work on a repo
/// another workspace registered — or a linked worktree of one, or the
/// workflow's workspace root, and paths inside them. Arbitrary unregistered
/// folders stay refused. Checked where a run starts from caller input (the
/// manual-run route, chat); the error names the offending value.
///
/// Chat, webhook, and event starts use this strict form. A root user's manual
/// run passes [`ensure_run_location_as`] with the host-folder exception.
pub(crate) async fn ensure_run_location(
    ctx: &ServerCtx,
    ws: &Workspace,
    input: &Value,
) -> otto_core::Result<()> {
    ensure_run_location_as(ctx, ws, input, false).await
}

/// [`ensure_run_location`], plus an existing absolute host folder when
/// `allow_existing_host_folder` is set. Only the manual route sets that, and
/// only for a person's credential whose user row has `is_root`. The workflow
/// owner does not count: an external trigger stays on [`ensure_run_location`].
pub(crate) async fn ensure_run_location_as(
    ctx: &ServerCtx,
    ws: &Workspace,
    input: &Value,
    allow_existing_host_folder: bool,
) -> otto_core::Result<()> {
    let repos = ctx.git_store.list_all_repos().await?;
    let pairs: Vec<(String, String)> = repos
        .iter()
        .map(|r| (r.id.clone(), r.path.clone()))
        .collect();
    let text = |k: &str, v: &Value| {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    if let Some(rid) = text("repo_id", input) {
        ensure_repo_registered(ctx, &rid).await?;
    }
    if let Some(wd) = text("working_directory", input) {
        for path in wd.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            ensure_path_in_workspace(&ws.root_path, &pairs, path, allow_existing_host_folder)
                .await?;
        }
    }
    let registered_repos: std::collections::HashSet<&str> = repos
        .iter()
        .flat_map(|r| [r.id.as_str(), r.name.as_str()])
        .collect();
    for e in crate::workflow_context::parse_repo_entries(input.get("repos").unwrap_or(&Value::Null))
    {
        let registered = registered_repos.contains(e.repo.as_str());
        if !registered {
            // A path names a folder; anything else (`org/name` included) is a
            // repo name or id, and an unknown one says so — not "must be an
            // absolute path".
            if looks_like_path(&e.repo) {
                ensure_path_in_workspace(
                    &ws.root_path,
                    &pairs,
                    &e.repo,
                    allow_existing_host_folder,
                )
                .await?;
            } else {
                return Err(otto_core::Error::Invalid(format!(
                    "repo '{}' is not a registered repo — name a registered repo by its \
                     name or id, or give its absolute path",
                    e.repo
                )));
            }
        }
        if let Some(rid) = &e.repo_id {
            ensure_repo_registered(ctx, rid).await?;
        }
        if e.kind == "worktree" {
            ensure_path_in_workspace(&ws.root_path, &pairs, &e.name, allow_existing_host_folder)
                .await?;
        }
        if let Some(wt) = &e.worktree {
            ensure_path_in_workspace(&ws.root_path, &pairs, wt, allow_existing_host_folder).await?;
        }
    }
    Ok(())
}

/// Cut a dedicated linked worktree from each entry's `base` branch when the entry
/// would otherwise run in the repo's MAIN checkout (the user's live working copy),
/// and repoint the entry at it (`otto_workflows::run_worktrees::provision`).
/// Returns `(primary, isolation_failures)`: the first provisioned worktree (the
/// run's new working directory) and the entries that WOULD run in the user's
/// own checkout — the caller fails the run with those messages.
async fn provision_wf_worktrees(
    ctx: &ServerCtx,
    run_id: &Id,
    entries: &mut [crate::workflow_context::RepoEntry],
    synced: &HashMap<String, otto_git::branch_sync::SyncReport>,
    retry: &otto_workflows::review_retry::Snapshots,
) -> (Option<String>, Vec<String>) {
    let _lease = otto_workflows::run_worktrees::WORKTREE_LOCKS
        .lock(run_id)
        .await;
    let mut bases = HashMap::new();
    let mut primary: Option<String> = None;
    let mut failures: Vec<String> = Vec::new();
    for e in entries.iter_mut().filter(|e| e.error.is_none()) {
        let Some(id) = e.repo_id.as_ref() else {
            continue;
        };
        let Ok(repo) = ctx.git_store.get_repo(id).await else {
            if retry.contains_key(id) {
                failures.push(format!("Cannot restore {id} for review"));
            }
            continue;
        };
        let result = otto_workflows::run_worktrees::provision_entry(
            &ctx.data_dir,
            run_id,
            &repo,
            synced.get(id),
            retry.get(id),
            &mut bases,
            e,
        )
        .await;
        match result {
            Ok(Some(wt)) => {
                primary.get_or_insert(wt);
            }
            Ok(None) => {}
            Err(msg) => failures.push(msg),
        }
    }
    (primary, failures)
}

/// Reap the worktrees a run provisioned (`otto_workflows::run_worktrees::reap`).
/// Without this, every scheduled/chat run left a permanent linked worktree +
/// branch in the user's real repository (24/day for an hourly workflow).
///
/// Reopen policy: while a step session whose cwd is one of these worktrees can
/// still be reopened, the worktrees stay ([`run_worktrees_in_use`]) — "Open
/// session" on a finished step resumes the agent IN its worktree. Deferred
/// runs are reaped by the next sweep once their sessions are gone (or the
/// reopen TTL has passed).
async fn reap_run_worktrees(ctx: &ServerCtx, run_id: &str) {
    let _lease = otto_workflows::run_worktrees::WORKTREE_LOCKS
        .lock(run_id)
        .await;
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    if !matches!(repo.active_or_held_run_ids_in(&[run_id.into()]).await, Ok(ids) if ids.is_empty())
    {
        return;
    }
    let dir = ctx.data_dir.join("workflow-runs").join(run_id);
    let Some(worktrees) = otto_workflows::run_worktrees::list_dirs(&dir).await else {
        otto_workflows::run_refs::release_pr_heads(&ctx.data_dir, run_id).await;
        return; // nothing provisioned
    };
    if run_worktrees_in_use(ctx, run_id, &dir).await {
        tracing::debug!(
            "wf reap: keeping {} — a step session there can still be reopened",
            dir.display()
        );
        return;
    }
    otto_workflows::run_worktrees::reap(&ctx.data_dir, run_id, &dir, worktrees).await;
}

/// Startup sweep: reap worktree leftovers of every run directory whose run is
/// no longer pending/running (crashed daemon, pre-reap versions). Called once
/// from ottod startup after [`reconcile_interrupted_runs`] — runs it chose to
/// resume are `pending` again by then, so their worktrees survive.
pub async fn sweep_stale_run_worktrees(ctx: &ServerCtx) {
    // One sweep at a time: it also runs at every run end (deferred reaps), and
    // two sweeps committing/removing the same worktree would race.
    static SWEEP: OnceLock<tokio::sync::Mutex<Option<Instant>>> = OnceLock::new();
    let Ok(mut last) = SWEEP.get_or_init(Default::default).try_lock() else {
        return;
    };
    if last.is_some_and(|at| at.elapsed() < Duration::from_secs(60)) {
        return;
    }
    let dirs = otto_workflows::run_worktrees::list_dirs(&ctx.data_dir.join("workflow-runs"))
        .await
        .unwrap_or_default();
    let run_ids: Vec<String> = dirs
        .iter()
        .filter_map(|d| d.file_name().map(|n| n.to_string_lossy().to_string()))
        .collect();
    let active_ids = match WorkflowsRepo::new(ctx.pool.clone())
        .active_or_held_run_ids_in(&run_ids)
        .await
    {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!("wf reap: could not identify protected runs: {e}");
            return;
        }
    };
    *last = Some(Instant::now());
    for run_id in run_ids {
        if !active_ids.contains(&run_id) {
            reap_run_worktrees(ctx, &run_id).await;
        }
    }
}

/// How long a FINISHED run's worktrees outlive it while one of its step
/// sessions is still reopenable (suspended). A LIVE session — a
/// `keep_session: true` step, or one still at its prompt — holds them for as
/// long as it lives.
const RUN_WORKTREE_REOPEN_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether any step session of `run_id` still works in (or can be reopened
/// in) the run's worktree dir `dir`: a live session always holds it, a
/// suspended (`reconnectable`) one within [`RUN_WORKTREE_REOPEN_TTL`] of the
/// run's end. Sessions elsewhere (review fleets, interactive ones) never hold.
async fn run_worktrees_in_use(ctx: &ServerCtx, run_id: &str, dir: &std::path::Path) -> bool {
    use otto_core::domain::SessionStatus;
    let (finished_at, sessions) = match WorkflowsRepo::new(ctx.pool.clone())
        .run_session_refs(run_id)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return false,
        Err(e) => {
            tracing::warn!(%run_id, "wf reap: could not check session references: {e}");
            return true;
        }
    };
    let ttl = chrono::Duration::from_std(RUN_WORKTREE_REOPEN_TTL)
        .unwrap_or_else(|_| chrono::Duration::hours(24));
    let reopen_window = finished_at.is_none_or(|f| chrono::Utc::now() - f < ttl);
    for sid in &sessions {
        let s = match ctx.manager.get(sid).await {
            Ok(s) => s,
            Err(otto_core::Error::NotFound(_)) => continue,
            Err(_) => return true,
        };
        if !std::path::Path::new(&s.cwd).starts_with(dir) {
            continue;
        }
        match s.status {
            SessionStatus::Exited => {}
            SessionStatus::Reconnectable => {
                if reopen_window {
                    return true;
                }
            }
            SessionStatus::Running | SessionStatus::Working | SessionStatus::Idle => return true,
        }
    }
    false
}

/// Resolve declared repo entries against registered repos + live git state:
/// fill `repo_id`/`worktree`/`base`, or set a per-entry `error` (kept visible
/// in `repos.json`; the run proceeds with the valid entries). A `branch`
/// entry resolves to the checkout that HAS that branch checked out — falling
/// back to the repo's registered path only when that path is actually on the
/// branch, because silently reviewing/PRing whatever else is checked out
/// would target the wrong branch. A missing `source` resolves to the
/// checkout's DETECTED default branch, never a fabricated "main".
async fn resolve_repo_entries(
    ctx: &ServerCtx,
    workspace_id: &Id,
    mut entries: Vec<crate::workflow_context::RepoEntry>,
    // The run's Base branch: the base fallback for a declaration lacking `source`,
    // ahead of the repo's detected default. (R14)
    run_base: Option<&str>,
) -> Vec<crate::workflow_context::RepoEntry> {
    for e in entries.iter_mut() {
        // Identify the repo: id → name → path (a linked-worktree path maps to
        // its origin repo through resolve_repo_id_for_path).
        let mut rid: Option<String> = None;
        let mut root: Option<String> = None;
        // The origin repo's display name — filled from whichever registered repo
        // we resolve to, so `repos.json` names the repo even for a worktree-only run.
        let mut repo_name: Option<String> = None;
        // Any registered repo (S3-302). A declared NAME prefers the
        // workflow's own workspace, then the first registered repo of that name.
        let by_id = ctx.git_store.get_repo(&e.repo).await.ok();
        if let Some(r) = by_id {
            rid = Some(r.id.clone());
            repo_name = Some(r.name.clone());
            root = Some(r.path);
        } else if let Ok(repos) = ctx.git_store.list_all_repos().await {
            let named = || repos.iter().filter(|r| r.name == e.repo);
            if let Some(r) = named()
                .find(|r| &r.workspace_id == workspace_id)
                .or_else(|| named().next())
                .cloned()
            {
                rid = Some(r.id);
                repo_name = Some(r.name.clone());
                root = Some(r.path);
            }
        }
        if rid.is_none() {
            let hint = if e.kind == "worktree" {
                expand_tilde(&e.name)
            } else {
                expand_tilde(&e.repo)
            };
            // A worktree path resolves back to its ORIGIN repo (never treated as a
            // standalone repo) — origin identity, incl. its git account, is what
            // git-aware steps must use.
            if let Some(id) = resolve_repo_id_for_path(ctx, workspace_id, &hint).await {
                if let Ok(r) = ctx.git_store.get_repo(&id).await {
                    repo_name = Some(r.name.clone());
                    root = Some(r.path);
                }
                rid = Some(id);
            }
        }
        let Some(rid_v) = rid else {
            e.error = Some(format!("no registered repo matches '{}'", e.repo));
            continue;
        };
        e.repo_id = Some(rid_v);
        e.repo_name = repo_name;
        let root = root.unwrap_or_else(|| expand_tilde(&e.repo));
        match e.kind.as_str() {
            "worktree" => {
                let wt = expand_tilde(&e.name);
                if !std::path::Path::new(&wt).is_dir() {
                    e.error = Some(format!("worktree path does not exist: {wt}"));
                    continue;
                }
                e.worktree = Some(wt);
            }
            "branch" => {
                let git = otto_git::LocalGit::new(&root);
                match git.worktree_for_branch(&e.name).await {
                    Some(wt) => e.worktree = Some(wt),
                    None => match git.current_branch().await {
                        Ok(cur) if cur == e.name => e.worktree = Some(root.clone()),
                        _ => {
                            e.error = Some(format!(
                                "branch '{}' is not checked out anywhere in {}",
                                e.name, e.repo
                            ));
                            continue;
                        }
                    },
                }
            }
            other => {
                e.error = Some(format!(
                    "unknown repos entry type '{other}' (want branch|worktree)"
                ));
                continue;
            }
        }
        if e.base.is_none() {
            e.base = e.source.clone();
        }
        if e.base.is_none() {
            // The run's Base branch pins a declaration that didn't name a source,
            // before we fall back to the repo's detected default. (R14)
            e.base = run_base.map(str::to_string);
        }
        if e.base.is_none() {
            if let Some(wt) = &e.worktree {
                e.base = otto_git::LocalGit::new(wt).default_branch().await;
            }
        }
    }
    entries
}

/// Best-effort: find the registered repo whose checkout contains `path`, so a
/// workflow given only a working directory still drives review/PR steps.
///
/// Order: (1) `path` canonically matches a registered repo (exact, or nested
/// under it — deepest wins); (2) `path` is a `git worktree` checkout whose origin
/// repo is registered; (3) `path` is in no git work tree and the workspace has
/// exactly one repo. `None` when
/// nothing plausible matches.
async fn resolve_repo_id_for_path(
    ctx: &ServerCtx,
    workspace_id: &Id,
    path: &str,
) -> Option<String> {
    // Match by PATH against ALL registered repos, in any workspace (S3-302:
    // a run may work on any registered repo). Matching globally matters:
    // otherwise a path nested under a repo registered in the run's workspace
    // (e.g. the home dir) would win over the exact repo registered elsewhere
    // and silently target the wrong repo. `match_repo_path` picks the
    // deepest/exact match, so ~/proj/app → the app repo, not a parent-dir repo.
    let expanded = expand_tilde(path);
    let all = ctx.git_store.list_all_repos().await.ok()?;
    let pairs: Vec<(String, String)> = all.iter().map(|r| (r.id.clone(), r.path.clone())).collect();
    if let Some(id) = match_repo_path(&expanded, &pairs) {
        return Some(id);
    }
    let main = git_main_worktree(&expanded).await;
    if let Some(id) = main.as_deref().and_then(|m| match_repo_path(m, &pairs)) {
        return Some(id);
    }
    // Last resort: the workspace's only repo, for a path in no repository (G-437).
    match ctx.git_store.list_repos(workspace_id).await {
        Ok(repos) if main.is_none() && repos.len() == 1 => Some(repos[0].id.clone()),
        _ => None,
    }
}

/// The version id a `product_*` step with `persist: true` saved. A failed
/// save used to be dropped silently: the step succeeded without its
/// `version_id`, and nothing said the result was never stored.
fn persisted_version(
    saved: otto_core::Result<otto_state::ProductStoryVersion>,
) -> otto_core::Result<String> {
    saved.map(|v| v.id).map_err(|e| {
        otto_core::Error::Internal(format!(
            "the step finished but saving its result as a product version failed: {e}"
        ))
    })
}

/// The log line of a step skipped because an upstream step failed — the
/// marker a single-step retry looks for to re-run what its target blocked.
pub(crate) const SKIPPED_UPSTREAM: &str = "skipped (upstream did not succeed)";

#[cfg(test)]
mod event_wait_tests {
    use super::{is_gate_decision, wake_on_event, Event};
    use std::time::Duration;

    fn update(run: &str, node: Option<&str>, waiting: bool) -> Event {
        Event::WorkflowRunUpdated {
            workspace_id: "ws".into(),
            run_id: run.into(),
            status: "running".into(),
            node_id: node.map(Into::into),
            rev: 1,
            node: None,
            nodes_done: 0,
            nodes_total: 0,
            waiting_approval: waiting,
            overview: None,
        }
    }

    /// Only `approve_run`'s non-waiting update for THIS gate wakes it — not
    /// the engine's own pause announcement, another node, or another run.
    #[test]
    fn a_gate_wakes_only_on_its_own_decision() {
        assert!(is_gate_decision(
            &update("r", Some("gate"), false),
            "r",
            "gate"
        ));
        assert!(!is_gate_decision(
            &update("r", Some("gate"), true),
            "r",
            "gate"
        ));
        assert!(!is_gate_decision(
            &update("r", Some("other"), false),
            "r",
            "gate"
        ));
        assert!(!is_gate_decision(
            &update("r2", Some("gate"), false),
            "r",
            "gate"
        ));
        assert!(!is_gate_decision(&update("r", None, false), "r", "gate"));
    }

    /// A buffered decision (sent right after subscribing, before the wait
    /// starts) wakes at once; otherwise the wait lasts until the safety tick.
    #[tokio::test]
    async fn wake_on_event_returns_on_a_buffered_match_or_the_deadline() {
        let (tx, mut rx) = tokio::sync::broadcast::channel(8);
        tx.send(update("r", Some("other"), false)).unwrap();
        tx.send(update("r", Some("gate"), false)).unwrap();
        let far = tokio::time::Instant::now() + Duration::from_secs(30);
        tokio::time::timeout(
            Duration::from_secs(2),
            wake_on_event(&mut rx, |ev| is_gate_decision(ev, "r", "gate"), far),
        )
        .await
        .expect("woke on the buffered decision");
        let soon = tokio::time::Instant::now() + Duration::from_millis(50);
        let started = tokio::time::Instant::now();
        wake_on_event(&mut rx, |ev| is_gate_decision(ev, "r", "gate"), soon).await;
        assert!(started.elapsed() >= Duration::from_millis(45));
    }
}

#[cfg(test)]
mod progress_flush_tests {
    use super::*;

    /// PERF-2: flushing for a different channel, chat, or thread must return
    /// immediately without waiting behind an unrelated stalled progress pump;
    /// flushing for the pump's own destination must wait for the Flush barrier.
    #[tokio::test]
    async fn flush_for_skips_unrelated_destinations_and_waits_for_matching_one() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let sink = ProgressSink {
            tx: Some(tx),
            live: false,
            target: Some((Channel::Slack, "C1".into(), Some("T1".into()))),
            latest_status: std::sync::Arc::new(std::sync::Mutex::new(None)),
        };
        // Different channel, different chat, different thread: none enqueue a Flush.
        for (ch, chat, thread) in [
            (Channel::Telegram, "TG1", None),
            (Channel::Slack, "C2", Some("T1")),
            (Channel::Slack, "C1", None),
            (Channel::Slack, "C1", Some("T2")),
        ] {
            tokio::time::timeout(Duration::from_millis(100), sink.flush_for(ch, chat, thread))
                .await
                .expect("unrelated destination must not block behind the pump");
            assert!(
                rx.try_recv().is_err(),
                "no Flush barrier queued for {ch:?}/{chat}/{thread:?}"
            );
        }
        // Matching destination (modulo surrounding whitespace) waits until the pump signals done.
        let sink_clone = sink.clone();
        let waiter = tokio::spawn(async move {
            sink_clone
                .flush_for(Channel::Slack, " C1 ", Some(" T1 "))
                .await;
        });
        let item = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("Flush barrier enqueued")
            .expect("channel open");
        assert!(
            !waiter.is_finished(),
            "must wait until pump acknowledges Flush"
        );
        match item {
            ProgressItem::Flush(done) => {
                let _ = done.send(());
            }
            _ => panic!("expected ProgressItem::Flush"),
        }
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("waiter woke after ack")
            .unwrap();
    }
}

#[cfg(test)]
#[path = "../tests/unit/workflow_queue_cancel.rs"]
mod queue_cancel_tests;

#[cfg(test)]
#[path = "../tests/unit/workflow_canvas_persist.rs"]
mod canvas_rel_tests;

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // isolated fixtures use sync fs / process / secret store
#[path = "../tests/unit/workflow_engine.rs"]
mod tests;

#[cfg(test)]
#[path = "../tests/unit/workflow_branch_sync_tests.rs"]
mod branch_sync_tests;

#[cfg(test)]
#[path = "../tests/unit/workflow_product_publish_tests.rs"]
mod product_publish_tests;

#[path = "workflow_product_publish.rs"]
mod product_publication;

#[cfg(test)]
#[path = "../tests/unit/workflow_recovery_tests.rs"]
mod recovery_tests;

#[path = "workflow_budget.rs"]
mod budget;

#[path = "workflow_api_request.rs"]
mod api_request;

mod nodes;
pub(crate) use nodes::db_query::legacy_writes as migrate_db_writes;

mod run;
mod step_pty;
mod step_thread;
#[cfg(test)]
use otto_agent_run::phase_feed::{e2e_subagents, phase_text, PhaseFeed};
#[cfg(test)]
use otto_core::workflows::SubagentActivity;
#[cfg(test)]
use otto_workflows::run_refs::fetchable_branch_name;
#[cfg(test)]
use otto_workflows::run_refs::resolve_wf_base;
#[cfg(test)]
use run::identity::acting_user_id;
use run::identity::run_identity;
use run::refs::sync_run_branches;
pub(crate) use step_thread::fill_thread_available;
