//! Unattended turns: send one prompt and wait until the thread has SETTLED —
//! no turn, no background work, nothing queued or about to be queued, no
//! pending request, and no busy agent-opened sub-thread anywhere below it.
//! The engines that run an agent with nobody watching (workflow steps, review
//! agents, personal agents) wait here instead of polling.
//!
//! Event-driven: the waiter re-evaluates whenever any watched thread emits
//! (`Live::deadline_changed`, which [`super::emit`] fires for every event).
//! The one timed wait is [`AUTO_TURN_GRACE`] after background work ends with
//! no turn running: Claude and Codex start a turn of their own then.

use std::collections::HashSet;
use std::pin::Pin;

use otto_agent_run::step::StepEvent;
use otto_core::agent_runtime::{
    ApprovalDecision, Attention, AttentionKind, AttentionVia, ChildOpener, QuestionAnswer,
    RequestKind, SubThreadUse, ThreadTokenUsage, TurnTokenUsage,
};
use otto_core::cancel_signal::CancelSignal;

use super::*;

/// How long a thread whose background work ended may take to start the
/// agent's own follow-up turn before it counts as settled.
pub const AUTO_TURN_GRACE: Duration = Duration::from_secs(10);
/// An engine thread's provider could not resume its conversation: the step
/// fails rather than going on with an agent that remembers nothing.
pub const RESUME_REFUSED: &str = "the agent could not resume its earlier conversation";
tokio::task_local! {
    /// [`TurnOpts::exact_resume`] of the prompt being sent.
    static EXACT_RESUME: bool;
}
/// Only background work ran for this long: the agent is asked whether it still
/// needs it, then again after twice the time, and so on. It decides.
pub const BACKGROUND_ASK: Duration = Duration::from_secs(45 * 60);
/// How that question ends. The turn it starts is not the step's answer.
const BACKGROUND_QUESTION: &str =
    "If you need its result, end your turn and you are woken when it ends. If not, stop it now.";

pub(super) fn exact_resume() -> bool {
    EXACT_RESUME.try_with(|exact| *exact).unwrap_or(false)
}

/// The turn `item` started by asking [`BACKGROUND_QUESTION`].
pub(super) fn background_question(item: &TurnItem) -> Option<&Id> {
    match &item.kind {
        TurnItemKind::UserMessage { text, .. } if text.ends_with(BACKGROUND_QUESTION) => {
            item.turn_id.as_ref()
        }
        _ => None,
    }
}

const ACTIVITY_INTERVAL: Duration = Duration::from_secs(5);
const ACTIVE_STREAM_WINDOW: Duration = Duration::from_secs(120);

/// A command or tool an agent waits for.
#[derive(Debug, Clone)]
pub struct OpenWork {
    /// `None`: a shell command.
    pub tool: Option<String>,
    /// The command, or the tool's input; known secrets are masked.
    pub what: String,
    /// What it printed so far, when the provider passes it on.
    pub output: Option<String>,
    pub since: chrono::DateTime<chrono::Utc>,
}

/// How a wait may end early.
#[derive(Clone)]
pub struct TurnOpts {
    pub cancel: CancelSignal,
    /// The step's hard budget (an unanswered wait included).
    pub deadline: Option<Duration>,
    /// No provider progress for this long ends the wait, except while a
    /// request waits on a person or a tool or background work runs.
    pub no_progress: Option<Duration>,
    /// [`BACKGROUND_ASK`]; `None`: the caller looks after background work.
    pub background_ask: Option<Duration>,
    /// A pre-admitted machine place for the spawn this turn may need (a
    /// dormant or closed thread respawning); claimed by the spawn.
    pub permit: Option<String>,
    /// The prompt is for an agent that remembers: refuse it, as for an engine
    /// thread, when the provider lost the conversation.
    pub exact_resume: bool,
}

impl TurnOpts {
    pub fn new(cancel: CancelSignal) -> Self {
        Self {
            cancel,
            deadline: None,
            no_progress: None,
            background_ask: Some(BACKGROUND_ASK),
            permit: None,
            exact_resume: false,
        }
    }
}

/// How many running turns [`AgentRuntime::run_turn_when_free`] waits out
/// before it gives up with "a turn is already running".
const BUSY_WAITS: u32 = 3;

/// Why [`AgentRuntime::await_settled`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Settled,
    Cancelled,
    Deadline,
    NoProgress,
    /// The sub-thread reply loop guard held a reply back: a person must send it.
    LoopGuard,
    /// A daemon restart cut the thread's turn off (it was not held).
    ServerRestart,
}

/// What the thread did between `start_ordinal` and settle.
#[derive(Debug, Clone)]
pub struct SettledTurn {
    pub ended: Ended,
    /// The last turn's status (`None` when no turn ran).
    pub turn_status: Option<ProviderTurnStatus>,
    pub failure: Option<ProviderFailure>,
    /// The newest turn's top-level answer that is not empty.
    pub answer: String,
    /// A person's message ran as a turn of its own after the waited-for
    /// turn (`start_ordinal + 1`), so `answer` may reply to them. A steer
    /// joins the running turn; a sub-thread's reply waking the thread and
    /// the agent's own turn are not a person's.
    pub person_turn: bool,
    pub start_ordinal: u32,
    pub turns: u32,
    pub usage: TurnTokenUsage,
    pub sub_threads: Vec<SubThreadUse>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context_usage: Option<ThreadTokenUsage>,
    /// What waited on a person when the wait ended (a deadline's message).
    pub waited_on: Option<String>,
}

