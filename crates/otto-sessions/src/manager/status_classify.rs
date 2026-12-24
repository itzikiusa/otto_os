//! Working / idle for a live PTY session — the decision the per-session status
//! task ([`super::SessionManager::start_status_task`]) makes every
//! [`super::STATUS_TICK`]. Split out of `manager.rs` (LOC ratchet) and kept
//! pure where it decides, so every rule below has a unit test.
//!
//! "Any byte in the last 5 s" was the old rule, and it lied: an idle TUI that
//! repaints (a spinner, an elapsed-time counter, Claude's footer while a
//! background task runs) read as `Working` forever. Now:
//!
//! 1. **Turn signals first** (claude / codex only): the hooks Otto already
//!    receives (claude `UserPromptSubmit` opens a turn, `Stop` closes it; codex
//!    `agent-turn-complete` closes it) and the provider transcript's own turn
//!    fold ([`otto_transcript::turn::tail_open`]), whichever is newer. A closed
//!    turn is `Idle` however the TUI repaints; an open one is `Working` through
//!    a quiet tool call — unless the screen shows an approval prompt (the agent
//!    is waiting on a person, and the monitor must be able to say so).
//!    A session whose own turn is closed is still `Working` while an agent it
//!    started is ([`super::child_agents`]). agy's transcript tells its turns
//!    too. It lags behind the terminal and stays open after an interrupt, so it
//!    counts only while agy's footer does not say the opposite. When the footer
//!    goes on saying so, the turn was interrupted.
//! 2. **Otherwise the screen content**: the visible text, with spinner glyphs
//!    and clock / elapsed-time digits masked ([`crate::screen::mask_volatile`]),
//!    must have changed — a repaint changes nothing.
//!
//! Consumers that stop processes (idle sweep, live-session cap, the CLI
//! auto-update's restart deferral) keep their own PTY-output clocks, so an
//! `Idle` here never makes them stop a process that is still printing.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use dashmap::DashMap;
use otto_core::domain::{Session, SessionKind, SessionStatus};
use otto_core::Id;
use otto_pty::PtyHandle;
use otto_state::SessionsRepo;

use super::child_agents::{
    started_at, with_children, AgentsRunning, ChildProbe, Settle, CHILD_SETTLE,
};
use super::claude_record::ClaudeRecord;
use super::{read_tail, SessionManager, REAP_UNRESUMABLE_GRACE, WORKING_WINDOW};
use crate::attention::{Waiting, WaitingKind};
use crate::screen::{
    agy_shows_command, agy_turn_runs, awaits_approval, blank_row_print, closing_question,
    screen_prints,
};
#[cfg(test)]
use crate::screen::{busy_prints, row_prints};

/// An OPEN turn keeps a session `Working` only while its TUI printed
/// something this recently. Every agent CLI animates while a turn runs (that
/// is how a long tool call looks), so a turn record that says "open" over a
/// silent screen is stale — an interrupt (`Esc` fires no `Stop` hook), a
/// crash — and the screen rule decides instead.
const OPEN_TURN_SILENCE: Duration = Duration::from_secs(120);

/// After real output stops, a session whose TUI keeps repainting idle
/// decoration (bytes, a clock, but no content change) stays `Working` this
/// long before it reads `Idle`.
const REPAINT_LINGER: Duration = Duration::from_secs(30);

/// A BUSY animation (a spinner frame, an elapsed-time counter ticking — see
/// [`crate::screen::busy_prints`]) keeps a `Working` row working while it
/// ticks, up to this long after the last real content change: an agent
/// without a turn record thinking behind a spinner is busy, and must not read
/// `Idle` (a false needs-you, a nudge typed into it). It never STARTS
/// `Working`, and stops on an approval prompt or when the bytes stop.
const BUSY_ANIMATION_CAP: Duration = Duration::from_secs(30 * 60);

/// Output within this long of a resize is the redraw it provoked (a prompt,
/// a TUI repainting in frames), not work: those samples only re-baseline the
/// screen. Two status ticks, so a repaint spread over a second still lands
/// inside it.
const RESIZE_SETTLE: Duration = Duration::from_secs(4);

/// How much of the transcript the status probe folds. Smaller than the idle
/// sweep's window: it runs every tick the file moved. A tail that holds no
/// parseable message (one huge tool result) is "unknown", never "idle".
const STATUS_TAIL_BYTES: u64 = 64 * 1024;

/// How much a rollout may grow between two looks and still be read whole: one
/// line can hold the output of a command, and must not hide the turn's mark.
const CODEX_GROWTH_BYTES: u64 = 1024 * 1024;

/// How often a session whose transcript is not located yet (codex mints its
/// id a few seconds after spawn) retries the lookup.
const LOCATE_RETRY: Duration = Duration::from_secs(60);

/// When a session's PTY has printed zero new bytes since the last tick, back
/// off `TranscriptProbe`'s `spawn_blocking` + `stat()` cadence to 10 s instead
/// of hitting the filesystem every 2 s for dozens of quiet sessions.
pub(super) const QUIET_PROBE_INTERVAL: Duration = Duration::from_secs(10);

/// A turn end reaches the transcript and Otto's hook together. A hook this much
/// newer than the transcript's own turn mark is about a turn the file never
/// got (Claude moved to another one, and Otto could not follow), so its
/// question is an old one.
const QUESTION_HOOK_LAG: Duration = Duration::from_secs(10);

/// The time of one tick, on the clock the terminal uses and on the files'.
#[derive(Clone, Copy, Debug)]
pub(super) struct Clock {
    pub now: Instant,
    pub wall: SystemTime,
}

impl Clock {
    fn read() -> Self {
        Self {
            now: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    /// The moment `wall` was, as an [`Instant`]. Now, for a time to come.
    fn instant_of(self, wall: SystemTime) -> Instant {
        let ago = self.wall.duration_since(wall).unwrap_or_default();
        self.now.checked_sub(ago).unwrap_or(self.now)
    }
}

/// A turn verdict and the moment it was true.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TurnMark {
    pub open: bool,
    pub at: Instant,
}

/// What the agent hooks said about one session.
#[derive(Clone, Debug, Default)]
pub(super) struct HookMarks {
    pub turn: Option<TurnMark>,
    /// Claude's session id since its last `/clear`, which starts a new
    /// transcript. The row keeps the id it was started with.
    pub cleared_to: Option<String>,
}

/// The per-session marks the agent hooks leave (see
/// [`SessionManager::note_claude_hook`]); read by the status task.
pub(super) type TurnMarks = Arc<DashMap<Id, HookMarks>>;

impl SessionManager {
    /// A Claude Code hook for `id` arrived (`/ingest/claude`):
    /// `UserPromptSubmit` opens a turn, `Stop` closes it. Other events say
    /// nothing about the turn boundary (`PostToolUse` can land after `Stop`
    /// on the wire, `Notification` is mid-turn) and are ignored, except the
    /// `SessionStart` of a `/clear`, which names the new transcript. Any other
    /// `SessionStart` may come from a `claude` the agent itself ran: it
    /// inherits the ingest token.
    pub fn note_claude_hook(&self, id: &Id, payload: &serde_json::Value) {
        let field = |key: &str| payload[key].as_str().unwrap_or_default();
        let event = field("hook_event_name");
        if let Some(open) = claude_hook_turn(event) {
            self.note_turn(id, open);
        } else if event == "SessionStart" && field("source") == "clear" {
            let to = field("session_id").to_string();
            self.turn_marks.entry(id.clone()).or_default().cleared_to = Some(to);
        }
    }

