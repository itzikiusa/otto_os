//! The run's one computed summary (`RunOverview`, engine.md §2.3): the state
//! a person reads, one headline sentence, the counts, what runs now, who must
//! act, where the time went. The UI, the chat status message, MCP and the
//! phone all read this object, so the words are the same everywhere. Pure.

use chrono::{DateTime, Utc};
use otto_core::agent_runtime::{AttentionKind, TurnTokenUsage};
use otto_core::workflows::{
    AttentionRef, DeliverableState, FailedStep, FanProgress, HoldKind, NodeRunState, NodeStatus,
    Now, Origin, QueueInfo, RunHold, RunOverview, RunState, RunStatus, StepPhase, TimeBuckets,
    WorkflowGraph, WorkflowRun,
};
use serde_json::Value;

/// Bounds that keep the overview small (≤ 4 KiB on the WS event).
const MAX_NOW_NODES: usize = 8;
const MAX_ATTENTION: usize = 8;
const MAX_DELIVERABLES: usize = 12;
const MAX_HEADLINE: usize = 160;
const MAX_TEXT: usize = 300;
/// Hard serialized byte ceiling for the `overview` field carried on a
/// `workflow_run_updated` WS event (`docs/contracts/ws.md`).
pub use otto_core::workflows::WS_OVERVIEW_MAX_BYTES;

/// Project a `RunOverview` for the `workflow_run_updated` WebSocket event so
/// it stays within [`WS_OVERVIEW_MAX_BYTES`] (4 KiB), or `None` when omitted.
pub fn ws_projection(overview: &RunOverview) -> Option<RunOverview> {
    overview.ws_projected()
}

/// The hold that counts for a run with this status (DR-105): the one rule,
/// [`RunHold::is_effective`] (`otto_state`'s `HOLD_SQL` is its SQL twin).
pub fn effective_hold(status: RunStatus, hold: Option<&RunHold>) -> Option<&RunHold> {
    hold.filter(|h| h.is_effective(status))
}

