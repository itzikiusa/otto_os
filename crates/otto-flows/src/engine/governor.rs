//! The run's governor, beside the step loop: the run's wall-time and token
//! budget, and the deadline on blocking questions.
//!
//! No turn, check or query has a limit of its own (see `waits`); the run's
//! budget is the one there is. Near it the run says so and the lead decides
//! what is finished first; at it the run is parked with everything saved, and
//! Resume gives it one more. A run without one goes on until it is done.
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use otto_core::cancel_signal::CancelSignal;

use super::{plan_change, repos};
use crate::service::{FlowsService, answer_question, park};
use crate::types::*;

pub(crate) const TICK: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(5)
};

/// The pause-after-planning gate: a person's review, never auto-answered.
const PAUSE_QUESTION: &str = "Review the checklist, then continue";

/// Words that make a question wait for the person when its text, context,
/// options or recommendation carry one: a waiver, anything that weakens
/// verification, and anything outward-facing or irreversible. Matched at a
/// word start, so "skipping", "pushed" or "tokens" count too.
const MUST_WAIT: &[&str] = &[
    "waive",
    "approve",
    "approval",
    "skip",
    "disable",
    "ignore",
    "bypass",
    "xfail",
    "suppress",
    "comment out",
    "commenting out",
    "mark as pass",
    "allow fail",
    "allow_failure",
    "continue-on-error",
    "no-verify",
    "threshold",
    "force",
    "push",
    "merge",
    "deploy",
    "publish",
    "release",
    "reset",
    "revert",
    "credential",
    "secret",
    "token",
    "password",
    "api key",
    "production",
    "pull request",
    "post to",
    "send to",
    "slack",
    "jira",
    "confluence",
    "telegram",
];

/// Words that would match far more than they mean as a prefix ("product",
/// "dropdown", "mutex"): matched as whole words with their usual endings.
const MUST_WAIT_WORDS: &[&str] = &[
    "prod", "prods", "drop", "drops", "dropped", "dropping", "mute", "muted", "muting",
];

/// Whether `text` (lower-case) has `word` starting at a word boundary.
fn has_word_start(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        !text[..i]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric())
    })
}

/// Whether `text` (lower-case) has `word` as a whole word.
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric())
            && !after.is_some_and(|c| c.is_ascii_alphanumeric())
    })
}

/// A question that waives or weakens a check, or approves something
/// outward-facing or irreversible: it waits for the person, never the lead.
/// Fail-closed: the question, its context, every option and the
/// recommendation are read, and one hit anywhere is enough.
pub(crate) fn needs_person(q: &ThreadFlowQuestion) -> bool {
    if q.question == PAUSE_QUESTION {
        return true;
    }
    let mut text = format!("{} {}", q.question, q.context);
    for o in q.options.iter().chain(q.recommended.iter()) {
        text.push(' ');
        text.push_str(o);
    }
    let text = text.to_ascii_lowercase();
    // Removing or deleting a test or a check weakens verification.
    let removes_a_check = ["remove", "delete"]
        .iter()
        .any(|w| has_word_start(&text, w))
        && ["test", "check", "assert"]
            .iter()
            .any(|w| has_word_start(&text, w));
    removes_a_check
        || MUST_WAIT.iter().any(|w| has_word_start(&text, w))
        || MUST_WAIT_WORDS.iter().any(|w| has_word(&text, w))
}

/// Whether every agent still at work waits for a person's permission.
fn only_permissions(s: &FlowRunSnapshot) -> bool {
    let mut live = (s.agents.iter())
        .filter(|a| a.finished_at.is_none())
        .peekable();
    live.peek().is_some()
        && live.all(|a| {
            (s.run.permissions.iter())
                .any(|p| p.agent_id == a.id && p.status == PermissionStatus::Waiting)
        })
}

/// The wall seconds and fresh tokens at which the run budget parks the run:
/// one budget past the usage recorded at the last budget hit. A run parked
/// before that usage was recorded keeps the old "one more budget per hit"
/// count.
pub(crate) fn budget_limits(m: &FlowRunMetrics, wall_cap: u64, token_cap: u64) -> (u64, u64) {
    let times = u64::from(m.budget_hits) + 1;
    let wall = match m.budget_base_wall_secs {
        Some(base) => base.saturating_add(wall_cap),
        None => wall_cap.saturating_mul(times),
    };
    let tokens = match m.budget_base_tokens {
        Some(base) => base.saturating_add(token_cap),
        None => token_cap.saturating_mul(times),
    };
    (wall, tokens)
}