    fn note_turn(&self, id: &Id, open: bool) {
        let at = Instant::now();
        self.turn_marks.entry(id.clone()).or_default().turn = Some(TurnMark { open, at });
    }

    /// A Codex `notify` payload for `id` arrived (`/ingest/codex`):
    /// `agent-turn-complete` closes the turn. Codex has no "turn started"
    /// notify, so the next input or the rollout re-opens it.
    pub fn note_codex_notify(&self, id: &Id, kind: &str) {
        if kind == "agent-turn-complete" {
            self.note_turn(id, false);
        }
    }
}

/// What a Claude hook event says about the turn (see
/// [`SessionManager::note_claude_hook`]).
fn claude_hook_turn(event: &str) -> Option<bool> {
    match event {
        "UserPromptSubmit" => Some(true),
        "Stop" => Some(false),
        _ => None,
    }
}

/// The newer of the hook mark and the transcript mark.
pub(super) fn newer(hook: Option<TurnMark>, transcript: Option<TurnMark>) -> Option<TurnMark> {
    match (hook, transcript) {
        (Some(h), Some(t)) => Some(if t.at > h.at { t } else { h }),
        (h, t) => h.or(t),
    }
}

/// Whether a question written at `asked` belongs to the last turn the agent's
/// hooks reported ([`QUESTION_HOOK_LAG`]).
fn question_is_current(hook: Option<TurnMark>, asked: Instant) -> bool {
    hook.is_none_or(|h| h.at.saturating_duration_since(asked) < QUESTION_HOOK_LAG)
}

/// The newest turn mark ([`newer`]) as "is the turn open?"
/// (`None` = unknown). A CLOSED verdict is void once Enter reached the PTY
/// after it when `enter_reopens` (codex: no hook announces the next turn, and
/// after its `/new` the rollout Otto follows does not either);
/// an OPEN one is void once nothing renewed it for [`REAP_UNRESUMABLE_GRACE`]
/// (the idle sweep's freshness bound for the same record).
pub(super) fn effective_turn(
    mark: Option<TurnMark>,
    last_enter: Option<Instant>,
    enter_reopens: bool,
    now: Instant,
) -> Option<bool> {
    let mark = mark?;
    if mark.open {
        (now.saturating_duration_since(mark.at) < REAP_UNRESUMABLE_GRACE).then_some(true)
    } else if enter_reopens && last_enter.is_some_and(|i| i > mark.at) {
        None
    } else {
        Some(false)
    }
}

/// Everything one tick knows (see [`classify`]).
#[derive(Clone, Copy, Debug)]
pub(super) struct Observation {
    /// The status the row has now.
    pub current: SessionStatus,
    /// [`effective_turn`].
    pub turn: Option<bool>,
    /// The last screen sample shows an approval / permission prompt.
    pub awaiting_approval: bool,
    /// Since the PTY printed any byte.
    pub quiet_for: Duration,
    /// Since the masked screen text last changed (`None` = never seen).
    pub content_age: Option<Duration>,
    /// This tick's content change is confirmed real output ([`ScreenTracker`]).
    pub burst: bool,
    /// Since a spinner / elapsed-time cell last ticked (`None` = never seen).
    pub busy_age: Option<Duration>,
    /// Input (a person's or an agent's: a keystroke, a paste, a first
    /// message) has reached this process, or it was adopted mid-life. Until
    /// then its output is a start-up banner and first prompt, not work.
    pub touched: bool,
}

/// The working / idle decision, pure.
pub(super) fn classify(o: &Observation) -> SessionStatus {
    use otto_core::domain::SessionStatus::{Idle, Working};
    // Painting a prompt is a content burst in its own right. It outranks
    // both the open turn and every byte / screen heuristic below.
    if o.awaiting_approval {
        return Idle;
    }
    match o.turn {
        Some(true) if o.quiet_for < OPEN_TURN_SILENCE => return Working,
        Some(false) => return Idle,
        _ => {}
    }
    let content_within = |w: Duration| o.content_age.is_some_and(|a| a < w);
    if o.current == Working {
        // Stays while content moves; while only a busy animation ticks, stays
        // (bounded); while only idle decoration repaints, lingers then lets go.
        let bytes = o.quiet_for < WORKING_WINDOW;
        let busy = bytes
            && o.busy_age.is_some_and(|a| a < WORKING_WINDOW)
            && content_within(BUSY_ANIMATION_CAP);
        let repainting = bytes && content_within(REPAINT_LINGER);
        if content_within(WORKING_WINDOW) || busy || repainting {
            return Working;
        }
        return Idle;
    }
    // Idle → Working only on confirmed output (debounced: a periodic
    // one-row redraw never flips the row), and never before the first input:
    // six shells started at once printed their prompts and read Working,
    // then a false unread "Done", though nobody had asked them anything.
    if o.touched && o.burst && content_within(WORKING_WINDOW) {
        Working
    } else {
        Idle
    }
}

/// Row prints of the last screen sample and when they last changed.
#[derive(Debug, Default)]
pub(super) struct ScreenTracker {
    size: (u16, u16),
    prints: Option<Vec<u64>>,
    busy: Option<Vec<u64>>,
    pub changed_at: Option<Instant>,
    /// Last tick a spinner / elapsed-time cell changed ([`busy_prints`]).
    pub busy_at: Option<Instant>,
    prev_changed: bool,
    pub awaiting_approval: bool,
    /// Whether agy's footer says that a turn runs ([`crate::screen::agy_turn_runs`]).
    pub turn_runs: Option<bool>,
    /// Whether agy shows a command of its own ([`crate::screen::agy_shows_command`]).
    pub shows_command: bool,
}

impl ScreenTracker {
    /// Fold one screen sample (taken because new bytes arrived). Returns
    /// whether the change is CONFIRMED output: two or more rows changed, a
    /// blank row filled (a line was appended), or rows changed on two ticks
    /// in a row. A single row redrawn in place once is a repaint until it
    /// repeats. The first sample, and every sample while `settling` after a
    /// resize ([`RESIZE_SETTLE`]: re-wrapped text and the redraw it
    /// provoked, not output), only set the baseline.
    pub fn observe(
        &mut self,
        size: (u16, u16),
        prints: Vec<u64>,
        now: Instant,
        settling: bool,
    ) -> bool {
        let blank = blank_row_print();
        let (mut changed, mut appended) = (0usize, false);
        let same_grid = self.size == size && !settling;
        if let Some(prev) = self.prints.as_ref().filter(|_| same_grid) {
            for i in 0..prev.len().max(prints.len()) {
                let (a, b) = (prev.get(i).copied(), prints.get(i).copied());
                if a != b {
                    changed += 1;
                    appended |= a.is_none_or(|a| a == blank);
                }
            }
        }
        self.size = size;
        self.prints = Some(prints);
        let any = changed > 0;
        if any {
            self.changed_at = Some(now);
        }
        let burst = changed >= 2 || appended || (any && self.prev_changed);
        self.prev_changed = any;
        burst
    }

    /// Fold the same sample's [`busy_prints`] (after [`Self::observe`], which
    /// owns the size check): any difference is a busy animation tick.
    pub fn observe_busy(&mut self, busy: Vec<u64>, now: Instant) {
        let same_grid = self.busy.as_ref().is_some_and(|b| b.len() == busy.len());
        if same_grid && self.busy.as_ref() != Some(&busy) {
            self.busy_at = Some(now);
        }
        self.busy = Some(busy);
    }