/// Compute the run's overview.
///
/// `queue` is the run's place in line while it is pending, `typical_ms` the
/// median of the workflow's last 20 successful runs (`None` under 3), `now`
/// the clock (the end of a run that has not finished). `origin` and
/// `subject` are computed once at admission (names from the directory
/// cache, PR URLs) and carried over from `run.overview`; without one, the
/// origin falls back to the trigger in the run input and the subject to
/// what the input names (its PR, ticket, branch, repo). `rev` is the row's.
pub fn run_overview(
    run: &WorkflowRun,
    graph: &WorkflowGraph,
    queue: Option<QueueInfo>,
    typical_ms: Option<u64>,
    now: DateTime<Utc>,
) -> RunOverview {
    let name = |id: &str| step_name(graph, id);
    let hold = effective_hold(run.status, run.hold.as_ref()).cloned();
    // A settled run has nothing running: a step an older engine left
    // `running` (a run a daemon restart interrupted) is not what happens now.
    let live = matches!(run.status, RunStatus::Pending | RunStatus::Running);
    let running: Vec<&NodeRunState> = run
        .nodes
        .iter()
        .filter(|n| live && n.status == NodeStatus::Running)
        .collect();

    let mut attention: Vec<AttentionRef> = running
        .iter()
        .filter_map(|n| {
            n.attention.clone().map(|mut a| {
                a.text = clip(&a.text, MAX_TEXT);
                AttentionRef {
                    node_id: n.node_id.clone(),
                    name: name(&n.node_id),
                    attention: a,
                }
            })
        })
        .collect();
    attention.sort_by_key(|a| a.attention.since);
    attention.truncate(MAX_ATTENTION);

    let state = match (&hold, run.status) {
        (Some(h), _) => match h.kind {
            HoldKind::Paused => RunState::Paused,
            HoldKind::Blocked => RunState::Blocked,
            HoldKind::Exhausted => RunState::Exhausted,
            HoldKind::Unknown => RunState::Unknown,
        },
        (None, RunStatus::Pending) => RunState::Queued,
        (None, RunStatus::Success) => RunState::Succeeded,
        (None, RunStatus::Error) => RunState::Failed,
        (None, RunStatus::Canceled) => RunState::Canceled,
        (None, RunStatus::Running) if !attention.is_empty() || run.waiting_approval => {
            RunState::NeedsYou
        }
        (None, RunStatus::Running)
            if !running.is_empty()
                && running
                    .iter()
                    .all(|n| matches!(n.phase, Some(StepPhase::Waiting | StepPhase::Queued))) =>
        {
            RunState::Waiting
        }
        (None, RunStatus::Running) => RunState::Running,
    };

    let in_step_order = {
        let mut nodes: Vec<(usize, &NodeRunState)> = run.nodes.iter().enumerate().collect();
        nodes.sort_by_key(|(i, n)| (n.step_no.unwrap_or(u32::MAX), *i));
        nodes.into_iter().map(|(_, n)| n).collect::<Vec<_>>()
    };
    let executed = |n: &&NodeRunState| n.status != NodeStatus::Skipped || n.started_at.is_some();
    let steps_total = run.nodes.iter().filter(executed).count() as u32;
    let steps_done = run
        .nodes
        .iter()
        .filter(executed)
        .filter(|n| !matches!(n.status, NodeStatus::Pending | NodeStatus::Running))
        .count() as u32;

    let now_info = (!running.is_empty()).then(|| {
        let phase = running
            .iter()
            .filter_map(|n| n.phase)
            .max_by_key(|p| phase_rank(*p))
            .unwrap_or(StepPhase::Working);
        Now {
            node_ids: running
                .iter()
                .take(MAX_NOW_NODES)
                .map(|n| n.node_id.clone())
                .collect(),
            node_names: running
                .iter()
                .take(MAX_NOW_NODES)
                .map(|n| name(&n.node_id))
                .collect(),
            phase,
            wait_text: running
                .iter()
                .find_map(|n| n.wait.as_ref())
                .map(|w| clip(&w.text, 200)),
            fan: running
                .iter()
                .map(|n| fan(step_kind(graph, &n.node_id), n))
                .find(|f| f.total > 0),
        }
    });

    let failed_step = in_step_order
        .iter()
        .find(|n| n.status == NodeStatus::Error)
        .map(|n| FailedStep {
            node_id: n.node_id.clone(),
            name: name(&n.node_id),
            error: clip(n.error.as_deref().unwrap_or("failed"), MAX_TEXT),
            error_class: n.error_class.clone(),
        });

    let mut deliverables: Vec<_> = in_step_order
        .iter()
        .flat_map(|n| n.deliverables.iter().cloned())
        .collect();
    deliverables.truncate(MAX_DELIVERABLES);

    let mut usage = TurnTokenUsage::default();
    let mut seen = std::collections::HashSet::new();
    for n in &run.nodes {
        if let Some(t) = &n.thread {
            if seen.insert((&t.thread_id, t.start_ordinal)) {
                add_usage(&mut usage, &t.usage, &t.provider);
            }
        }
        for c in &n.children {
            // A loop exposes its most recent thread twice, as the step's
            // thread and as a labelled child. Count that turn just once.
            if let Some(id) = &c.thread_id {
                if n.thread.as_ref().is_some_and(|t| &t.thread_id == id) || !seen.insert((id, None))
                {
                    continue;
                }
            }
            add_usage(&mut usage, &c.usage, &c.provider);
        }
    }

    let end = run.finished_at.unwrap_or(now);
    let prev = run.overview.as_ref();
    let mut overview = RunOverview {
        rev: run.rev,
        state,
        headline: String::new(),
        steps_done,
        steps_total,
        now: now_info,
        attention,
        queue: queue.filter(|_| run.status == RunStatus::Pending),
        failed_step,
        deliverables,
        usage,
        time: time_buckets(run, end),
        origin: prev
            .and_then(|o| o.origin.clone())
            .or_else(|| Origin::from_input(&run.input, run.created_by.as_deref())),
        subject: prev
            .and_then(|o| o.subject.clone())
            .or_else(|| otto_state::workflow_run_search::subject_from_input(&run.input)),
        elapsed_ms: millis(run.started_at, end),
        typical_ms,
        goal: crate::goal_progress::compute(run, graph, prev.and_then(|o| o.goal.as_ref())),
        hold,
    };
    overview.headline = clip(&headline(run, graph, &overview), MAX_HEADLINE);
    overview
}