/// Once per budget, at four fifths of it: what to tell the person. The lead is
/// asked what is finished first when tasks have not started yet.
fn near_the_cap(
    s: &mut FlowRunSnapshot,
    wall_cap: u64,
    wall_limit: u64,
    (token_cap, fresh, token_limit): (u64, u64, u64),
) -> Option<(ThreadFlowRun, String)> {
    let wall = s.run.metrics.wall_secs;
    let left = |cap: u64, used: u64, limit: u64| {
        let left = limit.saturating_sub(used);
        (cap > 0 && left <= cap / 5).then_some(left)
    };
    let what = match left(wall_cap, wall, wall_limit) {
        Some(left) => format!("{} of its {} min", left.div_ceil(60), wall_cap / 60),
        None => {
            let left = left(token_cap, fresh, token_limit)?;
            format!("{left} of its {token_cap} fresh tokens")
        }
    };
    let budget = s.run.metrics.budget_hits + 1;
    if s.run.metrics.budget_near >= budget {
        return None;
    }
    s.run.metrics.budget_near = budget;
    let note = format!(
        "⏳ This run has {what} left. At the end of it the run pauses with everything saved; Resume gives it as much again."
    );
    Some(what_first(
        s,
        note,
        format!("The run has {what} left"),
        "so that what is done by then is useful by itself",
        "the run pauses at the end of its budget and a person can give it more",
    ))
}

/// Once, when a run without a time budget works longer than its depth lets
/// expect. Nothing pauses.
fn past_expected(s: &mut FlowRunSnapshot) -> Option<(ThreadFlowRun, String)> {
    let expected = s.run.config.expected_secs();
    let m = &mut s.run.metrics;
    m.expected_secs = expected;
    let expected = expected.filter(|e| !m.expected_passed && m.wall_secs >= *e)?;
    m.expected_passed = true;
    let long = format!("longer than the {} min expected of it", expected / 60);
    Some(what_first(
        s,
        format!("⏳ This run works {long}. It goes on: it has no time budget."),
        format!("The run works {long}"),
        "so that the most useful result comes first",
        "the run has no time budget and goes on until all of it is done",
    ))
}

/// Ask the lead which of the tasks that have not started come first.
fn what_first(
    s: &mut FlowRunSnapshot,
    mut note: String,
    reason: String,
    aim: &str,
    end: &str,
) -> (ThreadFlowRun, String) {
    let open: Vec<String> = (s.tasks.iter())
        .filter(|t| t.status == TaskStatus::Pending)
        .map(|t| format!("{}. {}", t.seq, t.title))
        .collect();
    // One task has no order.
    if open.len() > 1 && plan_change::allowed(&s.run.config) {
        let reason = format!("{reason} and not every task was started");
        let mut change = repos::asked(reason, Vec::new());
        change.wants = vec![format!(
            "Order: which open tasks are finished first, {aim}. Refuse this when the order is right already. Nothing asked for is dropped: {end}."
        )];
        change.evidence = format!("Not started: {}", open.join("; "));
        plan_change::register(&mut s.run, "Otto".into(), change);
        note.push_str(" The lead decides which open tasks come first.");
    }
    (s.run.clone(), note)
}

pub(crate) struct Governor<'a> {
    service: &'a Arc<FlowsService>,
    id: &'a str,
    cancel: &'a CancelSignal,
}

impl<'a> Governor<'a> {
    pub(crate) fn new(
        service: &'a Arc<FlowsService>,
        id: &'a str,
        cancel: &'a CancelSignal,
    ) -> Self {
        Self {
            service,
            id,
            cancel,
        }
    }

    pub(crate) async fn watch(&self) {
        let mut last = Instant::now();
        let mut carry = Duration::ZERO;
        loop {
            tokio::select! {
                () = self.cancel.cancelled() => return std::future::pending().await,
                () = tokio::time::sleep(TICK) => {}
            }
            let now = Instant::now();
            carry += now - last;
            last = now;
            let secs = carry.as_secs();
            carry -= Duration::from_secs(secs);
            if let Err(error) = self.tick(secs).await {
                tracing::warn!(run_id = %self.id, %error, "Thread Flow governor");
            }
        }
    }