    /// What agy's screen says about its turn and its commands.
    pub fn read_agy(&mut self, rows: &[String]) {
        self.turn_runs = agy_turn_runs(rows);
        self.shows_command = agy_shows_command(rows);
    }

    /// A tick with no new bytes: nothing changed on screen.
    pub fn quiet_tick(&mut self) {
        self.prev_changed = false;
    }
}

/// The provider transcript's turn verdict, re-read incrementally from the
/// cached byte offset when the file appends rather than re-reading 64 KiB.
pub(super) struct TranscriptProbe {
    family: String,
    pub session: Session,
    roots: otto_transcript::roots::TranscriptRoots,
    pub repo: SessionsRepo,
    /// Claude: names the conversation the process is in.
    pub record: Option<ClaudeRecord>,
    asked_record: Option<Instant>,
    /// What the record and the `/clear` hook said last. The one that says
    /// something new is followed.
    recorded: Option<String>,
    cleared_to: Option<String>,
    path: Option<PathBuf>,
    next_locate: Instant,
    last_probe: Option<Instant>,
    mtime: Option<SystemTime>,
    /// File length at last probe (combined with `mtime` to skip unchanged files).
    file_len: u64,
    /// Complete-line byte offset already folded; subsequent appends read only
    /// `offset..file_len` (bounded, see [`Self::mark`]).
    offset: u64,
    mark: Option<TurnMark>,
    /// The question the last closed turn ended with, and when it was written.
    /// Read from the transcript, so it is known again after a restart.
    pub question: Option<(String, Instant)>,
}

impl TranscriptProbe {
    fn new(
        family: String,
        session: Session,
        repo: SessionsRepo,
        roots: otto_transcript::roots::TranscriptRoots,
    ) -> Self {
        Self {
            family,
            session,
            roots,
            repo,
            record: None,
            asked_record: None,
            recorded: None,
            cleared_to: None,
            path: None,
            next_locate: Instant::now(),
            last_probe: None,
            mtime: None,
            file_len: 0,
            offset: 0,
            mark: None,
            question: None,
        }
    }

    /// Catch up with the agent's hooks before a [`Self::mark`]. Only Claude
    /// moves to another transcript on `/clear`; from another CLI's session the
    /// hook is not its own.
    fn heed(&mut self, hooks: &HookMarks, now: Instant) {
        if self.family == "claude" && hooks.cleared_to != self.cleared_to {
            self.cleared_to.clone_from(&hooks.cleared_to);
            if let Some(to) = hooks.cleared_to.clone() {
                self.move_to(to, now);
            }
        }
        // The new file appears with the first prompt: a turn mark newer than
        // the last lookup is worth another one before [`LOCATE_RETRY`] is up.
        let moved = |t: TurnMark| t.at + LOCATE_RETRY > self.next_locate;
        if self.path.is_none() && hooks.turn.is_some_and(moved) {
            self.next_locate = now;
        }
    }

    /// Follow Claude to the conversation its process is in now.
    async fn follow_record(&mut self, pty_moved: bool, now: Instant) {
        let Some(record) = self.record.clone() else {
            return;
        };
        let lately = |t: Instant| now.saturating_duration_since(t) < QUIET_PROBE_INTERVAL;
        if !pty_moved && self.asked_record.is_some_and(lately) {
            return;
        }
        self.asked_record = Some(now);
        let said = tokio::task::spawn_blocking(move || record.conversation()).await;
        let Some(id) = said.ok().flatten() else {
            return;
        };
        if self.recorded.as_ref() != Some(&id) {
            self.recorded = Some(id.clone());
            self.move_to(id, now);
        }
    }

    fn move_to(&mut self, id: String, now: Instant) {
        if self.session.provider_session_id.as_ref() != Some(&id) {
            self.session.provider_session_id = Some(id);
            self.forget_file();
            self.next_locate = now;
        }
    }

    fn forget_file(&mut self) {
        self.path = None;
        self.mtime = None;
        self.file_len = 0;
        self.offset = 0;
        self.mark = None;
        self.question = None;
        self.last_probe = None;
    }

    /// The next [`Self::mark`] reads the file, and looks for it first when it is
    /// not found yet.
    fn look_now(&mut self, now: Instant) {
        self.next_locate = self.next_locate.min(now);
        self.last_probe = None;
        self.asked_record = None;
    }

    async fn mark(&mut self, pty_moved: bool, clock: Clock) -> Option<TurnMark> {
        let now = clock.now;
        if self.path.is_none() {
            if now < self.next_locate {
                return None;
            }
            self.next_locate = now + LOCATE_RETRY;
            self.path = self.locate().await;
        }
        let path = self.path.clone()?;
        if !pty_moved
            && self
                .last_probe
                .is_some_and(|t| now.saturating_duration_since(t) < QUIET_PROBE_INTERVAL)
        {
            return self.mark;
        }
        self.last_probe = Some(now);
        let seen_mtime = self.mtime;
        let seen_len = self.file_len;
        let seen_offset = self.offset;
        let codex = self.family == "codex";
        let growth = if codex {
            CODEX_GROWTH_BYTES
        } else {
            STATUS_TAIL_BYTES
        };
        let probe = tokio::task::spawn_blocking(move || {
            use std::io::{Read, Seek, SeekFrom};
            let meta = std::fs::metadata(&path).ok()?;
            let mtime = meta.modified().ok()?;
            let len = meta.len();
            if Some(mtime) == seen_mtime && len == seen_len {
                return Some((mtime, len, seen_offset, None, false));
            }
            // Append-only fast path: read only newly appended bytes when the
            // delta fits within `growth`; fall back to full tail
            // read on initial probe, truncation, or oversized jump.
            let (tail, next_offset, incremental) =
                if seen_offset > 0 && len > seen_offset && (len - seen_offset) <= growth {
                    let mut file = std::fs::File::open(&path).ok()?;
                    file.seek(SeekFrom::Start(seen_offset)).ok()?;
                    let mut buf = Vec::with_capacity((len - seen_offset) as usize);
                    file.take(growth).read_to_end(&mut buf).ok()?;
                    let complete_len = buf
                        .iter()
                        .rposition(|&b| b == b'\n')
                        .map_or(0, |idx| idx + 1);
                    if complete_len == 0 {
                        // Partial trailing line not yet newline-terminated: keep
                        // `seen_offset` so the complete line is read next tick.
                        return Some((mtime, len, seen_offset, None, true));
                    }
                    buf.truncate(complete_len);
                    let mut text = String::from_utf8_lossy(&buf).into_owned();
                    // Codex names the turn, and asks its multiple-choice
                    // question, on lines before the one that ends the turn.
                    let ends = |m: &&str| text.contains(m);
                    if codex && ["\"task_complete\"", "\"turn_aborted\""].iter().any(ends) {
                        text = read_tail(&path, STATUS_TAIL_BYTES).unwrap_or(text);
                    }
                    (Some(text), seen_offset + complete_len as u64, true)
                } else {
                    let tail = read_tail(&path, STATUS_TAIL_BYTES).ok();
                    let next_off = tail.as_ref().map_or(0, |t| {
                        let complete = t.rfind('\n').map_or(0, |i| i + 1);
                        len.saturating_sub((t.len() - complete) as u64)
                    });
                    (tail, next_off, false)
                };
            Some((mtime, len, next_offset, tail, incremental))
        })
        .await
        .ok()
        .flatten();
        let Some((mtime, len, next_offset, tail, incremental)) = probe else {
            // Gone: locate again later.
            self.forget_file();
            return None;
        };
        self.mtime = Some(mtime);
        self.file_len = len;
        self.offset = next_offset;
        if let Some(tail) = tail {
            let at = clock.instant_of(mtime);
            let parsed = otto_transcript::turn::tail_open(&self.family, &tail)
                .map(|open| TurnMark { open, at });
            let question = match parsed {
                Some(TurnMark { open: true, .. }) => None,
                _ => otto_transcript::turn::tail_question(&self.family, &tail),
            };
            if parsed.is_some() || !incremental {
                self.mark = parsed;
            }
            // A Codex turn longer than the window ends without a `parsed` mark.
            if parsed.is_some() || !incremental || question.is_some() {
                self.question = question.map(|q| (q, at));
            }
        }
        self.mark
    }