/// The one sentence (engine.md §2.3, ux.md §2.3, goal.md §2.3 — first match).
fn headline(run: &WorkflowRun, graph: &WorkflowGraph, o: &RunOverview) -> String {
    let name = |id: &str| step_name(graph, id);
    let running: Vec<&NodeRunState> = run
        .nodes
        .iter()
        .filter(|n| n.status == NodeStatus::Running)
        .collect();
    let first_line = |s: &str| s.lines().next().unwrap_or_default().trim().to_string();
    match o.state {
        RunState::Paused => {
            let hold = o.hold.as_ref();
            let at = hold.and_then(|h| h.node_ids.first()).map(|id| name(id));
            match (hold.and_then(|h| h.by.as_ref()), at) {
                (Some(by), Some(at)) => format!("Paused by {by} at {at}"),
                (None, Some(at)) => format!("Paused at {at}"),
                (Some(by), None) => format!("Paused by {by}"),
                (None, None) => "Paused".into(),
            }
        }
        RunState::Blocked => format!(
            "Blocked: {}",
            o.hold
                .as_ref()
                .map(|h| h.reason.as_str())
                .unwrap_or_default()
        ),
        RunState::Exhausted => format!(
            "Out of budget: {} — extend to continue",
            o.hold
                .as_ref()
                .map(|h| h.reason.as_str())
                .unwrap_or_default()
        ),
        RunState::NeedsYou => match o.attention.first() {
            Some(a) if a.attention.kind == AttentionKind::UsageLimit => a.attention.text.clone(),
            Some(a) => format!("Needs you — {}", a.attention.text),
            None => match run.approval_node_id.as_deref().map(name) {
                // A gate named for its own verb ("Approve comments") says it once.
                Some(gate)
                    if gate.len() >= 7 && gate.as_bytes()[..7].eq_ignore_ascii_case(b"approve") =>
                {
                    format!("Needs you — {gate} to continue")
                }
                Some(gate) => format!("Needs you — approve {gate} to continue"),
                None => "Needs you".into(),
            },
        },
        RunState::Waiting => {
            let n = running
                .iter()
                .find(|n| n.wait.is_some())
                .or(running.first())
                .copied();
            match n {
                Some(n) => format!(
                    "{}: {}",
                    name(&n.node_id),
                    n.wait
                        .as_ref()
                        .map(|w| w.text.as_str())
                        .unwrap_or("waiting")
                ),
                None => "Waiting".into(),
            }
        }
        RunState::Queued => match &o.queue {
            Some(q) => format!("Queued — {} in line", ordinal(q.position)),
            None => "Queued".into(),
        },
        RunState::Running => match running.as_slice() {
            [] => "Working".into(),
            [n] => match o.goal.as_ref().filter(|g| g.iteration > 0) {
                // A goal's loop: which round/iteration it is in and how close
                // the goal is (goal.md §3.5), the card's own numbers.
                Some(g) if step_kind(graph, &n.node_id) == "loop" && g.criteria_total > 0 => {
                    crate::goal_progress::headline_running(g)
                }
                _ => format!("{} — {}", name(&n.node_id), activity(graph, n)),
            },
            several => {
                // Parallel goal loops (e.g. UI + server review-and-fix): show
                // the shared goal headline when every running step is a loop.
                if let Some(g) = o.goal.as_ref().filter(|g| {
                    g.iteration > 0
                        && g.criteria_total > 0
                        && several
                            .iter()
                            .all(|n| step_kind(graph, &n.node_id) == "loop")
                }) {
                    return crate::goal_progress::headline_running(g);
                }
                let names: Vec<String> = several.iter().take(3).map(|n| name(&n.node_id)).collect();
                let more = if several.len() > 3 { " …" } else { "" };
                format!(
                    "{} steps running: {}{more}",
                    several.len(),
                    names.join(", ")
                )
            }
        },
        RunState::Failed => match &o.failed_step {
            Some(f) => format!("Failed at {}: {}", f.name, first_line(&f.error)),
            None => match run.error.as_deref() {
                Some(e) => format!("Failed: {}", first_line(e)),
                None => "Failed".into(),
            },
        },
        RunState::Succeeded => succeeded(run, graph, o),
        RunState::Canceled => {
            let at = run
                .nodes
                .iter()
                .find(|n| n.error_class.as_deref() == Some("canceled"))
                .map(|n| name(&n.node_id));
            match at {
                Some(at) => format!("Canceled at {at}"),
                None => "Canceled".into(),
            }
        }
        RunState::Unknown => String::new(),
    }
}