    async fn tick(&self, secs: u64) -> otto_core::Result<()> {
        let now = Utc::now();
        let near = self
            .service
            .store
            .change(self.id, |s, _| {
                if !matches!(s.run.status, RunStatus::Running | RunStatus::WaitingInput)
                    || self.cancel.is_cancelled()
                {
                    return Ok(None);
                }
                let cfg = s.run.config.clone();
                // Only time the run works counts: waiting on a person (an
                // open blocking question) is not spent budget.
                let waiting = s.run.status != RunStatus::Running
                    || s.questions
                        .iter()
                        .any(|q| q.blocking && q.status == QuestionStatus::Open)
                    || only_permissions(s);
                let m = &mut s.run.metrics;
                if !waiting {
                    m.wall_secs = m.wall_secs.saturating_add(secs);
                }
                let fresh = m
                    .tokens_in
                    .saturating_sub(m.tokens_cached)
                    .saturating_add(m.tokens_out);
                let (wall_cap, token_cap) = (cfg.run_budget_secs(), cfg.run_budget_tokens());
                let (wall_limit, token_limit) = budget_limits(m, wall_cap, token_cap);
                let over = if wall_cap > 0 && m.wall_secs >= wall_limit {
                    Some(format!(
                        "{} min of wall time (budget {} min)",
                        m.wall_secs / 60,
                        wall_cap / 60
                    ))
                } else if token_cap > 0 && fresh >= token_limit {
                    Some(format!("{fresh} fresh tokens (budget {token_cap})"))
                } else {
                    None
                };
                if let Some(used) = over {
                    m.budget_hits += 1;
                    // Resume grants one full budget from what is used now.
                    m.budget_base_wall_secs = Some(m.wall_secs);
                    m.budget_base_tokens = Some(fresh);
                    park(
                        s,
                        RunStatus::Paused,
                        Some(format!(
                            "Budget reached: {used}. Resume grants one more budget and continues from the last finished turn; every worktree is kept."
                        )),
                    );
                    return Ok(None);
                }
                let near = near_the_cap(s, wall_cap, wall_limit, (token_cap, fresh, token_limit))
                    .or_else(|| past_expected(s));
                // Blocking questions: the lead answers at the deadline.
                let mut answered = false;
                for q in s
                    .questions
                    .iter_mut()
                    .filter(|q| q.blocking && q.status == QuestionStatus::Open)
                {
                    if needs_person(q) {
                        if q.auto_answer_at.is_none() && !q.context.contains("Waits for you") {
                            q.context = format!(
                                "{}\n(Waits for you: it waives a check, approves something outward-facing or is a review gate; the lead does not answer it.)",
                                q.context
                            )
                            .trim()
                            .to_string();
                        }
                        continue;
                    }
                    let Some(deadline) = cfg.question_deadline_secs() else {
                        continue;
                    };
                    let at = *q.auto_answer_at.get_or_insert_with(|| {
                        now + chrono::Duration::seconds(deadline as i64)
                    });
                    if at > now {
                        continue;
                    }
                    let recommended = q
                        .recommended
                        .clone()
                        .filter(|r| !r.trim().is_empty())
                        .or_else(|| q.options.first().cloned())
                        .unwrap_or_else(|| {
                            "Proceed with the safest reversible option, document the choice and continue.".into()
                        });
                    let why = if cfg.delegate_questions_to_ai {
                        "questions are delegated to AI".to_string()
                    } else {
                        format!("you did not answer in {} min", deadline.div_ceil(60))
                    };
                    let text = format!(
                        "{recommended}\n\n(Answered by the lead: {why}. Send a direction to override.)"
                    );
                    if answer_question(q, "ai", &text, QuestionStatus::AnsweredAi).is_ok() {
                        answered = true;
                    }
                }
                if answered {
                    crate::service::settle_answered(s);
                }
                Ok(near)
            })
            .await?;
        if let Some((run, note)) = near {
            self.service.notify_root(&run, &note).await;
        }
        Ok(())
    }
}