    /// [`SessionManager::activity_artifact`] without the manager: the
    /// provider id may have been captured since the task started.
    async fn locate(&mut self) -> Option<PathBuf> {
        if self.session.provider_session_id.is_none() {
            self.session = self.repo.get(&self.session.id).await.ok()?;
        }
        let psid = self.session.provider_session_id.clone()?;
        if psid.is_empty() || psid.contains(['/', '\\', '\0']) || psid.contains("..") {
            return None;
        }
        let persisted = self
            .repo
            .transcript_path(&self.session.id)
            .await
            .ok()
            .flatten();
        let (session, family, roots) = (
            self.session.clone(),
            self.family.clone(),
            self.roots.clone(),
        );
        tokio::task::spawn_blocking(move || {
            SessionManager::locate_activity_artifact(
                &session,
                &family,
                &psid,
                persisted.as_deref(),
                &roots,
            )
        })
        .await
        .ok()
        .flatten()
    }
}

/// What one tick read from the terminal, apart from its text.
#[derive(Clone, Copy, Debug)]
pub(super) struct Reading {
    pub current: SessionStatus,
    /// It printed something since the last tick.
    pub moved: bool,
    pub last_input: Option<Instant>,
    pub last_enter: Option<Instant>,
    pub quiet_for: Duration,
    pub burst: bool,
    pub touched: bool,
}

/// What one tick decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Verdict {
    pub status: SessionStatus,
    /// The status without the children.
    pub own: SessionStatus,
    pub agents: AgentsRunning,
}

/// What one look at the files said.
struct Look {
    /// The child agents that work.
    working: usize,
    /// agy goes on by itself when its own command is over.
    waits: bool,
    /// The session's own turn.
    mark: Option<TurnMark>,
}

impl Look {
    fn busy(&self) -> usize {
        self.working + usize::from(self.waits)
    }
}

/// Decides the status of one process, tick by tick.
pub(super) struct Judge {
    pub transcript: Option<TranscriptProbe>,
    pub children: Option<ChildProbe>,
    enter_reopens: bool,
    /// agy: since when its footer rests although the transcript's turn is open.
    cut_at: Option<Instant>,
    /// An open mark already outlived [`OPEN_TURN_SILENCE`]: ignored from then
    /// on, so a later stray repaint cannot revive it (a flap every repaint).
    spent_open: Option<Instant>,
    settle: Settle,
    /// The session's own status while only its children keep it `Working`.
    held: Option<SessionStatus>,
}

impl Judge {
    pub fn new(
        family: &str,
        transcript: Option<TranscriptProbe>,
        children: Option<ChildProbe>,
    ) -> Self {
        Self {
            transcript,
            children,
            enter_reopens: family != "claude",
            cut_at: None,
            spent_open: None,
            settle: Settle::of(family),
            held: None,
        }
    }

    async fn look(
        &mut self,
        r: &Reading,
        screen: &ScreenTracker,
        hooks: &HookMarks,
        clock: Clock,
    ) -> Look {
        let now = clock.now;
        let transcript = match self.transcript.as_mut() {
            Some(p) => {
                p.heed(hooks, now);
                p.follow_record(r.moved, now).await;
                p.mark(r.moved, clock).await
            }
            None => None,
        };
        let working = match self.children.as_mut() {
            Some(c) => {
                let path = self.transcript.as_ref().and_then(|t| t.path.clone());
                c.working(path, r, clock).await
            }
            None => 0,
        };
        let own = self.children.as_ref().and_then(|c| c.own);
        // agy writes nothing about an interrupt: the last step stays open, and a
        // command goes on without agy waiting for it. The end of a normal turn
        // can be on the screen a moment before it is in the transcript.
        let rests = screen.turn_runs == Some(false);
        let cut = rests && own.is_some_and(|t| t.open);
        self.cut_at = cut.then(|| self.cut_at.unwrap_or(now));
        let cut_at = self.cut_at;
        let cut = cut_at.is_some_and(|t| now.saturating_duration_since(t) >= CHILD_SETTLE);
        let waits = own.is_some_and(|t| {
            let goes_on = !t.open && (t.timer || screen.shows_command);
            t.waits && (goes_on || !rests)
        });
        let own = own.map(|t| TurnMark {
            open: t.open && !cut,
            at: clock.instant_of(t.at),
        });
        let agrees = |m: &TurnMark| screen.turn_runs.is_none_or(|runs| runs == m.open);
        let transcript = transcript.or(own.filter(agrees));
        Look {
            working,
            waits,
            mark: newer(hooks.turn, transcript),
        }
    }

    /// The status without the children.
    fn own(
        &mut self,
        r: &Reading,
        screen: &ScreenTracker,
        mark: Option<TurnMark>,
        now: Instant,
    ) -> SessionStatus {
        let spent = self.spent_open;
        let mark = mark.filter(|m| !(m.open && Some(m.at) == spent));
        if let Some(m) = mark.filter(|m| m.open && r.quiet_for >= OPEN_TURN_SILENCE) {
            self.spent_open = Some(m.at);
        }
        let held = self.held.filter(|_| r.current == SessionStatus::Working);
        let age = |t: Instant| now.saturating_duration_since(t);
        classify(&Observation {
            current: held.unwrap_or(r.current),
            turn: effective_turn(mark, r.last_enter, self.enter_reopens, now),
            awaiting_approval: screen.awaiting_approval,
            quiet_for: r.quiet_for,
            content_age: screen.changed_at.map(age),
            burst: r.burst,
            busy_age: screen.busy_at.map(age),
            touched: r.touched,
        })
    }

    pub async fn decide(
        &mut self,
        r: &Reading,
        screen: &ScreenTracker,
        hooks: &HookMarks,
        clock: Clock,
    ) -> Verdict {
        use SessionStatus::Working;
        let now = clock.now;
        let mut look = self.look(r, screen, hooks, clock).await;
        let mut own = self.own(r, screen, look.mark, now);
        // About to leave Working. What the answer rests on may be some seconds
        // old, or not found yet: look again first, whatever the pauses say.
        if r.current == Working && own != Working && look.busy() == 0 {
            if let Some(p) = self.transcript.as_mut() {
                p.look_now(now);
            }
            if let Some(c) = self.children.as_mut() {
                c.look_now();
            }
            look = self.look(r, screen, hooks, clock).await;
            own = self.own(r, screen, look.mark, now);
        }
        let (busy, own_turn) = (look.busy(), own == Working);
        let settling = self.settle.observe(busy, own_turn, now);
        let asks = screen.awaiting_approval;
        let status = with_children(own, r.current, asks, busy, settling);
        self.held = (status != own).then_some(own);
        let shown = if own_turn || asks { 0 } else { look.working };
        Verdict {
            status,
            own,
            agents: AgentsRunning {
                working: busy,
                shown,
                command: look.waits && !own_turn && !asks,
            },
        }
    }
}

