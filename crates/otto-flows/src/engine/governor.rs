//! The run's governor, beside the step loop: turn budgets per role, the
//! run's wall-time and token budget, and the deadline on blocking questions.
//!
//! A turn at 80% of its role's budget is told to wrap up; at 100% to stop
//! and report what is left (its task gets a follow-up). A builder, plan
//! reviewer or summarizer still running at 150% is ended: its checkpoint
//! gets a stand-in report so the step continues with the work its worktree
//! holds, and the run is re-driven instead of failing.
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use otto_core::{Id, cancel_signal::CancelSignal};
use serde_json::json;
use tokio::sync::Mutex;

use super::{Receipt, Report};
use crate::service::{FlowsService, answer_question, checkpoint, park};
use crate::types::*;

pub(crate) const TICK: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(5)
};

pub(crate) const WRAP_UP: &str = "Thread Flow: this turn is at 80% of its time budget. Wrap up: commit what works, then return your JSON report with what is done and what is left.";
pub(crate) const STOP_NOW: &str = "Thread Flow: this turn reached its time budget. Stop now and return your JSON report: what works, and what is left as a follow-up. Unreported work is kept in your folder.";
/// The checkpoint marking a task whose builder ran out of its budget.
pub(crate) fn followup_key(task: &str) -> String {
    format!("followup:{task}")
}

/// The pause-after-planning gate: a person's review, never auto-answered.
const PAUSE_QUESTION: &str = "Review the checklist, then continue";

/// A question that waives a failing check or approves something
/// outward-facing: it waits for the person.
pub(crate) fn needs_person(q: &ThreadFlowQuestion) -> bool {
    if q.question == PAUSE_QUESTION {
        return true;
    }
    let text = format!("{} {}", q.question, q.context).to_ascii_lowercase();
    [
        "waive",
        "approve",
        "approval",
        "publish",
        "push to",
        "git push",
        "pull request",
        "merge",
        "deploy",
        "production",
        "post to",
        "send to",
        "slack",
        "jira",
        "confluence",
        "telegram",
    ]
    .iter()
    .any(|word| text.contains(word))
}

/// Roles whose cut turn can stand on a stand-in report.
fn stands_in(role: AgentRole) -> bool {
    matches!(
        role,
        AgentRole::Implementer | AgentRole::Fixer | AgentRole::PlanReviewer | AgentRole::Summarizer
    )
}

#[derive(Default)]
struct Seen {
    nudged: HashSet<Id>,
    stopped: HashSet<Id>,
    cut: HashSet<Id>,
}

pub(crate) struct Governor<'a> {
    service: &'a Arc<FlowsService>,
    id: &'a str,
    cancel: &'a CancelSignal,
    redrive: AtomicBool,
    seen: Mutex<Seen>,
}