/// "Passed — 86/100, 5 of 5 PR comments posted", "Done — 11 steps", or a
/// deliverable that did not land first ("Done, but the Jira comment was not
/// posted: …").
fn succeeded(run: &WorkflowRun, graph: &WorkflowGraph, o: &RunOverview) -> String {
    if let Some(g) = o.goal.as_ref().filter(|g| {
        g.criteria_total > 0
            && g.criteria_met == g.criteria_total
            && g.verdict.as_deref() != Some("blocked")
    }) {
        let parts = crate::goal_progress::numeric_parts(g);
        let s = if g.iteration == 1 { "" } else { "s" };
        if !parts.is_empty() {
            return format!(
                "Goal reached — {} in {} round{s}",
                parts.join(", "),
                g.iteration
            );
        }
        return format!(
            "Goal reached — {} of {} criteria met in {} iteration{s}",
            g.criteria_met, g.criteria_total, g.iteration
        );
    }
    if let Some(d) = o
        .deliverables
        .iter()
        .find(|d| d.state != DeliverableState::Done && d.state != DeliverableState::Unknown)
    {
        let plural = d.label.ends_with('s');
        let detail = d
            .detail
            .as_deref()
            .map(|s| format!(": {s}"))
            .unwrap_or_default();
        return match d.state {
            DeliverableState::Failed => {
                format!(
                    "Done, but the {} {} not posted{detail}",
                    d.label,
                    if plural { "were" } else { "was" }
                )
            }
            DeliverableState::Partial => {
                format!(
                    "Done, but the {} {} only partly posted{detail}",
                    d.label,
                    if plural { "were" } else { "was" }
                )
            }
            _ => format!(
                "Done, but the {} {} waiting for approval",
                d.label,
                if plural { "are" } else { "is" }
            ),
        };
    }
    let delivered: Vec<String> = o
        .deliverables
        .iter()
        .map(|d| match d.detail.as_deref() {
            Some(detail) => match detail
                .strip_suffix(" posted")
                .filter(|n| n.starts_with(|c: char| c.is_ascii_digit()))
            {
                Some(count) => format!("{count} {} posted", d.label),
                None => format!("{}: {detail}", d.label),
            },
            None => format!("{} posted", d.label),
        })
        .collect();
    let review = run.nodes.iter().find_map(|n| {
        let kind = graph
            .nodes
            .iter()
            .find(|g| g.id == n.node_id)?
            .kind
            .as_str();
        let out = n
            .output
            .as_ref()
            .filter(|_| kind == "review_run" && n.status == NodeStatus::Success)?;
        let score = out
            .get("score")?
            .as_f64()
            .filter(|s| s.is_finite() && *s >= i64::MIN as f64 && *s < i64::MAX as f64)?;
        Some((
            score,
            out.get("passed").and_then(Value::as_bool) == Some(true),
        ))
    });
    let tail = if delivered.is_empty() {
        String::new()
    } else {
        format!(", {}", delivered.join(", "))
    };
    match review {
        Some((score, passed)) => format!(
            "{} — {}/100{tail}",
            if passed { "Passed" } else { "Not passed" },
            score.round() as i64
        ),
        None if !delivered.is_empty() => format!("Done — {}", delivered.join(", ")),
        None => format!("Done — {} steps", o.steps_done),
    }
}