/// `meta` key: the turn a daemon restart cut off on an engine thread that
/// was not held, or whose background work it killed (`recover_excluding`).
/// Persisted, so a second restart before the step resumes still reads it.
pub const RESTART_CUT_KEY: &str = "restart_cut_turn";

/// The latest turn above `since` is the one a restart cut off.
fn restart_cut(st: &State, since: u32) -> bool {
    let Some(cut) = st
        .session
        .meta
        .as_ref()
        .and_then(|m| m.get(RESTART_CUT_KEY))
        .and_then(|v| v.as_str())
    else {
        return false;
    };
    st.proj
        .turns
        .values()
        .max_by_key(|t| t.ordinal)
        .is_some_and(|t| t.ordinal > since && t.id == cut)
}

/// What a pending approval asks ([`AgentRuntime::asked`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Asked {
    /// The tool and its input: exactly what runs when it is allowed. `None`
    /// when the provider does not give both. The input may hold a secret:
    /// never store or show it.
    pub call: Option<(String, serde_json::Value)>,
    /// All of it, for a person to read; secrets the thread knows are masked.
    pub shown: String,
    /// It holds a secret the thread knows.
    pub secret: bool,
    /// Why the provider asks, in its own words.
    pub reason: Option<String>,
}

/// A tool call in words: the whole command, or the tool and what it is given.
fn call_text(tool: &str, input: &serde_json::Value) -> String {
    match (input["command"].as_str(), input["file_path"].as_str()) {
        (Some(command), _) => command.to_string(),
        (None, Some(path)) => format!("{tool} {path}"),
        _ => format!("{tool} {input:#}"),
    }
}

/// One request waiting on a person: `(thread, request)` and what to show.
struct Wait {
    key: (Id, Id),
    attention: Attention,
}

/// One evaluation of a thread and its open agent-opened descendants.
#[derive(Default)]
struct Look {
    turn: bool,
    dispatching: bool,
    background: bool,
    /// A turn here or below runs a tool.
    tool: bool,
    /// A queued message that will go out (not one held by the loop guard).
    ready_queue: bool,
    held_wake: bool,
    pending_wakes: bool,
    pending: bool,
    closed: bool,
    last_activity: Option<Instant>,
    background_ended: Option<Instant>,
    descendants_busy: bool,
    /// A sub-thread below runs background work with no turn of its own.
    background_below: bool,
    turn_below: bool,
    waits: Vec<Wait>,
    descendants: Vec<(Id, Arc<Live>)>,
    /// The step's sub-agents (`Subagent` items of its turns), by start.
    subagents: Vec<otto_core::workflows::SubagentActivity>,
}

impl Look {
    /// Nothing runs, waits or is about to start, a held reply aside.
    fn quiet(&self, now: Instant) -> bool {
        !self.turn
            && !self.background
            && !self.ready_queue
            && !self.pending_wakes
            && !self.pending
            && !self.descendants_busy
            && self
                .background_ended
                .is_none_or(|t| now >= t + AUTO_TURN_GRACE)
    }

    fn settled(&self, now: Instant) -> bool {
        self.quiet(now) && !self.held_wake
    }
}