/// One status task's classifier state (see the module doc).
pub(super) struct StatusClassifier {
    id: Id,
    handle: Arc<PtyHandle>,
    marks: TurnMarks,
    judge: Judge,
    agents: AgentsRunning,
    interactive_agent: bool,
    screen: ScreenTracker,
    /// The CLI's replies are only read from the screen
    /// ([`crate::screen::closing_question`]).
    asks_on_screen: bool,
    /// The last sampled rows, until an idle tick reads the question in them.
    unread_rows: Option<Vec<String>>,
    screen_question: Option<String>,
    /// What this tick's session waits on its owner for.
    waiting: Option<Waiting>,
    family: String,
    seen_rev: Option<u64>,
    /// Re-adopted after a daemon restart: it may be mid-work with no new
    /// input, so its output counts from the first tick ([`Observation::touched`]).
    adopted: bool,
}

/// The CLI families that tell Otto when a turn starts or ends (module docs, 1).
fn reports_turns(family: &str) -> bool {
    matches!(family, "claude" | "codex")
}

impl SessionManager {
    /// How `session`'s working / idle is known: `"turns"` when its agent
    /// reports them, `"screen"` when Otto only sees the terminal go quiet.
    /// `None` for a session that is no agent (a shell, a connection).
    pub fn status_source(&self, session: &Session) -> Option<&'static str> {
        let family = self.cli_family(&session.provider);
        if session.kind != SessionKind::Agent || family == "shell" {
            return None;
        }
        Some(if reports_turns(&family) {
            "turns"
        } else {
            "screen"
        })
    }
}

impl StatusClassifier {
    /// A classifier for `session`'s new process `handle`. A new process starts
    /// with no hook mark (a resume's old turn is not this process's).
    pub fn new(
        manager: &SessionManager,
        session: &Session,
        handle: Arc<PtyHandle>,
        adopted: bool,
    ) -> Self {
        manager.turn_marks.remove(&session.id);
        let family = manager.cli_family(&session.provider);
        let transcript = reports_turns(&family).then(|| {
            let roots = manager.transcript_roots_for(session);
            let pid = handle.pid().filter(|_| family == "claude");
            let record =
                pid.map(|pid| ClaudeRecord::new(roots.claude_dirs(), pid, started_at(&handle)));
            TranscriptProbe {
                record,
                ..TranscriptProbe::new(family.clone(), session.clone(), manager.repo.clone(), roots)
            }
        });
        let children = manager.child_probe(&family, session, &handle, adopted);
        Self {
            id: session.id.clone(),
            handle,
            marks: Arc::clone(&manager.turn_marks),
            judge: Judge::new(&family, transcript, children),
            agents: AgentsRunning::default(),
            interactive_agent: crate::attention::attention_wanted(session) && family != "shell",
            screen: ScreenTracker::default(),
            asks_on_screen: matches!(family.as_str(), "agy" | "grok" | "opencode"),
            unread_rows: None,
            screen_question: None,
            waiting: None,
            family,
            seen_rev: None,
            adopted,
        }
    }

    /// What the session waits on its owner for, as of the last [`Self::next`].
    pub(super) fn waiting(&self) -> Option<&Waiting> {
        self.waiting.as_ref()
    }

    /// The session's child agents, as of the last [`Self::next`].
    pub(super) fn agents(&self) -> AgentsRunning {
        self.agents
    }

    /// An approval dialog, else the question an idle agent ended its turn
    /// with. `own` is its status without its children: the question is open
    /// while they work.
    fn waits_on(&mut self, own: SessionStatus, hook: Option<TurnMark>) -> Option<Waiting> {
        if self.screen.awaiting_approval {
            return Some(Waiting {
                kind: WaitingKind::Approval,
                text: None,
            });
        }
        if !self.interactive_agent || own != SessionStatus::Idle {
            return None;
        }
        if let Some(rows) = self.unread_rows.take() {
            self.screen_question = closing_question(&self.family, &rows);
        }
        let written = self.judge.transcript.as_ref();
        let written = written.and_then(|p| p.question.as_ref());
        let text = match written {
            Some((q, at)) => question_is_current(hook, *at).then(|| q.clone()),
            None => self.screen_question.clone(),
        }?;
        Some(Waiting {
            kind: WaitingKind::Question,
            text: Some(text),
        })
    }