/// What one running step is doing: its sub-threads' progress, the runtime's
/// current activity line, or "working".
fn activity(graph: &WorkflowGraph, n: &NodeRunState) -> String {
    if let Some(words) = fan_words(step_kind(graph, &n.node_id), n) {
        return words;
    }
    n.activity
        .as_ref()
        .map(|a| a.phase.trim())
        .filter(|p| !p.is_empty())
        .map(|p| clip(p, 120))
        .unwrap_or_else(|| "working".into())
}

/// A running step's progress in words, when its sub-threads say it: a loop's
/// "iteration 2 of 6" (its children are its iterations' threads, so "1 of 2
/// done" would count threads), a review's "9 of 12 reviewers done", another
/// step's "1 of 2 done".
pub(crate) fn fan_words(kind: &str, n: &NodeRunState) -> Option<String> {
    if let Some((i, of)) = loop_iteration(n).filter(|_| kind == "loop") {
        return Some(format!("iteration {i} of {of}"));
    }
    let f = fan(kind, n);
    let what = if kind == "review_run" {
        " reviewers"
    } else {
        ""
    };
    (f.total > 0).then(|| format!("{} of {}{what} done", f.done, f.total))
}

/// The iteration a running loop is in: its newest "🔁 iteration i/n" log line.
fn loop_iteration(n: &NodeRunState) -> Option<(u32, u32)> {
    n.logs.iter().rev().find_map(|l| {
        let (i, of) = l.strip_prefix("🔁 iteration ")?.split_once('/')?;
        Some((i.parse().ok()?, of.trim().parse().ok()?))
    })
}

/// A step's fan: its sub-threads, and of a review only its reviewers — the
/// scope assessment and the summarizer are rows of the review, not reviewers
/// (the run page lists them apart, so both show the same count).
fn fan(kind: &str, n: &NodeRunState) -> FanProgress {
    let reviewer = |label: &str| {
        let label = label.to_lowercase();
        !label.starts_with("summar") && label != "scope assessment"
    };
    let kids: Vec<&str> = n
        .children
        .iter()
        .filter(|c| kind != "review_run" || reviewer(&c.label))
        .map(|c| c.status.as_str())
        .collect();
    let count = |states: &[&str]| kids.iter().filter(|s| states.contains(s)).count() as u32;
    FanProgress {
        done: count(&["success", "error", "skipped"]),
        total: kids.len() as u32,
        running: count(&["running", "needs_you"]),
    }
}

/// Where the run's wall clock went: every instant from `run.started_at` to
/// `end` is counted once, in the best bucket any step is in at that instant
/// (working ≥ starting > waiting > with you > queued). Before the first step
/// started the run was queued; a gap between steps is the engine working.
pub fn time_buckets(run: &WorkflowRun, end: DateTime<Utc>) -> TimeBuckets {
    // (from, to, rank): rank 4 working, 3 waiting, 2 with you, 1 queued.
    let mut spans: Vec<(i64, i64, u8)> = Vec::new();
    let end_ms = end.timestamp_millis();
    for n in &run.nodes {
        let Some(started) = n.started_at else {
            continue;
        };
        let node_end = match (n.status, n.duration_ms) {
            (NodeStatus::Running, _) | (_, None) => end_ms,
            (_, Some(d)) => started.timestamp_millis() + d as i64,
        }
        .min(end_ms);
        if n.phases.is_empty() {
            spans.push((started.timestamp_millis(), node_end, 4));
            continue;
        }
        for (i, mark) in n.phases.iter().enumerate() {
            let to = n
                .phases
                .get(i + 1)
                .map(|m| m.at.timestamp_millis())
                .unwrap_or(node_end)
                .min(node_end);
            let rank = match mark.phase {
                StepPhase::Queued => 1,
                StepPhase::NeedsYou => 2,
                StepPhase::Waiting => 3,
                _ => 4,
            };
            spans.push((mark.at.timestamp_millis(), to, rank));
        }
    }
    let start_ms = run.started_at.timestamp_millis();
    if start_ms >= end_ms {
        return TimeBuckets::default();
    }
    let first_step = spans.iter().map(|s| s.0).min().unwrap_or(end_ms);
    // O(S log S) sweep-line: events carry (timestamp, +rank to enter / -rank to exit / 0 marker).
    let mut events: Vec<(i64, i8)> = Vec::with_capacity(spans.len() * 2 + 3);
    events.push((start_ms, 0));
    events.push((end_ms, 0));
    if first_step > start_ms && first_step < end_ms {
        events.push((first_step, 0));
    }
    for (from, to, rank) in spans {
        let a = from.max(start_ms);
        let b = to.min(end_ms);
        if a < b {
            events.push((a, rank as i8));
            events.push((b, -(rank as i8)));
        }
    }
    events.sort_unstable_by_key(|e| e.0);
    let mut active = [0usize; 5];
    let mut t = TimeBuckets::default();
    let mut prev = start_ms;
    let mut i = 0usize;
    while i < events.len() {
        let cur = events[i].0;
        if cur > prev {
            let max_rank = (1..=4).rev().find(|&r| active[r] > 0);
            let rank = max_rank.unwrap_or(if prev < first_step { 1 } else { 4 });
            let dt = (cur - prev) as u64;
            match rank {
                1 => t.queued_ms += dt,
                2 => t.with_you_ms += dt,
                3 => t.waiting_ms += dt,
                _ => t.working_ms += dt,
            }
            prev = cur;
        }
        while i < events.len() && events[i].0 == cur {
            let delta = events[i].1;
            if delta > 0 {
                active[delta as usize] += 1;
            } else if delta < 0 {
                active[(-delta) as usize] -= 1;
            }
            i += 1;
        }
    }
    t
}

