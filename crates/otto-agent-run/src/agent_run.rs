//! Shared agent-session run mechanics used by BOTH the product analysis runner
//! (`product_run`) and the PR-review runner (`review_session`).
//!
//! Each module still owns its own *spawn + prompt-injection* (product has extra
//! codex re-paste robustness review doesn't need) and its own *persistence*
//! (product writes a DB agent row; review mutates a shared `Vec` of states). What
//! they share — and what used to be copy-pasted — lives here:
//!
//! - [`watch_for_result`]: the watch loop. Polls the agent's result file (and the
//!   claude transcript as a fallback), and classifies exit / **stuck** (idle too
//!   long) / timeout. Emits `Waiting`/`Resumed` transitions via an async hook so
//!   each module can persist them however it likes.
//! - [`watch_for_result_guarded`]: the same loop with the R1 pending-task guard
//!   armed — for agents that delegate to sub-agents (the orchestrator reviewer),
//!   where the out-file appearing does NOT mean the work is finished.
//! - [`run_with_recovery`]: the bounded retry loop. Runs an attempt closure up to
//!   `max_attempts`, killing the prior (stuck/failed) session and backing off
//!   between tries, honoring an optional cancel flag (manual Stop).
//!
//! Approval prompts are handled globally by `otto_sessions::PromptGuard` (one
//! scanner on the shared `SessionManager`), so neither this module nor the
//! callers deal with trust/continue prompts.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use otto_core::Id;
use otto_sessions::SessionManager;
use tracing::warn;

use crate::turn_oracle::{self, ClaudeScan};

/// Poll cadence while waiting for an agent's result file.
const POLL: Duration = Duration::from_millis(1000);
/// How long a written-but-held out-file may be held before it is adopted
/// anyway. Bounded like every other R1 hold: a sub-agent that never reports
/// back must not park the reviewer forever.
pub const HOLD_LINGER_CAP: Duration = Duration::from_secs(15 * 60);
/// Floor between two `on_note` calls (the orchestrator row's progress note is
/// persisted, so it must not write once a second).
const NOTE_MIN_INTERVAL: Duration = Duration::from_secs(5);

/// Why an agent run failed (`None` reason ⇒ success). Stable string forms feed
/// notifications and per-agent error notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailReason {
    /// No output and no result for the stuck window — wedged.
    Stuck,
    /// Overall grace timeout elapsed AND the agent had gone quiet (idle past
    /// the waiting window). An agent that is still visibly working when the
    /// grace elapses is NOT timed out — see [`deadline_fires`].
    Timeout,
    /// PTY exited before writing a result.
    Exited,
    /// Session vanished from the manager.
    SessionGone,
    /// Could not create the session at all.
    CreateFailed,
    /// Cancelled by a manual Stop (must NOT be auto-retried).
    Stopped,
    /// Gave up retrying because the caller's `give_up` predicate said the work
    /// is already covered (e.g. a sibling reviewer on another provider finished
    /// the same lens). Not an error in the agent itself; never auto-retried.
    Superseded,
}

impl FailReason {
    pub fn as_str(self) -> &'static str {
        match self {
            FailReason::Stuck => "stuck",
            FailReason::Timeout => "timeout",
            FailReason::Exited => "exited",
            FailReason::SessionGone => "session-gone",
            FailReason::CreateFailed => "create-failed",
            FailReason::Stopped => "stopped",
            FailReason::Superseded => "superseded",
        }
    }
}

/// Outcome of one agent run (one attempt, or the final result after recovery).
pub struct RunOutcome {
    /// Result text the agent produced (its out-file, or an accepted claude turn).
    pub raw: Option<String>,
    /// The session id (so the agent stays openable; killed between retries).
    pub session_id: Option<Id>,
    /// `None` ⇒ success; `Some(_)` ⇒ failed with this reason.
    pub reason: Option<FailReason>,
}

impl RunOutcome {
    pub fn ok(raw: String, sid: Id) -> Self {
        Self {
            raw: Some(raw),
            session_id: Some(sid),
            reason: None,
        }
    }
    pub fn failed(sid: Option<Id>, reason: FailReason) -> Self {
        Self {
            raw: None,
            session_id: sid,
            reason: Some(reason),
        }
    }
    pub fn errored(&self) -> bool {
        self.reason.is_some()
    }
}