/// A request's question or prompt, as the run shows it.
fn request_text(st: &State, r: &RuntimeRequest) -> (AttentionKind, String) {
    if matches!(r.kind, RequestKind::Question | RequestKind::McpElicitation) {
        let q = r
            .question_title
            .clone()
            .or_else(|| r.questions.first().map(|q| q.prompt.clone()))
            .unwrap_or_default();
        return (AttentionKind::Question, format!("asks: {}", q.trim()));
    }
    let prompt = st
        .proj
        .request_items
        .get(&r.id)
        .and_then(|i| st.proj.items.get(i))
        .and_then(|i| match &i.kind {
            TurnItemKind::ApprovalRequest { prompt, reason, .. } => {
                prompt.clone().or_else(|| reason.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| format!("{:?}", r.kind).to_lowercase());
    (
        AttentionKind::Approval,
        format!("wants approval: {}", prompt.trim()),
    )
}

/// What a person answered, in words.
fn answer_text(r: &RuntimeRequest) -> Option<String> {
    if let Some(answers) = &r.answers {
        let mut out = String::with_capacity(answers.len() * 48);
        for (idx, a) in answers.iter().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            let qid = match a {
                QuestionAnswer::Single { question_id, .. }
                | QuestionAnswer::Multi { question_id, .. }
                | QuestionAnswer::Text { question_id, .. } => question_id,
            };
            let q = r.questions.iter().find(|q| &q.id == qid);
            out.push_str(q.map_or(qid.as_str(), |q| q.prompt.trim()));
            out.push_str(": ");
            match a {
                QuestionAnswer::Single { value, .. } => out.push_str(value),
                QuestionAnswer::Text { text, .. } => out.push_str(text),
                QuestionAnswer::Multi { values, .. } => {
                    for (j, val) in values.iter().enumerate() {
                        if j > 0 {
                            out.push_str(", ");
                        }
                        out.push_str(val);
                    }
                }
            }
        }
        return Some(out);
    }
    r.decision.map(|d| {
        match d {
            ApprovalDecision::Accept => "approved",
            ApprovalDecision::AcceptForSession => "approved for the session",
            ApprovalDecision::AcceptAlways => "approved always",
            ApprovalDecision::Decline | ApprovalDecision::DeclineAlways => "declined",
            ApprovalDecision::Cancel => "canceled",
        }
        .to_string()
    })
}

/// Whether `st` has something queued that will go out on its own
/// ([`super::drain`]'s rule), and whether the loop guard holds a reply.
fn queue_state(st: &State) -> (bool, bool) {
    let held = st
        .proj
        .queue
        .iter()
        .any(|q| q.error.as_deref().is_some_and(loop_guard::is_paused_queued));
    let mut ready = st.proj.queue.iter().filter(|q| q.error.is_none());
    let goes_out = if st.proc.is_none() {
        ready.any(|q| q.wake.is_none())
    } else {
        ready.next().is_some()
    };
    (goes_out, held)
}

fn wait_of(st: &State, r: &RuntimeRequest, thread: &Id) -> Wait {
    let (kind, text) = request_text(st, r);
    let mut a = Attention::new(kind, &text, r.created_at);
    if kind == AttentionKind::Approval {
        a.via = Some(AttentionVia::Provider);
    }
    a.thread_id = Some(thread.clone());
    a.request_id = Some(r.id.clone());
    Wait {
        key: (thread.clone(), r.id.clone()),
        attention: a,
    }
}

impl AgentRuntime {
    /// Send `req` as a new turn and wait until the thread settles. Refused
    /// (409) while a turn runs: an unattended caller never queues.
    pub async fn run_turn(
        &self,
        id: &Id,
        req: &RuntimePromptReq,
        opts: TurnOpts,
        on: impl FnMut(StepEvent) + Send,
    ) -> Result<SettledTurn> {
        let since = {
            let live = self.live(id).await?;
            let st = live.lock();
            if st.turn.is_some() {
                return Err(Error::Conflict(TURN_RUNNING.into()));
            }
            if let Some(key) = &opts.permit {
                *live.permit.lock().unwrap_or_else(|e| e.into_inner()) = Some(key.clone());
            }
            st.proj.next_turn_ordinal
        };
        let sent = otto_core::heap(|| self.prompt_with(id, req));
        EXACT_RESUME.scope(opts.exact_resume, sent).await?;
        otto_core::heap(|| self.settle(id, since, opts, on, true)).await
    }

    /// [`Self::run_turn`] for a caller that owns the thread but shares it
    /// with a person: a turn already running (a person's steer that began
    /// just as the caller's last turn ended) is waited out — its events go
    /// to `on` — and the prompt is sent after it, up to [`BUSY_WAITS`]
    /// times, instead of the caller failing on "a turn is already running".
    /// A wait that ends any other way (cancel, deadline…) is returned as is.
    pub async fn run_turn_when_free(
        &self,
        id: &Id,
        req: &RuntimePromptReq,
        opts: TurnOpts,
        mut on: impl FnMut(StepEvent) + Send,
    ) -> Result<SettledTurn> {
        let mut waits = 0;
        loop {
            match self.run_turn(id, req, opts.clone(), &mut on).await {
                Err(Error::Conflict(m)) if m == TURN_RUNNING && waits < BUSY_WAITS => {
                    waits += 1;
                    let since = self.live(id).await?.lock().proj.next_turn_ordinal;
                    let busy = otto_core::heap(|| {
                        self.settle(id, since.saturating_sub(1), opts.clone(), &mut on, false)
                    })
                    .await?;
                    if busy.ended != Ended::Settled {
                        return Ok(busy);
                    }
                }
                other => return other,
            }
        }
    }

    /// Wait until the thread settles; usage and turns count every turn with
    /// an ordinal above `since`. Emits `Working` / `Finishing` as the turn
    /// runs and ends, `NeedsYou` for each request waiting on a person (a
    /// request already pending on entry too) and `Resumed` when it clears.
    pub async fn await_settled(
        &self,
        id: &Id,
        since: u32,
        opts: TurnOpts,
        on: impl FnMut(StepEvent) + Send,
    ) -> Result<SettledTurn> {
        self.settle(id, since, opts, on, false).await
    }

    /// `first_send`: a new turn must report Working once, even if a
    /// fast provider already completed by the first evaluation.
    async fn settle(
        &self,
        id: &Id,
        since: u32,
        opts: TurnOpts,
        mut on: impl FnMut(StepEvent) + Send,
        mut first_send: bool,
    ) -> Result<SettledTurn> {
        let started = Instant::now();
        let mut working = None;
        let root = self.live(id).await?;
        self.card_swarm_members(&root).await;
        let mut descendants: Vec<(Id, Arc<Live>)> = Vec::new();
        let mut reported: Vec<Wait> = Vec::new();
        let mut shown = Vec::new();
        let mut last_report: Option<(Instant, Instant)> = None;
        let mut sideband_after: Option<u64> = None;
        let mut background_since: Option<Instant> = None;
        let mut asked = 0u32;
        let ended = loop {
            if restart_cut(&root.lock(), since) {
                break Ended::ServerRestart;
            }
            // Arm every wake BEFORE looking, so an event in between is not lost.
            let watched: Vec<Arc<Live>> = std::iter::once(Arc::clone(&root))
                .chain(descendants.iter().map(|(_, l)| Arc::clone(l)))
                .collect();
            let mut wakes: Vec<Pin<Box<tokio::sync::futures::Notified<'_>>>> = watched
                .iter()
                .map(|l| {
                    let mut n = Box::pin(l.deadline_changed.notified());
                    n.as_mut().enable();
                    n
                })
                .collect();
            let mut look = self.look(id, &root, since);
            let ids = |d: &[(Id, Arc<Live>)]| d.iter().map(|(i, _)| i.clone()).collect::<Vec<_>>();
            if ids(&look.descendants) != ids(&descendants) {
                descendants = look.descendants;
                continue;
            }
            let now = Instant::now();
            let waiting = !look.waits.is_empty();
            // A detached holder can only carry on with a message that
            // reached its stdin. A pending handshake or setting change
            // still needs this daemon to release the input. Keep watching
            // cancellation and deadlines in the meantime.
            if first_send && !look.dispatching {
                on(StepEvent::Working);
                working = Some(true);
                first_send = false;
            }
            // Subagent changes are reported immediately. Other progress is
            // coalesced, including the final update in a burst.
            let mut heartbeat_due = look
                .last_activity
                .and_then(|at| match last_report {
                    None => Some(now),
                    Some((reported_activity, sent_at)) if at > reported_activity => {
                        Some(sent_at + ACTIVITY_INTERVAL)
                    }
                    _ => None,
                })
                .filter(|_| !waiting && !first_send);
            let rows_changed = look.subagents != shown;
            if !waiting && !first_send && (rows_changed || heartbeat_due.is_some_and(|t| t <= now))
            {
                shown = std::mem::take(&mut look.subagents);
                let mut activity = sub_activity(&shown);
                if !rows_changed && activity.pending_tasks == 0 {
                    activity.phase = if look.turn { "Working" } else { "Finishing" }.into();
                }
                activity.last_progress_at = Some(activity.updated_at);
                activity.live = live_of(&root.lock(), since, look.turn);
                on(StepEvent::Activity(activity));
                last_report = look.last_activity.map(|at| (at, now));
                heartbeat_due = None;
            }
            // Requests waiting on a person: new ones first, then cleared ones.
            for w in &look.waits {
                if !reported.iter().any(|r| r.key == w.key) {
                    on(StepEvent::NeedsYou(w.attention.clone()));
                }
            }
            for gone in reported
                .iter()
                .filter(|r| !look.waits.iter().any(|w| w.key == r.key))
            {
                let (answer, by) = self.resolution(&gone.key).await;
                on(StepEvent::Resumed {
                    request_id: Some(gone.key.1.clone()),
                    answer,
                    by,
                });
            }
            reported = std::mem::take(&mut look.waits);
            if look.closed {
                break Ended::Settled;
            }
            let busy_turn = look.turn;
            if !first_send && working != Some(busy_turn) {
                if busy_turn {
                    on(StepEvent::Working);
                } else if working.is_some() && !look.settled(now) {
                    on(StepEvent::Finishing);
                }
                working = Some(busy_turn);
            }
            if look.settled(now) {
                // An ACP sideband may still report background work late: one
                // synchronous poll after the last event, then look again.
                let seq = root.lock().session.last_sequence;
                if sideband_after != Some(seq) {
                    sideband_after = Some(seq);
                    if poll_driver_sideband(&self.inner, &root, None).await
                        || root.lock().session.last_sequence != seq
                    {
                        continue;
                    }
                }
                break Ended::Settled;
            }
            if look.held_wake && look.quiet(now) {
                break Ended::LoopGuard;
            }
            if opts.cancel.is_cancelled() {
                break Ended::Cancelled;
            }
            let background = look.background || look.background_below;
            let alone =
                background && !waiting && !(look.turn || look.turn_below || look.ready_queue);
            background_since = alone.then(|| background_since.unwrap_or(now));
            asked = if background { asked } else { 0 };
            let ask_at = opts
                .background_ask
                .map(|d| d.saturating_mul(1 << asked.min(16)))
                .and_then(|d| background_since?.checked_add(d));
            let mut next: Vec<(Instant, Ended)> = Vec::new();
            if let Some(d) = opts.deadline {
                next.push((started + d, Ended::Deadline));
            }
            if let (Some(d), Some(at), false) = (
                opts.no_progress,
                look.last_activity,
                look.pending || background || waiting || look.tool,
            ) {
                next.push((at + d, Ended::NoProgress));
            }
            // Only a wake-up: once past, the grace is `settled`'s to judge,
            // and it must not hide a limit that is due behind it.
            if let Some(t) = look.background_ended.map(|t| t + AUTO_TURN_GRACE) {
                if t > now {
                    next.push((t, Ended::Settled));
                }
            }
            next.sort_by_key(|(t, _)| *t);
            if let Some((_, e)) = next.first().filter(|(t, _)| *t <= now) {
                break *e;
            }
            if ask_at.is_some_and(|t| t <= now) {
                // Not sent (its own turn began, no process): the same time again.
                asked += u32::from(self.ask_about_background(id, &watched).await);
                background_since = None;
                continue;
            }
            let timer = next
                .first()
                .map(|(t, _)| *t)
                .into_iter()
                .chain(heartbeat_due)
                .chain(ask_at)
                .min();
            tokio::select! {
                _ = futures_util::future::select_all(wakes.iter_mut().map(|w| w.as_mut())) => {}
                _ = opts.cancel.cancelled() => {}
                _ = async {
                    match timer {
                        Some(t) => tokio::time::sleep_until(t.into()).await,
                        None => std::future::pending().await,
                    }
                } => {}
            }
        };
        match ended {
            Ended::Settled | Ended::LoopGuard | Ended::ServerRestart => {}
            _ => {
                let _ = self.interrupt(id).await;
            }
        }
        let waited_on = reported.first().map(|w| w.attention.text.clone());
        let mut out = self.settled_turn(&root, since, ended);
        out.waited_on = waited_on;
        out.sub_threads = self.sub_thread_use(id).await;
        Ok(out)
    }

    /// Asks the step's agent about the background work left in `family` (its
    /// thread and the ones below); whether the question went out.
    async fn ask_about_background(&self, id: &Id, family: &[Arc<Live>]) -> bool {
        let now = Utc::now();
        let mut text = String::new();
        for live in family {
            for t in live
                .lock()
                .session
                .background_tasks
                .iter()
                .filter(|t| !t.stopping)
            {
                let minutes = (now - t.started_at).num_minutes();
                text += &format!("`{}` still runs since {minutes} min.\n", t.label);
            }
        }
        if text.is_empty() {
            return false;
        }
        let req = RuntimePromptReq::of(&(text + BACKGROUND_QUESTION));
        let sent = otto_core::heap(|| self.prompt_with(id, &req)).await;
        if let Err(e) = &sent {
            tracing::debug!(session = %id, "not asked about its background work: {e}");
        }
        sent.is_ok()
    }

    /// The thread and its open agent-opened descendants, as they are now.
    fn look(&self, id: &Id, root: &Arc<Live>, since: u32) -> Look {
        let mut look = Look::default();
        {
            let st = root.lock();
            look.subagents = subagents(&st.proj, since);
            look.closed = st.session.status == RuntimeSessionStatus::Closed;
            look.turn = st.turn.is_some() || st.starting > 0;
            look.dispatching = st.turn.is_some()
                && st
                    .proc
                    .as_ref()
                    .is_some_and(|p| p.driver.pending_dispatch().is_some());
            look.background = !st.session.background_tasks.is_empty();
            look.tool = silence::busy(&st);
            (look.ready_queue, look.held_wake) = queue_state(&st);
            look.pending = has_pending(&st);
            look.last_activity = Some(st.last_provider_activity());
            look.background_ended = st.background_ended_idle_at;
            for r in st.proj.requests.values() {
                if r.status == RuntimeRequestStatus::Pending {
                    look.waits.push(wait_of(&st, r, id));
                }
            }
        }
        look.pending_wakes = !root.pending_wakes().is_empty();
        // Open threads by opener (agent-opened only), then the tree under `id`.
        let mut by_opener: HashMap<Id, Vec<(Id, Arc<Live>)>> = HashMap::new();
        let all: Vec<(Id, Arc<Live>)> = self
            .inner
            .live
            .iter()
            .map(|e| (e.key().clone(), Arc::clone(e.value())))
            .collect();
        for (cid, l) in all {
            let (of, group) = {
                let st = l.lock();
                (st.session.child_of(), st.session.parent_id.clone())
            };
            if let Some(of) = of.filter(|o| o.by == ChildOpener::Agent) {
                // Its opener was closed and left memory: a member of the
                // group `id` leads (a step's thread) still counts below it.
                let gone = !self.inner.live.contains_key(&of.id);
                let opener = if gone && group.as_ref() == Some(id) {
                    id.clone()
                } else {
                    of.id
                };
                by_opener.entry(opener).or_default().push((cid, l));
            }
        }
        let mut frontier = vec![(id.clone(), Arc::clone(root))];
        let mut seen: HashSet<Id> = HashSet::from([id.clone()]);
        while let Some((opener, opener_live)) = frontier.pop() {
            let opener_idle = {
                let st = opener_live.lock();
                st.turn.is_none() && !queue_state(&st).0
            } && opener_live.pending_wakes().is_empty();
            let mut kids = by_opener.remove(&opener).unwrap_or_default();
            kids.sort_by(|a, b| a.0.cmp(&b.0));
            for (cid, l) in kids {
                if !seen.insert(cid.clone()) {
                    continue;
                }
                {
                    let st = l.lock();
                    // A closed sub-thread may still have open ones below it.
                    if st.session.status == RuntimeSessionStatus::Closed {
                        drop(st);
                        frontier.push((cid, l));
                        continue;
                    }
                    let (ready, held) = queue_state(&st);
                    let turn = st.turn.is_some() || st.starting > 0;
                    let background = !st.session.background_tasks.is_empty();
                    if turn || background || ready || has_pending(&st) {
                        look.descendants_busy = true;
                    }
                    look.background_below |= background && !turn;
                    look.turn_below |= turn;
                    look.held_wake |= held;
                    look.tool |= silence::busy(&st);
                    look.last_activity = look.last_activity.max(Some(st.last_provider_activity()));
                    look.background_ended = look.background_ended.max(st.background_ended_idle_at);
                    // A sub-thread's question goes to its opener's agent first:
                    // it needs a person only when that agent left it pending.
                    for r in st.proj.requests.values() {
                        if r.status != RuntimeRequestStatus::Pending {
                            continue;
                        }
                        let question = r.kind == RequestKind::Question && !r.for_person;
                        if !question || opener_idle {
                            look.waits.push(wait_of(&st, r, &cid));
                        }
                    }
                }
                if !l.pending_wakes().is_empty() {
                    look.descendants_busy = true;
                }
                look.descendants.push((cid.clone(), Arc::clone(&l)));
                frontier.push((cid, l));
            }
        }
        look
    }

    /// The answer and who gave it for a request that is no longer pending.
    async fn resolution(&self, key: &(Id, Id)) -> (Option<String>, Option<Id>) {
        let Ok(live) = self.live(&key.0).await else {
            return (None, None);
        };
        let st = live.lock();
        st.proj
            .requests
            .get(&key.1)
            .map(|r| (answer_text(r), r.resolved_by.clone()))
            .unwrap_or_default()
    }

    /// One snapshot of what the turns above `since` did.
    fn settled_turn(&self, live: &Arc<Live>, since: u32, ended: Ended) -> SettledTurn {
        let st = live.lock();
        let mut turns: Vec<&ProviderTurn> = st
            .proj
            .turns
            .values()
            .filter(|t| t.ordinal > since)
            .collect();
        turns.sort_by_key(|t| t.ordinal);
        let mut usage = TurnTokenUsage::default();
        for t in &turns {
            if let Some(u) = &t.turn_token_usage {
                usage.add(u);
            }
        }
        // What it said about its background work is no answer of the step.
        let asked: Vec<&Id> = st
            .proj
            .items
            .values()
            .filter_map(background_question)
            .collect();
        let work: Vec<&ProviderTurn> = turns
            .iter()
            .copied()
            .filter(|t| !asked.contains(&&t.id))
            .collect();
        let last = work.last().copied();
        let failure = last.and_then(|t| {
            st.proj
                .items
                .get(&format!("{}:error", t.id))
                .and_then(|i| match &i.kind {
                    TurnItemKind::Error { failure } => Some(failure.clone()),
                    _ => None,
                })
        });
        let answer_of = |t: &ProviderTurn| {
            let mut items: Vec<&TurnItem> = st
                .proj
                .items
                .values()
                .filter(|i| i.turn_id.as_ref() == Some(&t.id) && i.parent_item_id.is_none())
                .collect();
            items.sort_by_key(|i| i.ordinal);
            items
                .iter()
                .filter_map(|i| match &i.kind {
                    TurnItemKind::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                        Some(text.as_str())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        let answer = work
            .iter()
            .rev()
            .map(|t| answer_of(t))
            .find(|a| !a.is_empty())
            .unwrap_or_default();
        let wakes = live.wake_turns.lock().unwrap_or_else(|e| e.into_inner());
        let person_turn = work
            .iter()
            .any(|t| t.ordinal > since + 1 && t.origin.is_user() && !wakes.contains(&t.id));
        SettledTurn {
            ended,
            turn_status: last.map(|t| t.status),
            failure,
            answer,
            person_turn,
            start_ordinal: since,
            turns: turns.len() as u32,
            usage,
            sub_threads: Vec::new(),
            model: last
                .and_then(|t| t.model.clone())
                .or(st.session.model.clone()),
            effort: last
                .and_then(|t| t.effort.clone())
                .or(st.session.effort.clone()),
            context_usage: st
                .proj
                .thread
                .as_ref()
                .and_then(|t| t.context_usage.clone()),
            waited_on: None,
        }
    }

    /// Every thread an agent of `id`'s group opened below it (closed ones
    /// too), with the usage of all its turns.
    async fn sub_thread_use(&self, id: &Id) -> Vec<SubThreadUse> {
        let Ok(rows) = self.linked(id).await else {
            return Vec::new();
        };
        // Sub-threads an agent removed before the step settled: their record
        // stays on the thread that opened them (`otto.thread_close remove`).
        let mut out: Vec<SubThreadUse> = rows
            .iter()
            .filter_map(|s| {
                s.meta
                    .as_ref()?
                    .get(peers::REMOVED_CHILDREN_META_KEY)?
                    .as_array()
            })
            .flatten()
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
            .collect();
        for s in rows.into_iter().filter(|s| &s.id != id) {
            if s.child_of().is_none_or(|o| o.by != ChildOpener::Agent) {
                continue;
            }
            let mut usage = TurnTokenUsage::default();
            if let Ok(entities) = self.inner.repo.entities(&s.id).await {
                for e in entities.into_iter().filter(|e| e.kind == K_TURN) {
                    if let Ok(t) = serde_json::from_value::<ProviderTurn>(e.payload) {
                        if let Some(u) = &t.turn_token_usage {
                            usage.add(u);
                        }
                    }
                }
            }
            out.push(SubThreadUse {
                id: s.id.clone(),
                provider: s.provider.as_str().to_string(),
                model: s.model.clone(),
                title: Some(s.title.clone()),
                status: s
                    .last_turn_status
                    .map_or("idle", |o| match o {
                        otto_core::agent_runtime::TurnOutcome::Completed => "completed",
                        otto_core::agent_runtime::TurnOutcome::Failed => "failed",
                        otto_core::agent_runtime::TurnOutcome::Interrupted => "interrupted",
                    })
                    .to_string(),
                usage,
            });
        }
        out
    }

    /// Record who is about to answer `request_id` (a person's user id, or
    /// `thread:<id>` for a parent agent): the resolved request carries it as
    /// `resolved_by`, so a step's run can say who answered.
    pub async fn note_resolver(&self, id: &Id, request_id: &str, by: &str) {
        if let Ok(live) = self.live(id).await {
            live.resolvers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(request_id.to_string(), by.to_string());
        }
    }

    /// Whether the thread's agent process runs (a turn needs no spawn).
    pub async fn has_process(&self, id: &Id) -> Result<bool> {
        Ok(self.live(id).await?.lock().proc.is_some())
    }

    /// Whether the current turn reports an executing foreground tool command.
    /// An idle watchdog can defer its nudge while the hard deadline still applies.
    pub async fn foreground_command_running(&self, id: &Id) -> Result<bool> {
        let live = self.live(id).await?;
        let state = live.lock();
        Ok(state.turn.as_ref().is_some_and(|turn| {
            state.proj.items.values().any(|item| {
                item.turn_id.as_ref() == Some(&turn.id)
                    && item.status == TurnItemStatus::Running
                    && matches!(item.kind, TurnItemKind::CommandExecution { .. })
            })
        }))
    }

    /// The agent process of `id`, and the command or tool its turn has waited
    /// for longest (work it left in the background when there is no other).
    pub async fn open_work(&self, id: &Id) -> Result<(Option<u32>, Option<OpenWork>)> {
        let live = self.live(id).await?;
        let st = live.lock();
        let Some(proc) = st.proc.as_ref() else {
            return Ok((None, None));
        };
        let turn = st.turn.as_ref().map(|t| &t.id);
        let tool = (st.proj.items.values())
            .filter(|i| i.turn_id.as_ref() == turn && i.status == TurnItemStatus::Running)
            .filter_map(|i| {
                let (tool, what, output) = match &i.kind {
                    TurnItemKind::CommandExecution { input, output, .. } => {
                        (None, input.clone(), output.clone())
                    }
                    TurnItemKind::DynamicTool {
                        tool_name,
                        input,
                        output,
                        ..
                    } => (Some(tool_name.clone()), input.to_string(), output.clone()),
                    _ => return None,
                };
                Some(OpenWork {
                    tool,
                    what,
                    output,
                    since: i.started_at.unwrap_or(i.updated_at),
                })
            })
            .min_by_key(|w| w.since);
        // Beside a turn that works it is nothing the agent waits for.
        let background = || {
            if turn.is_some() {
                return None;
            }
            let tasks = st.session.background_tasks.iter();
            let task = tasks.min_by_key(|t| t.started_at)?;
            Some(OpenWork {
                tool: (task.kind != "command").then(|| task.kind.clone()),
                what: task.label.clone(),
                output: None,
                since: task.started_at,
            })
        };
        let mut work = tool.or_else(background);
        if let Some(work) = &mut work {
            mask::mask_str(&mut work.what, &st.secrets);
            mask::mask_opt(&mut work.output, &st.secrets);
        }
        Ok((Some(proc.pid), work))
    }

    /// What pending approval `request_id` asks; `None` when it is no longer
    /// pending.
    pub async fn asked(&self, id: &Id, request_id: &str) -> Option<Asked> {
        let live = self.live(id).await.ok()?;
        let st = live.lock();
        (st.proj.requests.get(request_id)).filter(|r| r.status == RuntimeRequestStatus::Pending)?;
        let item = (st.proj.request_items.get(request_id)).and_then(|i| st.proj.items.get(i))?;
        let TurnItemKind::ApprovalRequest { prompt, reason, .. } = &item.kind else {
            return None;
        };
        let call = st.proc.as_ref().and_then(|proc| {
            let native = proc.request_ids.native(request_id).ok()?;
            let (tool, input) = proc.driver.asked_call(native)?;
            Some((tool.to_string(), input.clone()))
        });
        let text = match &call {
            Some((tool, input)) => call_text(tool, input),
            None => prompt.clone().or(item.title.clone()).unwrap_or_default(),
        };
        let mut shown = text.clone();
        mask::mask_str(&mut shown, &st.secrets);
        let mut reason = reason.clone();
        mask::mask_opt(&mut reason, &st.secrets);
        Some(Asked {
            call,
            secret: shown != text,
            shown,
            reason,
        })
    }

    /// Whether this thread or an open descendant has active work. A streaming
    /// item counts only while the thread has shown recent progress.
    pub async fn turn_has_active_work(&self, id: &Id) -> Result<bool> {
        let live = self.live(id).await?;
        self.card_swarm_members(&live).await;
        if state_has_active_work(&live.lock()) {
            return Ok(true);
        }
        for child in self.family(id).await.into_iter().skip(1) {
            if let Some(live) = self.inner.live.get(&child).map(|l| Arc::clone(l.value())) {
                let st = live.lock();
                if state_has_active_work(&st)
                    || (st.turn.is_some()
                        && st.last_provider_activity().elapsed() < ACTIVE_STREAM_WINDOW)
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// The thread's latest turn ordinal (a new turn gets the next one).
    pub async fn turn_ordinal(&self, id: &Id) -> Result<u32> {
        Ok(self.live(id).await?.lock().proj.next_turn_ordinal)
    }

    /// What the turns above `since` did, as they are now (no wait).
    pub async fn settled_since(&self, id: &Id, since: u32) -> Result<SettledTurn> {
        let live = self.live(id).await?;
        let mut out = self.settled_turn(&live, since, Ended::Settled);
        out.sub_threads = self.sub_thread_use(id).await;
        Ok(out)
    }

    /// Stop a thread's agent process now (as the idle release does), leaving
    /// the thread open: its next turn respawns it, resuming the conversation.
    pub async fn release_process(&self, id: &Id) -> Result<()> {
        let live = self.live(id).await?;
        let _prompt = live.prompt_lock.lock().await;
        let mut st = live.lock();
        if st.turn.is_some() {
            return Err(Error::Conflict(TURN_RUNNING.into()));
        }
        auto_close::release_locked(&self.inner, &live, &mut st);
        Ok(())
    }
}

impl State {
    fn last_provider_activity(&self) -> Instant {
        self.last_activity
    }
}

fn state_has_active_work(st: &State) -> bool {
    if !st.session.background_tasks.is_empty() {
        return true;
    }
    let recent = st.last_provider_activity().elapsed() < ACTIVE_STREAM_WINDOW;
    // An open tool item counts only while the agent's process lives: a
    // crashed agent leaves its last command "running" forever.
    st.turn.as_ref().is_some_and(|turn| {
        st.proc.is_some()
            && st.proj.items.values().any(|item| {
                item.turn_id.as_ref() == Some(&turn.id)
                    && item.status == TurnItemStatus::Running
                    && match item.kind {
                        TurnItemKind::CommandExecution { .. }
                        | TurnItemKind::DynamicTool { .. }
                        | TurnItemKind::WebSearch { .. }
                        | TurnItemKind::FileChange { .. }
                        | TurnItemKind::Subagent { .. } => true,
                        TurnItemKind::Reasoning {
                            streaming: true, ..
                        }
                        | TurnItemKind::AssistantMessage {
                            streaming: true, ..
                        } => recent,
                        _ => false,
                    }
            })
    })
}

impl Live {
    /// Wakes announced by this thread's sub-threads but not queued yet.
    pub(super) fn pending_wakes(&self) -> MutexGuard<'_, Vec<String>> {
        self.pending_wakes.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Count a spawned (or adopted) agent process with the host for as long as
/// its pump runs — the pump ends with the process — then run the pump.
pub(super) async fn register_and_pump(
    inner: &Inner,
    session: &RuntimeSession,
    pid: u32,
    pump: impl std::future::Future<Output = ()> + Send + 'static,
) {
    let (exit_tx, exit_rx) = tokio::sync::watch::channel(None);
    inner
        .host
        .register_runtime(session, Some(pid), exit_rx)
        .await;
    tokio::spawn(async move {
        pump.await;
        drop(exit_tx);
    });
}

/// Who answered `request_id` ([`AgentRuntime::note_resolver`]), once.
pub(super) fn take_resolver(live: &Live, request_id: &str) -> Option<Id> {
    live.resolvers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(request_id)
}

/// Note a wake a sub-thread is about to queue on `parent` (`key` = the
/// child's id, or `question:<request id>`); [`wake_done`] clears it.
pub(super) fn wake_announced(inner: &Inner, parent: &Id, key: &str) {
    if let Some(l) = inner.live.get(parent) {
        l.pending_wakes().push(key.to_string());
    }
}

pub(super) fn wake_done(inner: &Inner, parent: &Id, key: &str) {
    if let Some(l) = inner.live.get(parent) {
        let mut w = l.pending_wakes();
        if let Some(i) = w.iter().position(|k| k == key) {
            w.remove(i);
        }
        drop(w);
        l.deadline_changed.notify_waiters();
    }
}

#[cfg(test)]
#[path = "unattended_tests.rs"]
mod tests;

/// The `Subagent` items of the turns after `since`, oldest first.
fn subagents(proj: &Projection, since: u32) -> Vec<otto_core::workflows::SubagentActivity> {
    use otto_core::agent_runtime::{TurnItemKind, TurnItemStatus};
    let mut rows: Vec<_> = proj
        .items
        .values()
        .filter(|i| {
            let turn = i.turn_id.as_ref().and_then(|t| proj.turns.get(t));
            turn.is_some_and(|t| t.ordinal > since)
        })
        .filter_map(|i| {
            let TurnItemKind::Subagent { description, .. } = &i.kind else {
                return None;
            };
            let status = match i.status {
                TurnItemStatus::Completed => "done",
                s if s.is_open() => "running",
                _ => "failed",
            };
            Some((
                i.ordinal,
                otto_core::workflows::SubagentActivity {
                    id: i.id.to_string(),
                    description: description
                        .clone()
                        .or_else(|| i.title.clone())
                        .unwrap_or_default(),
                    status: status.into(),
                    started_at: i.started_at,
                    finished_at: i.completed_at,
                },
            ))
        })
        .collect();
    rows.sort_by_key(|(ordinal, _)| *ordinal);
    rows.into_iter().map(|(_, r)| r).collect()
}

/// A step's activity from its sub-agent rows.
/// The step's live line: the timeline items of its turns (ordinal above
/// `since`), with the newest provider activity (output included) as its time.
fn live_of(st: &State, since: u32, running: bool) -> Option<otto_core::agent_runtime::LiveLine> {
    let items = st
        .proj
        .turns
        .values()
        .filter(|t| t.ordinal > since)
        .filter_map(|t| st.proj.items_by_turn.get(&t.id))
        .flatten()
        .filter_map(|id| st.proj.items.get(id));
    let mut line = crate::live_line::project(items, &st.session.cwd, running)?;
    let quiet =
        chrono::Duration::from_std(st.last_provider_activity().elapsed()).unwrap_or_default();
    line.last_activity_at = line.last_activity_at.max(Some(chrono::Utc::now() - quiet));
    Some(line)
}

fn sub_activity(
    rows: &[otto_core::workflows::SubagentActivity],
) -> otto_core::workflows::NodeActivity {
    let running = rows.iter().filter(|r| r.status == "running").count();
    otto_core::workflows::NodeActivity {
        phase: match running {
            0 => "sub-agents done".into(),
            n => format!("waiting on {n} sub-agent(s)"),
        },
        updated_at: chrono::Utc::now(),
        last_progress_at: None,
        pending_tasks: running as u32,
        subagents: rows.to_vec(),
        hold_reason: None,
        live: None,
    }
}