fn add_usage(sum: &mut TurnTokenUsage, u: &TurnTokenUsage, provider: &str) {
    sum.input_tokens += u.input_tokens;
    sum.output_tokens += u.output_tokens;
    // Match Threads' turnTokens: these agents report thinking separately.
    if matches!(provider, "gemini" | "opencode" | "agy") {
        sum.output_tokens += u.reasoning_tokens.unwrap_or(0);
    }
    let add = |a: Option<u64>, b: Option<u64>| {
        if a.is_none() && b.is_none() {
            None
        } else {
            Some(a.unwrap_or(0) + b.unwrap_or(0))
        }
    };
    sum.cached_input_tokens = add(sum.cached_input_tokens, u.cached_input_tokens);
    sum.cache_write_tokens = add(sum.cache_write_tokens, u.cache_write_tokens);
    sum.reasoning_tokens = add(sum.reasoning_tokens, u.reasoning_tokens);
    sum.cost_usd = match (sum.cost_usd, u.cost_usd) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    };
}

fn phase_rank(p: StepPhase) -> u8 {
    match p {
        StepPhase::Working => 6,
        StepPhase::Finishing => 5,
        StepPhase::Starting => 4,
        StepPhase::NeedsYou => 3,
        StepPhase::Waiting => 2,
        StepPhase::Queued => 1,
        StepPhase::Unknown => 0,
    }
}

/// A node's display name: its name, else its kind, else its id.
fn step_kind<'a>(graph: &'a WorkflowGraph, id: &str) -> &'a str {
    graph
        .nodes
        .iter()
        .find(|n| n.id == id)
        .map_or("", |n| n.kind.as_str())
}

fn step_name(graph: &WorkflowGraph, id: &str) -> String {
    graph
        .nodes
        .iter()
        .find(|n| n.id == id)
        .map(|n| {
            if n.name.trim().is_empty() {
                n.kind.clone()
            } else {
                n.name.clone()
            }
        })
        .unwrap_or_else(|| id.to_string())
}

fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

fn millis(from: DateTime<Utc>, to: DateTime<Utc>) -> u64 {
    (to - from).num_milliseconds().max(0) as u64
}

/// At most `max` characters, with "…" when cut.
fn clip(s: &str, max: usize) -> String {
    if s.char_indices().nth(max).is_none() {
        return s.to_string();
    }
    let take = max.saturating_sub(1);
    let end = s.char_indices().nth(take).map_or(s.len(), |(i, _)| i);
    let mut out = String::with_capacity(end + '…'.len_utf8());
    out.push_str(&s[..end]);
    out.push('…');
    out
}

#[cfg(test)]
mod tests;