/// Idle-state transition emitted by [`watch_for_result`] so the caller can
/// reflect it (e.g. flip the agent row to "waiting" / back to "running").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchStatus {
    /// Quiet past `waiting_idle` with no result yet — possibly blocked on input.
    Waiting,
    /// Output resumed after a `Waiting`.
    Resumed,
}

/// Extra R1 awareness for [`watch_for_result_guarded`]. `Default` (every field
/// off) is the LEGACY behaviour byte-for-byte — [`watch_for_result`] passes it.
#[derive(Debug, Clone, Default)]
pub struct WatchGuard {
    /// Hold the out-file (and any accepted transcript turn) while the claude
    /// parent has launched/resumed tasks that have not reported back.
    pub pending_aware: bool,
    /// Validate the file independently of transcript fallback (reused sessions).
    pub result_ok: Option<fn(&str) -> bool>,
    /// `(lens_slug, per-lens findings path)` — for the progress note only.
    pub lens_files: Vec<(String, PathBuf)>,
}

/// What the watch loop does with an out-file that already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GuardDecision {
    /// Read + remove it and finish (today's behaviour).
    Adopt,
    /// The parent still has launched/resumed tasks in flight — the file is a
    /// PARTIAL result; leave it on disk and keep watching.
    Hold,
    /// Held past [`HOLD_LINGER_CAP`]; adopt it anyway and say so.
    AdoptAfterCap,
}

/// Decide what to do with an existing out-file this tick. Pure so the
/// hold/cap policy is testable without a PTY or a live transcript.
pub(crate) fn guard_decision(
    out_exists: bool,
    scan: &ClaudeScan,
    held_since: Option<SystemTime>,
    now: SystemTime,
) -> GuardDecision {
    if !out_exists || scan.pending.is_empty() {
        return GuardDecision::Adopt;
    }
    let held = held_since
        .and_then(|s| now.duration_since(s).ok())
        .unwrap_or_default();
    if held >= HOLD_LINGER_CAP {
        GuardDecision::AdoptAfterCap
    } else {
        GuardDecision::Hold
    }
}

/// Whether the stuck trip fires. A result already sitting on disk is never
/// "stuck" — the agent did the work; whatever it is still doing (merging its
/// sub-agents' files) is progress the PTY clock cannot see.
pub(crate) fn stuck_fires(idle: Duration, stuck_idle: Duration, out_exists: bool) -> bool {
    !out_exists && idle >= stuck_idle
}

/// The orchestrator row's progress note: which lenses have written their file,
/// and how many sub-agents the parent is still waiting on.
pub(crate) fn lens_progress_note(done: &[String], total: usize, running: usize) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(64 + done.len().saturating_mul(16));
    let _ = write!(s, "lenses {}/{total} done", done.len());
    if !done.is_empty() {
        s.push_str(" \u{00b7} ");
        for (i, d) in done.iter().enumerate() {
            if i > 0 {
                s.push(' ');
            }
            s.push_str(d);
            s.push_str(" \u{2713}");
        }
    }
    let _ = write!(s, " \u{00b7} {running} sub-agents running");
    s
}

/// Idle measured from the newest artifact the agent (or any of its sub-agents)
/// touched, rather than from its own PTY: a parent waiting on four sub-agents
/// prints nothing while they write megabytes. `None` ⇒ no signal, caller falls
/// back to the PTY clock.
fn progress_idle(cwd: &str, provider_session_id: Option<&str>) -> Option<Duration> {
    let psid = provider_session_id?;
    let jsonl = otto_orchestrator::claude_pty::session_jsonl_path(cwd, psid);
    // Beside the transcript (architecture-6w1-01: one root lookup, never a
    // second `$HOME`-relative path).
    let subagents = jsonl.parent()?.join(psid).join("subagents");
    let stamp = turn_oracle::progress_stamp(&jsonl, Some(&subagents), None)?;
    SystemTime::now().duration_since(stamp).ok()
}