    /// This tick's status for a row that currently reads `current`. Samples
    /// the screen only when new bytes arrived since the last tick (one grid
    /// walk on the blocking pool), and the transcript only when it moved.
    pub async fn next(&mut self, current: SessionStatus) -> SessionStatus {
        let clock = Clock::read();
        let now = clock.now;
        let last_out = self.handle.last_output_at();
        let mut burst = false;
        let rev = self.handle.screen_revision();
        let pty_moved = self.seen_rev != Some(rev);
        if pty_moved {
            self.seen_rev = Some(rev);
            let h = Arc::clone(&self.handle);
            let sample = tokio::task::spawn_blocking(move || h.screen_size_and_rows()).await;
            if let Ok((size, rows)) = sample {
                self.screen.awaiting_approval = self.interactive_agent && awaits_approval(&rows);
                if self.family == "agy" {
                    self.screen.read_agy(&rows);
                }
                let settling = self
                    .handle
                    .last_resize_at()
                    .is_some_and(|t| now.saturating_duration_since(t) < RESIZE_SETTLE);
                let (prints, busy) = screen_prints(&rows);
                burst = self.screen.observe(size, prints, now, settling);
                self.screen.observe_busy(busy, now);
                if self.asks_on_screen && self.interactive_agent {
                    self.unread_rows = Some(rows);
                }
            }
        } else {
            self.screen.quiet_tick();
        }
        let hooks = self.marks.get(&self.id).map(|m| m.clone());
        let hooks = hooks.unwrap_or_default();
        let last_input = self.handle.last_input_at();
        let reading = Reading {
            current,
            moved: pty_moved,
            last_input,
            last_enter: self.handle.last_enter_at(),
            quiet_for: last_out.elapsed(),
            burst,
            touched: self.adopted || last_input.is_some(),
        };
        let judge = &mut self.judge;
        let verdict = judge.decide(&reading, &self.screen, &hooks, clock).await;
        self.agents = verdict.agents;
        self.waiting = self.waits_on(verdict.own, hooks.turn);
        verdict.status
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use otto_core::domain::SessionStatus::{Idle, Running, Working};

    fn obs(current: SessionStatus) -> Observation {
        Observation {
            current,
            turn: None,
            awaiting_approval: false,
            quiet_for: Duration::from_secs(1),
            content_age: None,
            burst: false,
            busy_age: None,
            touched: true,
        }
    }

    #[test]
    fn status_classify_repaint_without_content_change_is_idle() {
        // Bytes every second (a spinner / clock), masked text unchanged.
        let o = Observation {
            content_age: Some(Duration::from_secs(600)),
            ..obs(Idle)
        };
        assert_eq!(classify(&o), Idle);
        assert_eq!(
            classify(&Observation {
                content_age: None,
                ..o
            }),
            Idle
        );
        // A repainting row that WAS working lingers, then lets go.
        let lingering = Observation {
            current: Working,
            content_age: Some(Duration::from_secs(10)),
            ..o
        };
        assert_eq!(classify(&lingering), Working);
        let done = Observation {
            content_age: Some(REPAINT_LINGER),
            ..lingering
        };
        assert_eq!(classify(&done), Idle);
        // No bytes at all: idle after the plain window, no linger.
        let silent = Observation {
            quiet_for: WORKING_WINDOW,
            ..lingering
        };
        assert_eq!(classify(&silent), Idle);
    }

    #[test]
    fn status_classify_confirmed_output_is_working_within_a_tick() {
        let o = Observation {
            content_age: Some(Duration::ZERO),
            burst: true,
            ..obs(Idle)
        };
        assert_eq!(classify(&o), Working);
        assert_eq!(
            classify(&Observation {
                current: Running,
                ..o
            }),
            Working
        );
        // One unconfirmed in-place change does not flip an idle row.
        assert_eq!(classify(&Observation { burst: false, ..o }), Idle);
    }

    #[test]
    fn status_classify_turn_signals_win_over_the_screen() {
        // Closed turn + a moving screen (background-task footer): idle.
        let closed = Observation {
            turn: Some(false),
            content_age: Some(Duration::ZERO),
            burst: true,
            ..obs(Working)
        };
        assert_eq!(classify(&closed), Idle);
        // Open turn + a static screen (a long tool call): working.
        let open = Observation {
            turn: Some(true),
            content_age: Some(Duration::from_secs(300)),
            quiet_for: Duration::from_secs(1),
            ..obs(Idle)
        };
        assert_eq!(classify(&open), Working);
        // ...but not over a silent screen (an interrupt fires no Stop).
        let stale = Observation {
            quiet_for: OPEN_TURN_SILENCE,
            ..open
        };
        assert_eq!(classify(&stale), Idle);
        // ...and not while it waits on an approval prompt.
        let asking = Observation {
            awaiting_approval: true,
            ..open
        };
        assert_eq!(classify(&asking), Idle);
    }

    #[test]
    fn status_classify_approval_wins_over_new_output_and_repaint_linger() {
        for current in [Working, Idle, Running] {
            for turn in [Some(true), None] {
                let repaint = Observation {
                    awaiting_approval: true,
                    turn,
                    touched: true,
                    content_age: Some(Duration::ZERO),
                    burst: true,
                    busy_age: Some(Duration::ZERO),
                    quiet_for: Duration::ZERO,
                    ..obs(current)
                };
                assert_eq!(classify(&repaint), Idle);
                assert_eq!(
                    classify(&Observation {
                        awaiting_approval: false,
                        ..repaint
                    }),
                    Working
                );
            }
        }
    }

    #[test]
    fn status_classify_newer_turn_mark_wins_and_enter_reopens_codex() {
        let now = Instant::now();
        let t0 = now - Duration::from_secs(60);
        let t1 = now - Duration::from_secs(30);
        let closed_hook = TurnMark {
            open: false,
            at: t1,
        };
        let open_file = TurnMark { open: true, at: t0 };
        assert_eq!(
            effective_turn(newer(Some(closed_hook), Some(open_file)), None, false, now),
            Some(false)
        );
        // A later transcript line (a task notification woke the agent).
        let woke = TurnMark {
            open: true,
            at: now,
        };
        assert_eq!(
            effective_turn(newer(Some(closed_hook), Some(woke)), None, false, now),
            Some(true)
        );
        assert_eq!(effective_turn(None, None, false, now), None);
        // Enter after codex's turn-complete: unknown, the screen decides.
        let enter = Some(now - Duration::from_secs(5));
        assert_eq!(effective_turn(Some(closed_hook), enter, true, now), None);
        // Claude announces its next turn itself: Enter does not void Stop.
        assert_eq!(
            effective_turn(Some(closed_hook), enter, false, now),
            Some(false)
        );
        // An open mark nothing renewed for the sweep's bound is stale.
        let old = TurnMark {
            open: true,
            at: now - REAP_UNRESUMABLE_GRACE,
        };
        assert_eq!(effective_turn(Some(old), None, false, now), None);
    }

    #[test]
    fn status_classify_hook_events_mark_turn_boundaries() {
        assert_eq!(claude_hook_turn("UserPromptSubmit"), Some(true));
        assert_eq!(claude_hook_turn("Stop"), Some(false));
        // Mid-turn events (or ones that can race past Stop) say nothing.
        for e in ["PostToolUse", "Notification", "SessionStart", ""] {
            assert_eq!(claude_hook_turn(e), None, "{e}");
        }
    }

    /// (a) Real content, then only a spinner + elapsed counter ticking for two
    /// minutes (an agent thinking with no turn record, e.g. Muse): Working.
    #[test]
    fn status_classify_spinner_after_content_keeps_working() {
        let thinking = Observation {
            content_age: Some(Duration::from_secs(120)),
            busy_age: Some(Duration::from_secs(1)),
            ..obs(Working)
        };
        assert_eq!(classify(&thinking), Working);
        // ...but not on an approval prompt, not once the bytes stop, and not
        // past the cap.
        let asking = Observation {
            awaiting_approval: true,
            ..thinking
        };
        assert_eq!(classify(&asking), Idle);
        let stopped = Observation {
            quiet_for: WORKING_WINDOW,
            ..thinking
        };
        assert_eq!(classify(&stopped), Idle);
        let capped = Observation {
            content_age: Some(BUSY_ANIMATION_CAP),
            ..thinking
        };
        assert_eq!(classify(&capped), Idle);
    }

    /// (b) Real content, then only a wall clock ticking: Idle after ~30 s.
    #[test]
    fn status_classify_clock_after_content_goes_idle() {
        let t0 = Instant::now();
        let mut t = ScreenTracker::default();
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        let mut feed = |text: &str, clock: u64, when: Instant| {
            let rows = vec![format!("{text} · 09:00:{clock:02}"), "> ".to_string()];
            t.observe((80, 2), row_prints(&rows), when, false);
            t.observe_busy(busy_prints(&rows), when);
            (t.changed_at, t.busy_at)
        };
        feed("building", 0, at(0));
        feed("built ok", 1, at(1));
        let mut last = (None, None);
        for s in (2..=40).step_by(2) {
            last = feed("built ok", s, at(s));
        }
        assert_eq!(
            last,
            (Some(at(1)), Some(at(1))),
            "a clock is neither content nor busy"
        );
        let observe = |now: Instant| Observation {
            content_age: last.0.map(|c| now.saturating_duration_since(c)),
            busy_age: last.1.map(|b| now.saturating_duration_since(b)),
            ..obs(Working)
        };
        assert_eq!(classify(&observe(at(20))), Working, "lingers");
        assert_eq!(classify(&observe(at(40))), Idle);
    }

    /// (c) An idle screen where a spinner starts, no content change: Idle.
    #[test]
    fn status_classify_spinner_never_starts_working() {
        let now = Instant::now();
        let mut t = ScreenTracker::default();
        for (i, frame) in ["⠋", "⠙", "⠹", "⠸"].iter().enumerate() {
            let rows = vec![format!("{frame} idle (3s)"), "> ".to_string()];
            let at = now + Duration::from_secs(2 * i as u64);
            assert!(
                !t.observe((80, 2), row_prints(&rows), at, false),
                "no burst"
            );
            t.observe_busy(busy_prints(&rows), at);
        }
        assert!(t.changed_at.is_none() && t.busy_at.is_some());
        let o = Observation {
            busy_age: Some(Duration::ZERO),
            ..obs(Idle)
        };
        assert_eq!(classify(&o), Idle);
    }

    fn prints(rows: &[&str]) -> Vec<u64> {
        row_prints(&rows.iter().map(|r| r.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn status_classify_tracker_debounces_in_place_redraws() {
        let now = Instant::now();
        let mut t = ScreenTracker::default();
        assert!(
            !t.observe((80, 3), prints(&["⠹ a (0s)", "b 10:00", ""]), now, false),
            "baseline"
        );
        assert!(t.changed_at.is_none());
        // Spinner frame + elapsed tick: masked, no change at all.
        assert!(!t.observe((80, 3), prints(&["⠋ a (1s)", "b 10:01", ""]), now, false));
        assert!(!t.observe((80, 3), prints(&["⠙ a (3s)", "b 10:02", ""]), now, false));
        // One row redrawn in place once: changed, not confirmed.
        assert!(!t.observe((80, 3), prints(&["⠙ a (3s)", "c 10:02", ""]), now, false));
        assert!(t.changed_at.is_some());
        // ...a quiet tick in between resets the streak.
        t.quiet_tick();
        assert!(!t.observe((80, 3), prints(&["⠙ a (3s)", "d", ""]), now, false));
        // Same row again on the very next tick: streaming, confirmed.
        assert!(t.observe((80, 3), prints(&["⠙ a (3s)", "de", ""]), now, false));
    }

    #[test]
    fn status_classify_tracker_confirms_appends_and_scrolls_but_not_resizes() {
        let now = Instant::now();
        let mut t = ScreenTracker::default();
        t.observe((80, 3), prints(&["$ make", "", ""]), now, false);
        assert!(
            t.observe((80, 3), prints(&["$ make", "cc a.o", ""]), now, false),
            "append"
        );
        assert!(
            t.observe((80, 3), prints(&["cc a.o", "cc b.o", "cc c.o"]), now, false),
            "scroll"
        );
        // A resize re-wraps the same text: a new baseline, not output.
        assert!(!t.observe((40, 3), prints(&["cc", "a.o", "cc"]), now, false));
    }

    #[test]
    fn status_classify_tracker_ignores_the_redraw_a_resize_provokes() {
        // M5: a pane shrinks and grows back between two ticks (same grid on
        // both samples), and the shell / TUI repaints its screen in frames.
        let now = Instant::now();
        let mut t = ScreenTracker::default();
        t.observe((80, 3), prints(&["$ ls", "a b", "$ "]), now, false);
        let redrawn = || prints(&["a b", "$ ", ""]);
        assert!(
            !t.observe((80, 3), redrawn(), now, true),
            "a repaint inside the settle window is a new baseline"
        );
        assert!(t.changed_at.is_none(), "and never content movement");
        assert!(!t.observe((80, 3), prints(&["1", "2", "3"]), now, true));
        // Settled: real output counts again, against the repainted screen.
        assert!(t.observe((80, 3), prints(&["2", "3", "4"]), now, false));
        // Without the settle flag the same repaint read as output.
        let mut old = ScreenTracker::default();
        old.observe((80, 3), prints(&["$ ls", "a b", "$ "]), now, false);
        assert!(old.observe((80, 3), redrawn(), now, false));
    }

    pub(in crate::manager) async fn probe(family: &str, path: &std::path::Path) -> TranscriptProbe {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        crate::test_tmp::keep_until_exit(dir);
        let session = serde_json::from_value(serde_json::json!({
            "id": "s", "workspace_id": "w", "kind": "agent", "provider": family, "title": "t",
            "status": "idle", "cwd": "/tmp", "created_by": "u", "created_at": "2026-10-11T00:00:00Z",
            "last_active_at": "2026-10-11T00:00:00Z", "archived": false, "meta": {}
        }))
        .unwrap();
        TranscriptProbe {
            path: Some(path.to_path_buf()),
            ..TranscriptProbe::new(
                family.into(),
                session,
                SessionsRepo::new(pool),
                Default::default(),
            )
        }
    }

    /// A Codex session `psid` whose rollout under `sessions` is not found yet.
    pub(in crate::manager) async fn unlocated_codex(
        sessions: &std::path::Path,
        psid: &str,
    ) -> TranscriptProbe {
        let mut p = probe("codex", sessions).await;
        p.path = None;
        p.session.provider_session_id = Some(psid.into());
        p.roots.codex = vec![otto_transcript::roots::Root {
            dir: sessions.to_path_buf(),
            label: "codex".into(),
            kind: otto_transcript::roots::RootKind::Default,
        }];
        p
    }

    /// A terminal whose status is judged every 2 s, on the test's clock.
    pub(in crate::manager) struct Ticks {
        pub judge: Judge,
        pub screen: ScreenTracker,
        pub status: SessionStatus,
        zero: Clock,
        /// The second of the last tick, input and change of the screen.
        pub secs: u64,
        pub input: Option<u64>,
        /// The last key that is not Enter.
        pub key: Option<u64>,
        moved: Option<u64>,
    }

    impl Ticks {
        /// `zero`: second 0 in the files.
        pub fn new(judge: Judge, zero: SystemTime) -> Self {
            Self {
                judge,
                screen: ScreenTracker::default(),
                status: Idle,
                zero: Clock {
                    now: Instant::now() + Duration::from_secs(1),
                    wall: zero,
                },
                secs: 0,
                input: None,
                key: None,
                moved: None,
            }
        }

        /// The tick at second `secs`; `moves`: the screen shows something new.
        pub async fn tick(&mut self, secs: u64, moves: bool) -> Verdict {
            self.secs = secs;
            let now = self.zero.now + Duration::from_secs(secs);
            let instant = |s: u64| self.zero.now + Duration::from_secs(s);
            if moves {
                self.moved = Some(secs);
                self.screen.changed_at = Some(now);
            }
            let reading = Reading {
                current: self.status,
                moved: moves,
                last_input: self.input.max(self.key).map(instant),
                last_enter: self.input.map(instant),
                quiet_for: Duration::from_secs(secs - self.moved.unwrap_or(0)),
                burst: moves,
                touched: self.input.is_some(),
            };
            let clock = Clock {
                now,
                wall: self.zero.wall + Duration::from_secs(secs),
            };
            let hooks = HookMarks::default();
            let v = self.judge.decide(&reading, &self.screen, &hooks, clock);
            let v = v.await;
            self.status = v.status;
            v
        }
    }

    /// The probe reads only what was appended. Codex asks in one append and
    /// closes the turn in a later one that names neither the turn's start nor
    /// the question.
    #[tokio::test]
    async fn transcript_probe_keeps_a_codex_question_asked_before_the_last_append() {
        use std::io::Write;
        let mut f = tempfile::NamedTempFile::new().unwrap();
        let mut p = probe("codex", f.path()).await;
        let clock = Clock::read();
        let mut append = |v: serde_json::Value| writeln!(f, "{v}").unwrap();
        let event = |p: serde_json::Value| serde_json::json!({"type": "event_msg", "payload": p});
        let asked = |p: &TranscriptProbe| p.question.as_ref().map(|(q, _)| q.clone());
        append(event(
            serde_json::json!({"type": "task_started", "turn_id": "t"}),
        ));
        assert!(p.mark(true, clock).await.is_some_and(|m| m.open));
        append(
            serde_json::json!({"type": "response_item", "payload": {"type": "function_call",
            "name": "request_user_input_async",
            "arguments": r#"{"questions":[{"title":"Red or blue?","options":["Red","Blue"]}]}"#}}),
        );
        p.mark(true, clock).await;
        assert_eq!(asked(&p), None, "the turn still runs");
        append(event(
            serde_json::json!({"type": "task_complete", "turn_id": "t",
            "last_agent_message": "I've sent the question."}),
        ));
        assert!(p.mark(true, clock).await.is_some_and(|m| !m.open));
        assert_eq!(asked(&p).as_deref(), Some("Red or blue?"));
        // A line that says nothing about the turn keeps it, the next turn clears it.
        append(event(serde_json::json!({"type": "token_count"})));
        p.mark(true, clock).await;
        assert_eq!(asked(&p).as_deref(), Some("Red or blue?"));
        append(event(
            serde_json::json!({"type": "task_started", "turn_id": "t2"}),
        ));
        p.mark(true, clock).await;
        assert_eq!(asked(&p), None);
    }

    /// A `/clear` hook names Claude's new transcript. Any session can send that
    /// hook, so it says nothing about a Codex one.
    #[tokio::test]
    async fn transcript_probe_follows_a_cleared_session_for_claude_only() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let cleared = HookMarks {
            cleared_to: Some("sid-other".into()),
            ..Default::default()
        };
        for (family, followed) in [("codex", None), ("claude", Some("sid-other"))] {
            let mut p = probe(family, file.path()).await;
            p.heed(&cleared, Instant::now());
            assert_eq!(p.session.provider_session_id.as_deref(), followed);
            assert_eq!(p.path.is_none(), followed.is_some(), "{family}");
        }
    }

    /// Claude's own `/resume` leaves the conversation the row was started with,
    /// which may never get a file. Its agents write beside the other one.
    #[tokio::test]
    async fn agents_started_after_claudes_own_resume_keep_the_session_working() {
        use std::io::Write;
        let config = tempfile::tempdir().unwrap();
        let cwd = std::fs::canonicalize("/tmp").unwrap();
        let project = otto_transcript::roots::encode_cwd(&cwd.to_string_lossy());
        let project = config.path().join("projects").join(project);
        let records = config.path().join("sessions");
        std::fs::create_dir_all(project.join("before/subagents")).unwrap();
        std::fs::create_dir_all(&records).unwrap();
        let clock = Clock::read();
        let stamp = chrono::DateTime::<chrono::Utc>::from(clock.wall).to_rfc3339();
        let line = |role: &str, text: &str, stop: Option<&str>| {
            serde_json::json!({"type": role, "timestamp": stamp, "message":
                {"role": role, "content": [{"type": "text", "text": text}], "stop_reason": stop}})
        };
        let mut parent = std::fs::File::create(project.join("before.jsonl")).unwrap();
        writeln!(parent, "{}", line("user", "go", None)).unwrap();
        writeln!(
            parent,
            "{}",
            line("assistant", "Started.", Some("end_turn"))
        )
        .unwrap();
        let agent = project.join("before/subagents/agent-a1.jsonl");
        std::fs::write(agent, format!("{}\n", line("user", "go", None))).unwrap();

        let mut p = probe("claude", config.path()).await;
        p.path = None;
        p.session.provider_session_id = Some("started-with".into());
        p.roots = otto_transcript::roots::TranscriptRoots::default()
            .with_custom_claude_config_dir("test", config.path());
        let since = clock.wall - Duration::from_secs(60);
        p.record = Some(ClaudeRecord::new(p.roots.claude_dirs(), 42, since));
        let children = ChildProbe::new("claude", p.session.clone(), p.repo.clone(), since, false);
        let mut judge = Judge::new("claude", Some(p), children);
        let reading = Reading {
            current: Idle,
            moved: true,
            last_input: None,
            last_enter: None,
            quiet_for: Duration::ZERO,
            burst: false,
            touched: true,
        };
        let screen = ScreenTracker::default();
        let started = clock.wall.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        for (id, status, agents) in [("started-with", Idle, 0), ("before", Working, 1)] {
            let record = serde_json::json!({"pid": 42, "sessionId": id,
                "startedAt": started.as_millis() as u64});
            std::fs::write(records.join("42.json"), record.to_string()).unwrap();
            let hooks = HookMarks::default();
            let v = judge.decide(&reading, &screen, &hooks, clock).await;
            assert_eq!((v.status, v.agents.shown), (status, agents), "{id}");
        }
    }

    /// The id in that hook becomes a file name: it must not leave the session's
    /// own transcript folder.
    #[tokio::test]
    async fn transcript_probe_opens_no_file_outside_the_project_for_a_cleared_id() {
        let config = tempfile::tempdir().unwrap();
        let cwd = std::fs::canonicalize("/tmp").unwrap();
        let project = otto_transcript::roots::encode_cwd(&cwd.to_string_lossy());
        let projects = config.path().join("projects");
        std::fs::create_dir_all(projects.join(&project)).unwrap();
        let own = projects.join(project).join("sid-new.jsonl");
        std::fs::write(&own, "{}\n").unwrap();
        std::fs::write(projects.join("outside.jsonl"), "{}\n").unwrap();
        let absolute = projects.join("outside").to_string_lossy().into_owned();
        for (id, opened) in [
            ("sid-new", Some(own)),
            ("../outside", None),
            (absolute.as_str(), None),
            ("", None),
        ] {
            let mut p = probe("claude", config.path()).await;
            p.roots = otto_transcript::roots::TranscriptRoots::default()
                .with_custom_claude_config_dir("test", config.path());
            let cleared = HookMarks {
                cleared_to: Some(id.into()),
                ..Default::default()
            };
            p.heed(&cleared, Instant::now());
            p.mark(true, Clock::read()).await;
            assert_eq!(p.path, opened, "{id:?}");
        }
    }

    #[test]
    fn a_question_from_a_transcript_the_agent_left_behind_is_stale() {
        let asked = Instant::now();
        let stop = |after| {
            let at = asked + after;
            Some(TurnMark { open: false, at })
        };
        assert!(question_is_current(None, asked), "a restart: no hook yet");
        assert!(question_is_current(stop(Duration::from_secs(1)), asked));
        // Claude moved to another file: later turns never reach this one.
        assert!(!question_is_current(stop(QUESTION_HOOK_LAG), asked));
    }

    #[test]
    fn status_classify_start_up_output_before_any_input_is_not_work() {
        // A new shell prints its banner and first prompt: confirmed output,
        // but nobody has asked it anything yet.
        let started = Observation {
            burst: true,
            content_age: Some(Duration::ZERO),
            touched: false,
            ..obs(Running)
        };
        assert_eq!(classify(&started), Idle);
        assert_eq!(
            classify(&Observation {
                current: Idle,
                ..started
            }),
            Idle
        );
        // The first input (a typed command, an agent's first message) makes
        // the same output work.
        assert_eq!(
            classify(&Observation {
                touched: true,
                ..started
            }),
            Working
        );
        // A turn signal still wins without input (a hook-driven agent).
        let turn = Observation {
            turn: Some(true),
            ..started
        };
        assert_eq!(classify(&turn), Working);
    }
}