enum Act {
    Notify(Id, &'static str),
    Cut {
        agent: Box<ThreadFlowAgent>,
        key: String,
    },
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
            redrive: AtomicBool::new(false),
            seen: Mutex::new(Seen::default()),
        }
    }

    /// A turn was cut with a stand-in report: the step's error is not the
    /// run's, and the run is driven again.
    pub(crate) fn redrive(&self) -> bool {
        self.redrive.load(Ordering::SeqCst)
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
        let mut seen = self.seen.lock().await;
        let seen = &mut *seen;
        let acts = self
            .service
            .store
            .change(self.id, |s, out| {
                let mut acts = Vec::new();
                if !matches!(s.run.status, RunStatus::Running | RunStatus::WaitingInput)
                    || self.cancel.is_cancelled()
                {
                    return Ok(acts);
                }
                let cfg = s.run.config.clone();
                let m = &mut s.run.metrics;
                m.wall_secs = m.wall_secs.saturating_add(secs);
                // The run budget: each Resume after it grants one more.
                let times = u64::from(m.budget_hits) + 1;
                let fresh = m
                    .tokens_in
                    .saturating_sub(m.tokens_cached)
                    .saturating_add(m.tokens_out);
                let (wall_cap, token_cap) = (cfg.run_budget_secs(), cfg.run_budget_tokens());
                let over = if wall_cap > 0 && m.wall_secs >= wall_cap.saturating_mul(times) {
                    Some(format!(
                        "{} min of wall time (budget {} min)",
                        m.wall_secs / 60,
                        wall_cap / 60
                    ))
                } else if token_cap > 0 && fresh >= token_cap.saturating_mul(times) {
                    Some(format!("{fresh} fresh tokens (budget {token_cap})"))
                } else {
                    None
                };
                if let Some(used) = over {
                    m.budget_hits += 1;
                    park(
                        s,
                        RunStatus::Paused,
                        Some(format!(
                            "Budget reached: {used}. Resume grants one more budget and continues from the last finished turn; every worktree is kept."
                        )),
                    );
                    return Ok(acts);
                }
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
                // Turn budgets.
                let step = s.run.current_step_id.clone();
                let step_title = step
                    .as_ref()
                    .and_then(|id| s.steps.iter().find(|st| &st.id == id))
                    .map(|st| st.title.clone());
                for a in s.agents.iter().filter(|a| {
                    a.finished_at.is_none()
                        && matches!(a.status, AgentStatus::Running | AgentStatus::Stalled)
                }) {
                    let budget = cfg.turn_budget(a.role) * 1000;
                    let Some(session) = a.session_id.clone() else {
                        continue;
                    };
                    if budget == 0 {
                        continue;
                    }
                    let spent = (now - a.started_at).num_milliseconds().max(0) as u64;
                    let spent = spent.saturating_sub(a.lock_wait_secs * 1000);
                    if spent * 10 >= budget * 8 && seen.nudged.insert(a.id.clone()) {
                        acts.push(Act::Notify(session.clone(), WRAP_UP));
                    }
                    if spent >= budget && seen.stopped.insert(a.id.clone()) {
                        acts.push(Act::Notify(session.clone(), STOP_NOW));
                        if !s.run.metrics.budget_exhausted_agents.contains(&a.id) {
                            s.run.metrics.budget_exhausted_agents.push(a.id.clone());
                        }
                        if let Some(task) = &a.task_id
                            && matches!(a.role, AgentRole::Implementer | AgentRole::Fixer)
                        {
                            checkpoint(out, &followup_key(task), json!(a.id));
                        }
                    }
                    if spent * 2 >= budget * 3
                        && stands_in(a.role)
                        && let (Some(step), Some(title)) = (&step, &step_title)
                        && let Some(job) = a.label.strip_prefix(&format!("{title} · "))
                        && seen.cut.insert(a.id.clone())
                    {
                        acts.push(Act::Cut {
                            agent: Box::new(a.clone()),
                            key: format!("{step}:{job}"),
                        });
                    }
                }
                Ok(acts)
            })
            .await?;
        for act in acts {
            match act {
                Act::Notify(session, text) => {
                    self.service.executor.notify_thread(&session, text).await;
                }
                Act::Cut { agent, key } => self.cut(*agent, &key).await?,
            }
        }
        Ok(())
    }

    /// End `agent`'s turn, keeping its work: its checkpoint gets a stand-in
    /// report unless the turn already settled one.
    async fn cut(&self, agent: ThreadFlowAgent, key: &str) -> otto_core::Result<()> {
        if self
            .service
            .store
            .checkpoint(self.id, key)
            .await?
            .is_some_and(|v| !v.is_null())
        {
            return Ok(());
        }
        let budget = {
            let snap = self.service.store.snapshot(self.id).await?;
            snap.run.config.turn_budget(agent.role) / 60
        };
        let summary = match agent.role {
            AgentRole::PlanReviewer => format!(
                "The plan review reached its {budget}-min budget and was ended; the plan proceeds without it."
            ),
            AgentRole::Summarizer => {
                let snap = self.service.store.snapshot(self.id).await?;
                let stop = super::outcome::Stop {
                    status: RunStatus::Completed,
                    reason: format!(
                        "The summarizer reached its {budget}-min budget; this is the run's record."
                    ),
                    resume: String::new(),
                };
                super::outcome::build(&snap, Vec::new(), &stop).1
            }
            _ => format!(
                "Turn budget ({budget} min) reached: the turn was ended and its work kept in its folder. What is left moves to a follow-up task."
            ),
        };
        let receipt = Receipt {
            report: Report {
                summary,
                ..Report::default()
            },
            session: agent.session_id.clone(),
            completed_commands: Vec::new(),
            commands: Vec::new(),
        };
        self.service
            .store
            .change(self.id, |s, out| {
                checkpoint(out, key, &receipt);
                if let Some(a) = s.agents.iter_mut().find(|a| a.id == agent.id) {
                    a.activity = "Turn budget reached: ended, work kept".into();
                }
                Ok(())
            })
            .await?;
        self.redrive.store(true, Ordering::SeqCst);
        if let Some(session) = &agent.session_id {
            let _ =
                tokio::time::timeout(Duration::from_secs(10), self.service.executor.stop(session))
                    .await;
        }
        Ok(())
    }
}