/// Watch a freshly-spawned, already-prompted session for its result.
///
/// Returns success when the out-file appears (or — for claude — a transcript
/// turn the caller deems acceptable via `transcript_ok`). Classifies exit /
/// stuck (`stuck_idle`) / timeout otherwise. `on_status` is an async hook invoked
/// on each Waiting/Resumed transition (`waiting_idle` < `stuck_idle`).
#[allow(clippy::too_many_arguments)]
pub async fn watch_for_result<F, Fut>(
    manager: &Arc<SessionManager>,
    sid: &Id,
    provider: &str,
    provider_session_id: Option<&str>,
    cwd: &str,
    out_path: &Path,
    timeout: Duration,
    waiting_idle: Duration,
    stuck_idle: Duration,
    transcript_ok: Option<fn(&str) -> bool>,
    on_status: F,
) -> RunOutcome
where
    F: FnMut(WatchStatus) -> Fut,
    Fut: Future<Output = ()>,
{
    watch_for_result_guarded(
        manager,
        sid,
        provider,
        provider_session_id,
        cwd,
        out_path,
        timeout,
        waiting_idle,
        stuck_idle,
        transcript_ok,
        WatchGuard::default(),
        on_status,
        |_note: String| async {},
    )
    .await
}

/// [`watch_for_result`] with the R1 guard. With `guard.pending_aware` the loop
/// reads the claude transcript once per tick and:
///
/// - HOLDS an existing out-file while the parent has launched/resumed tasks
///   that never reported back (the orchestrator reviewer writes its merged file
///   last, but a sub-agent that writes the parent's path early would otherwise
///   end the watch with a partial result), bounded by [`HOLD_LINGER_CAP`];
/// - accepts a transcript turn only when the tail really is a native end-turn
///   with nothing pending (an `end_turn` emitted right after launching
///   sub-agents is not a finished turn);
/// - measures the stuck clock from the newest transcript/sub-agent artifact
///   instead of the parent's own silent PTY, and suspends it entirely while a
///   result is already on disk.
///
/// `on_note` carries the human progress note (rate-limited to one per
/// [`NOTE_MIN_INTERVAL`], and only when it changed).
#[allow(clippy::too_many_arguments)]
pub async fn watch_for_result_guarded<F, Fut, G, GFut>(
    manager: &Arc<SessionManager>,
    sid: &Id,
    provider: &str,
    provider_session_id: Option<&str>,
    cwd: &str,
    out_path: &Path,
    timeout: Duration,
    waiting_idle: Duration,
    stuck_idle: Duration,
    transcript_ok: Option<fn(&str) -> bool>,
    guard: WatchGuard,
    mut on_status: F,
    mut on_note: G,
) -> RunOutcome
where
    F: FnMut(WatchStatus) -> Fut,
    Fut: Future<Output = ()>,
    G: FnMut(String) -> GFut,
    GFut: Future<Output = ()>,
{
    // This watcher IS the session's consumer: hold it against the idle-suspend
    // sweep until we return (the guard drops on every path). A quiet reviewer
    // inside its `waiting_idle` window is not "idle, unattached".
    let _turn_hold = manager.hold_for_turn(sid);
    // `Instant + Duration` panics on overflow; an absurd timeout means "no
    // deadline" in practice, so cap it far out instead of panicking.
    let now = Instant::now();
    let deadline = now
        .checked_add(timeout)
        .unwrap_or_else(|| now + Duration::from_secs(10 * 365 * 24 * 60 * 60));
    let guarded = guard.pending_aware && provider == "claude";
    let mut flagged_waiting = false;
    let mut flagged_over_budget = false;
    // When the out-file first appeared while tasks were still pending (its own
    // mtime, so a restarted watch inherits the real age).
    let mut held_since: Option<SystemTime> = None;
    let mut last_note: Option<String> = None;
    let mut last_note_at: Option<Instant> = None;
    // The claude transcript, read incrementally (only the bytes appended since
    // the previous tick) and off the runtime. Only armed when something reads
    // it: the guard, or a caller that accepts a transcript turn (`None` — the
    // swarm's reused sessions, goal-loop executors — never reads it at all).
    let mut tail: Option<turn_oracle::ClaudeTail> =
        if provider == "claude" && (guarded || transcript_ok.is_some()) {
            provider_session_id.map(|psid| {
                turn_oracle::ClaudeTail::new(otto_orchestrator::claude_pty::session_jsonl_path(
                    cwd, psid,
                ))
            })
        } else {
            None
        };
    let result_valid = guard.result_ok.or(transcript_ok);
    // Cache `(len, mtime)` of `out_path` across 1 s poll ticks so an unchanged
    // partial or held result file is not re-read and re-parsed every second.
    let mut out_path_stamp: Option<(u64, SystemTime)> = None;
    let mut out_path_valid = false;
    loop {
        // One transcript read per tick feeds BOTH guards below. Unguarded, this
        // stays exactly where it was — after the out-file check.
        let scan = if guarded {
            turn_oracle::poll_claude_tail(&mut tail).await
        } else {
            None
        };
        let mut prefetched_out: Option<String> = None;
        let (out_exists, out_mtime) = match tokio::fs::metadata(out_path).await.ok() {
            None => {
                out_path_stamp = None;
                out_path_valid = false;
                (false, None)
            }
            Some(md) => {
                let mtime = md.modified().ok();
                let stamp = mtime.map(|m| (md.len(), m));
                if stamp.is_some() && stamp == out_path_stamp {
                    (out_path_valid, mtime)
                } else {
                    match tokio::fs::read_to_string(out_path).await.ok() {
                        Some(text) if result_text_valid(&text, result_valid) => {
                            out_path_stamp = stamp;
                            out_path_valid = true;
                            prefetched_out = Some(text);
                            (true, mtime)
                        }
                        _ => {
                            out_path_stamp = stamp;
                            out_path_valid = false;
                            (false, mtime)
                        }
                    }
                }
            }
        };
        let pending = scan.as_ref().map(|s| s.pending.len()).unwrap_or(0);
        let decision = match scan.as_ref() {
            Some(s) if out_exists => {
                if !s.pending.is_empty() && held_since.is_none() {
                    held_since = out_mtime.or_else(|| Some(SystemTime::now()));
                }
                guard_decision(true, s, held_since, SystemTime::now())
            }
            _ => GuardDecision::Adopt,
        };

        if decision != GuardDecision::Hold && out_exists {
            let adopted = match prefetched_out {
                Some(text) => {
                    let _ = tokio::fs::remove_file(out_path).await;
                    Some(text)
                }
                None => take_result_file(out_path, result_valid).await,
            };
            if let Some(text) = adopted {
                if decision == GuardDecision::AdoptAfterCap {
                    warn!(
                        "agent_run: adopting findings after {}m with {pending} task(s) still pending",
                        HOLD_LINGER_CAP.as_secs() / 60
                    );
                    on_note(format!(
                        "\u{26a0} merged after {}m with {pending} sub-agents still pending",
                        HOLD_LINGER_CAP.as_secs() / 60
                    ))
                    .await;
                }
                return RunOutcome::ok(text, sid.clone());
            }
        }

        // claude writes a JSONL transcript; codex/agy don't, so the out-file is
        // their only signal. The caller decides what counts as a complete turn.
        if provider == "claude" && decision != GuardDecision::Hold {
            if let (Some(_), Some(transcript_ok)) = (provider_session_id, transcript_ok) {
                // Guarded: an end-turn is only a FINISHED turn when nothing the
                // parent launched is still outstanding (it ends one every time a
                // sub-agent reports back, and one right after launching them).
                let settled = scan
                    .as_ref()
                    .map(|s| s.tail_is_assistant_end_turn && s.pending.is_empty())
                    .unwrap_or(true);
                if settled {
                    // Reuse the tick's already-polled `scan` when guarded; only
                    // poll here when unguarded (where `scan` is `None`).
                    let scan = match scan {
                        Some(s) => Some(s),
                        None => turn_oracle::poll_claude_tail(&mut tail).await,
                    };
                    if let Some(turn) = scan.and_then(|s| s.last_turn_text) {
                        if transcript_ok(&turn) {
                            return RunOutcome::ok(turn, sid.clone());
                        }
                    }
                }
            }
        }

        // Progress note (orchestrator rows / a held result). Rate-limited and
        // only on change, since the caller persists it.
        let note = if decision == GuardDecision::Hold {
            Some(format!(
                "findings written — {pending} sub-agents still running"
            ))
        } else if !guard.lens_files.is_empty() {
            let mut done: Vec<String> = Vec::new();
            for (slug, p) in &guard.lens_files {
                if tokio::fs::try_exists(p).await.unwrap_or(false) {
                    done.push(slug.clone());
                }
            }
            Some(lens_progress_note(&done, guard.lens_files.len(), pending))
        } else {
            None
        };
        if let Some(note) = note {
            let changed = last_note.as_deref() != Some(note.as_str());
            let due = match last_note_at {
                Some(t) => t.elapsed() >= NOTE_MIN_INTERVAL,
                None => true,
            };
            if changed && due {
                on_note(note.clone()).await;
                last_note = Some(note);
                last_note_at = Some(Instant::now());
            }
        }

        // The stuck clock this poll measured (guarded: the transcript +
        // sub-agent artifacts, not just the parent PTY) — the deadline below
        // reuses it.
        let quiet_for = match manager.live_handle(sid) {
            Some(handle) => {
                if handle.on_exit().borrow().is_some() {
                    return ended_outcome(out_path, result_valid, sid, FailReason::Exited).await;
                }
                let idle = handle.last_output_at().elapsed();
                // Guarded, the stuck clock follows the artifacts (sub-agents
                // write their own transcripts while the parent's PTY is mute).
                let quiet_for = if guarded {
                    let (cwd, psid) = (cwd.to_string(), provider_session_id.map(str::to_string));
                    crate::offload::blocking(move || progress_idle(&cwd, psid.as_deref()))
                        .await
                        .unwrap_or(idle)
                } else {
                    idle
                };
                // Fail fast once truly silent for stuck_idle so recovery can retry.
                if stuck_fires(quiet_for, stuck_idle, out_exists) {
                    warn!(
                        "agent_run: session ({provider}) stuck — no output for {}s",
                        stuck_idle.as_secs()
                    );
                    return RunOutcome::failed(Some(sid.clone()), FailReason::Stuck);
                }
                if idle >= waiting_idle && !flagged_waiting {
                    flagged_waiting = true;
                    on_status(WatchStatus::Waiting).await;
                } else if idle < waiting_idle && flagged_waiting {
                    flagged_waiting = false;
                    on_status(WatchStatus::Resumed).await;
                }
                quiet_for
            }
            None => {
                return ended_outcome(out_path, result_valid, sid, FailReason::SessionGone).await
            }
        };

        if Instant::now() >= deadline {
            // The grace period is a budget for the WORK, not a hard kill switch:
            // a reviewer 40 minutes into a 170-file diff (12 siblings sharing one
            // CPU) is still working, and killing it to start over from zero
            // only guarantees the next attempt runs out of budget too — which is
            // exactly the "kills and respawns forever" loop observed. So the
            // deadline only fires once the agent has ALSO gone quiet for the
            // waiting window; a wedged one is caught by `stuck_idle` either way.
            // "Quiet" is the GUARDED progress clock (an orchestrator's parent
            // PTY is mute while its sub-agents work), and a findings file the
            // guard is holding is never thrown away for a fresh attempt (S2-308).
            if deadline_fires(quiet_for, waiting_idle, out_exists) {
                warn!(
                    "agent_run: session ({provider}) timed out (idle {}s past grace)",
                    quiet_for.as_secs()
                );
                return RunOutcome::failed(Some(sid.clone()), FailReason::Timeout);
            }
            if !flagged_over_budget {
                flagged_over_budget = true;
                warn!(
                    "agent_run: session ({provider}) is past its {}s grace but still active — letting it finish",
                    timeout.as_secs()
                );
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

/// The outcome of a watch whose process is gone (exited, or its session was
/// removed). An agent that writes its result and exits right away (a one-shot
/// CLI, a crash after the write) lands between this tick's result check and
/// its exit check: without one last look the finished result was reported as
/// `Exited` and the retry's fresh attempt cleared it from disk. Pending
/// sub-agents can no longer report back, so the file is adopted as is.
async fn ended_outcome(
    out_path: &Path,
    valid: Option<fn(&str) -> bool>,
    sid: &Id,
    reason: FailReason,
) -> RunOutcome {
    match take_result_file(out_path, valid).await {
        Some(text) => RunOutcome::ok(text, sid.clone()),
        None => RunOutcome::failed(Some(sid.clone()), reason),
    }
}

/// Read and consume a result artifact. Validation is supplied by its caller.
async fn take_result_file(path: &Path, valid: Option<fn(&str) -> bool>) -> Option<String> {
    let text = tokio::fs::read_to_string(path).await.ok()?;
    if !result_text_valid(&text, valid) {
        return None;
    }
    let _ = tokio::fs::remove_file(path).await;
    Some(text)
}

fn result_text_valid(text: &str, valid: Option<fn(&str) -> bool>) -> bool {
    // None disables transcript fallback for reused sessions, not validation.
    !text.trim().is_empty()
        && match valid {
            Some(valid) => valid(text),
            None => holds_complete_json(text),
        }
}

/// A COMPLETE JSON object or array somewhere in `text` — bare, fenced or
/// wrapped in prose (callers parse leniently), while a half-written file
/// (`{"status":`) still has none and keeps the watch waiting. Only the first
/// few openers are tried: each failed try reads to the end of the file.
fn holds_complete_json(text: &str) -> bool {
    text.char_indices()
        .filter(|(_, c)| matches!(c, '{' | '['))
        .take(8)
        .any(|(i, _)| {
            serde_json::Deserializer::from_str(&text[i..])
                .into_iter::<serde_json::Value>()
                .next()
                .is_some_and(|v| v.is_ok_and(|v| v.is_object() || v.is_array()))
        })
}

/// Whether an elapsed grace deadline should fail the run: only when the agent
/// has been silent for at least the waiting window (i.e. it is not visibly
/// working). Pure so the policy is unit-testable without a PTY.
pub fn deadline_fires(idle: Duration, waiting_idle: Duration, out_exists: bool) -> bool {
    !out_exists && idle >= waiting_idle
}

/// Run `attempt` up to `max_attempts` times with auto-recovery: between tries it
/// kills the prior (stuck/failed) session and waits `backoff[min(i, last)]`. An
/// optional `cancel` flag (manual Stop) short-circuits with `Stopped` and is NOT
/// retried. Returns the first success, or the last failure.
pub async fn run_with_recovery<F, Fut>(
    manager: &Arc<SessionManager>,
    max_attempts: u32,
    backoff: &[Duration],
    cancel: Option<&Arc<AtomicBool>>,
    attempt: F,
) -> RunOutcome
where
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = RunOutcome>,
{
    run_with_recovery_until(
        manager,
        max_attempts,
        backoff,
        cancel,
        || async { false },
        attempt,
    )
    .await
}

/// [`run_with_recovery`] with a `give_up` predicate consulted before every
/// RETRY (never before the first attempt): when it returns true the loop stops
/// with [`FailReason::Superseded`] instead of spawning another session. Lets a
/// caller skip retries whose result nobody needs any more — a review lens
/// already covered by a sibling provider, for instance — while the failed
/// attempt's session is still killed like any other retry would.
pub async fn run_with_recovery_until<F, Fut, G, GFut>(
    manager: &Arc<SessionManager>,
    max_attempts: u32,
    backoff: &[Duration],
    cancel: Option<&Arc<AtomicBool>>,
    give_up: G,
    mut attempt: F,
) -> RunOutcome
where
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = RunOutcome>,
    G: Fn() -> GFut,
    GFut: Future<Output = bool>,
{
    let cancelled = |c: Option<&Arc<AtomicBool>>| c.is_some_and(|f| f.load(Ordering::Relaxed));

    let mut last = RunOutcome::failed(None, FailReason::Exited);
    for i in 0..max_attempts {
        if cancelled(cancel) {
            if let Some(sid) = last.session_id.as_ref() {
                let _ = manager.kill_session(sid).await;
            }
            last.reason = Some(FailReason::Stopped);
            return last;
        }
        if i > 0 {
            if give_up().await {
                if let Some(sid) = last.session_id.clone() {
                    let _ = manager.kill_session(&sid).await;
                }
                warn!(
                    "agent_run: not retrying after attempt {i}/{max_attempts} (prev: {}) — superseded",
                    last.reason.map(|r| r.as_str()).unwrap_or("?")
                );
                last.reason = Some(FailReason::Superseded);
                return last;
            }
            if let Some(sid) = last.session_id.clone() {
                let _ = manager.kill_session(&sid).await;
            }
            let idx = ((i - 1) as usize).min(backoff.len().saturating_sub(1));
            if let Some(d) = backoff.get(idx) {
                tokio::time::sleep(*d).await;
            }
            if cancelled(cancel) {
                last.reason = Some(FailReason::Stopped);
                return last;
            }
            warn!(
                "agent_run: retry attempt {}/{} (prev: {})",
                i + 1,
                max_attempts,
                last.reason.map(|r| r.as_str()).unwrap_or("?")
            );
        }

        let res = attempt(i).await;
        // A finished result is kept even when a Stop lands after it: the work
        // is done, and the caller decides what a late cancel means for it.
        if !res.errored() {
            return res;
        }
        last = res;
    }
    // A Stop that lands during the FINAL attempt has no next iteration to
    // catch it — without this, the kill surfaces as SessionGone/Exited and the
    // caller persists the wrong terminal note.
    if cancelled(cancel) {
        last.reason = Some(FailReason::Stopped);
    }
    if retire_after_final_failure(last.reason) {
        if let Some(sid) = last.session_id.as_ref() {
            let _ = manager.kill_session(sid).await;
        }
    }
    last
}

/// Whether the FINAL failed attempt's session is killed. Only a manual Stop
/// ends it: a stuck / timed-out / exited reviewer or executor stays openable
/// for inspection (reviewers show "Open it to respond"), the idle-suspend
/// sweep reaps it once nobody watches, and every attempt clears its own
/// result path before it starts.
fn retire_after_final_failure(reason: Option<FailReason>) -> bool {
    reason == Some(FailReason::Stopped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn incomplete_result_is_retained_until_a_valid_empty_verdict_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("findings.json");
        let valid: fn(&str) -> bool = |s| serde_json::from_str::<Vec<serde_json::Value>>(s).is_ok();
        for incomplete in ["", "[", "[{\"body\":"] {
            tokio::fs::write(&path, incomplete).await.unwrap();
            assert!(take_result_file(&path, Some(valid)).await.is_none());
            assert!(
                path.exists(),
                "an incomplete writer must retain its destination"
            );
        }
        tokio::fs::write(&path, "[]").await.unwrap();
        assert_eq!(
            take_result_file(&path, Some(valid)).await.as_deref(),
            Some("[]")
        );
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn structured_file_without_transcript_fallback_rejects_partial_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("turn.json");
        tokio::fs::write(&path, "{\"status\":").await.unwrap();
        assert!(take_result_file(&path, None).await.is_none());
        tokio::fs::write(&path, "{\"status\":\"done\"}")
            .await
            .unwrap();
        assert!(take_result_file(&path, None).await.is_some());
    }

    /// A result written right before the process exited (or its session was
    /// removed) is the run's result, not an `Exited` failure whose retry then
    /// clears it from disk. Nothing (or a half-written file) on disk still
    /// fails with the end reason.
    #[tokio::test]
    async fn a_result_written_before_the_process_ended_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("findings.json");
        let sid: Id = "s1".into();
        let out = ended_outcome(&path, None, &sid, FailReason::Exited).await;
        assert_eq!(out.reason, Some(FailReason::Exited));
        tokio::fs::write(&path, "[{\"body\":").await.unwrap();
        let out = ended_outcome(&path, None, &sid, FailReason::SessionGone).await;
        assert_eq!(out.reason, Some(FailReason::SessionGone));
        assert!(path.exists(), "a partial write is left in place");
        tokio::fs::write(&path, "[]").await.unwrap();
        let out = ended_outcome(&path, None, &sid, FailReason::Exited).await;
        assert!(!out.errored(), "{:?}", out.reason);
        assert_eq!(out.raw.as_deref(), Some("[]"));
        assert_eq!(out.session_id.as_ref(), Some(&sid));
        assert!(!path.exists(), "adopted like any result");
    }

    /// S-5 (sweep 2026-10-11): a reused swarm session's result file may be
    /// fenced or prose-wrapped (the swarm parser is lenient); only a file
    /// with no complete JSON value is still treated as half-written.
    #[test]
    fn unvalidated_result_accepts_wrapped_json_but_not_a_partial_write() {
        for ok in [
            "{\"status\":\"done\"}",
            "```json\n{\"status\":\"done\",\"summary\":\"x\"}\n```",
            "Done. Result:\n{\"status\":\"blocked\"}\nThanks",
            "[1, 2]",
        ] {
            assert!(result_text_valid(ok, None), "{ok}");
        }
        for partial in [
            "",
            "  ",
            "{\"status\":",
            "```json\n{\"status\":\"do",
            "plain prose",
        ] {
            assert!(!result_text_valid(partial, None), "{partial}");
        }
    }

    /// S-4 (sweep 2026-10-11): only a manual Stop kills the last attempt's
    /// session; any other terminal failure leaves it openable.
    #[test]
    fn final_failure_keeps_the_session_unless_stopped() {
        assert!(retire_after_final_failure(Some(FailReason::Stopped)));
        for r in [
            FailReason::Stuck,
            FailReason::Timeout,
            FailReason::Exited,
            FailReason::SessionGone,
            FailReason::CreateFailed,
        ] {
            assert!(!retire_after_final_failure(Some(r)), "{r:?}");
        }
    }

    #[test]
    fn deadline_only_fires_on_a_quiet_agent() {
        let waiting = Duration::from_secs(120);
        // Still producing output past its grace → keep waiting.
        assert!(!deadline_fires(Duration::from_secs(3), waiting, false));
        assert!(!deadline_fires(Duration::from_secs(119), waiting, false));
        // Quiet for the whole waiting window → the grace really elapsed.
        assert!(deadline_fires(Duration::from_secs(120), waiting, false));
        assert!(deadline_fires(Duration::MAX, waiting, false));
    }

    /// S2-308: an orchestrator whose parent PTY is quiet while its sub-agents
    /// work reports a SHORT guarded quiet time (the caller passes the progress
    /// clock, not the PTY's), and a held findings file never trips the
    /// deadline — killing it would throw the finished result away.
    #[test]
    fn deadline_never_discards_a_held_result() {
        let waiting = Duration::from_secs(120);
        assert!(!deadline_fires(Duration::MAX, waiting, true));
        assert!(!deadline_fires(Duration::from_secs(600), waiting, true));
    }

    #[test]
    fn superseded_has_a_stable_string_form() {
        assert_eq!(FailReason::Superseded.as_str(), "superseded");
    }

    /// A scan with `n` outstanding `Agent` launches. Built field-by-field on
    /// top of `Default` — `ClaudeScan` grows fields, and an exhaustive literal
    /// here would break every time it does.
    fn scan_with_pending(n: usize) -> ClaudeScan {
        ClaudeScan {
            pending: (0..n)
                .map(|i| turn_oracle::PendingTask {
                    id: format!("task-{i}"),
                    kind: turn_oracle::TaskKind::Agent,
                    description: format!("sweep {i}"),
                    since_line: i,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn findings_file_held_while_async_children_pending() {
        let now = SystemTime::now();
        let held = now - Duration::from_secs(60);
        // Written while two sub-agents are still running ⇒ partial, hold it.
        assert_eq!(
            guard_decision(true, &scan_with_pending(2), Some(held), now),
            GuardDecision::Hold
        );
        // The last notification landed ⇒ the merged file is final, adopt it.
        assert_eq!(
            guard_decision(true, &scan_with_pending(0), Some(held), now),
            GuardDecision::Adopt
        );
        // Held past the cap ⇒ adopt anyway rather than park the reviewer.
        let stale = now - (HOLD_LINGER_CAP + Duration::from_secs(1));
        assert_eq!(
            guard_decision(true, &scan_with_pending(1), Some(stale), now),
            GuardDecision::AdoptAfterCap
        );
        // No file yet ⇒ nothing to decide, pending or not.
        assert_eq!(
            guard_decision(false, &scan_with_pending(3), None, now),
            GuardDecision::Adopt
        );
    }

    #[test]
    fn stuck_clock_suspended_while_out_file_exists() {
        let stuck = Duration::from_secs(900);
        // No result on disk: the trip works exactly as before.
        assert!(stuck_fires(Duration::from_secs(900), stuck, false));
        assert!(!stuck_fires(Duration::from_secs(899), stuck, false));
        // A result IS on disk (held for its sub-agents) — never stuck, however
        // long the parent's own PTY has been silent.
        assert!(!stuck_fires(Duration::from_secs(10_000), stuck, true));
    }

    #[test]
    fn watch_for_result_wrapper_has_no_guard() {
        // `watch_for_result` forwards `WatchGuard::default()`, so the legacy
        // callers keep the pre-R1 behaviour: no transcript pre-read, no hold,
        // no progress notes.
        let g = WatchGuard::default();
        assert!(!g.pending_aware);
        assert!(g.lens_files.is_empty());
    }

    #[test]
    fn lens_progress_note_reads_like_the_design_row() {
        assert_eq!(
            lens_progress_note(
                &["correctness".into(), "security".into(), "test".into()],
                6,
                2
            ),
            "lenses 3/6 done \u{00b7} correctness \u{2713} security \u{2713} test \u{2713} \u{00b7} 2 sub-agents running"
        );
        // Nothing done yet ⇒ no empty tick list in the middle.
        assert_eq!(
            lens_progress_note(&[], 4, 4),
            "lenses 0/4 done \u{00b7} 4 sub-agents running"
        );
    }
}
