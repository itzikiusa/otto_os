//! What a run's depth changes in its pipeline: Quick skips the blueprint's
//! coverage reviewer, every depth caps the checks one task carries, and a
//! builder that ran out of its turn budget gets one smaller follow-up task.
use chrono::Utc;
use otto_core::new_id;
use serde_json::json;

use super::governor::followup_key;
use super::{Receipt, Report, Stage};
use crate::service::checkpoint;
use crate::types::*;

impl Stage<'_> {
    /// At Quick depth the blueprint's coverage turn replays a skip instead
    /// of running a plan reviewer.
    pub(super) async fn skip_coverage_at_quick(&self) -> otto_core::Result<()> {
        if self.run.config.depth != FlowDepth::Quick
            || self.prior("task-list-coverage").await?.is_some()
        {
            return Ok(());
        }
        let receipt = Receipt {
            report: Report {
                summary: "Skipped at Quick depth: no plan reviewers.".into(),
                ..Report::default()
            },
            session: None,
            completed_commands: Vec::new(),
            commands: Vec::new(),
        };
        self.mark("task-list-coverage", json!(receipt)).await
    }

    /// Keep at most the depth's checks on each task (high priority and
    /// commands first); the rest are marked not relevant with the reason.
    /// Returns a line for the step's summary (empty when nothing changed).
    pub(super) async fn cap_checks(&self) -> otto_core::Result<String> {
        let cap = self.run.config.checks_per_task();
        let depth = self.run.config.depth;
        let trimmed = self
            .service
            .store
            .change(&self.run.id, |s, _| {
                if !self.live(s) {
                    return Ok(0);
                }
                let now = Utc::now();
                let mut trimmed = 0;
                for task in s.tasks.iter().map(|t| t.id.clone()).collect::<Vec<_>>() {
                    let mut own: Vec<usize> = (0..s.checks.len())
                        .filter(|&i| {
                            let c = &s.checks[i];
                            c.task_ids == [task.clone()]
                                && c.status == CheckStatus::Pending
                                && c.source == "plan"
                        })
                        .collect();
                    if own.len() <= cap {
                        continue;
                    }
                    let rank = |c: &ThreadFlowCheck| {
                        let priority = match c.priority {
                            CheckPriority::High => 0,
                            CheckPriority::Medium => 1,
                            CheckPriority::Low => 2,
                        };
                        let kind = usize::from(c.kind != CheckKind::Command);
                        (priority, kind, c.seq)
                    };
                    own.sort_by_key(|&i| rank(&s.checks[i]));
                    for &i in &own[cap..] {
                        let c = &mut s.checks[i];
                        c.status = CheckStatus::NotRelevant;
                        c.decision = Some(CheckDecision {
                            decision: CheckDecisionKind::NotRelevant,
                            note: format!(
                                "Over the {depth:?} depth's cap of {cap} checks per task; the task's kept checks and the integrated Verify cover it."
                            ),
                            by: "plan".into(),
                            at: now,
                        });
                        c.updated_at = now;
                        trimmed += 1;
                    }
                }
                Ok(trimmed)
            })
            .await?;
        Ok(if trimmed > 0 {
            format!("\n{trimmed} checks over the cap of {cap} per task were set aside.")
        } else {
            String::new()
        })
    }

    /// Add one follow-up task for each integrated task whose builder ran out
    /// of its turn budget (never for a follow-up). Returns how many.
    pub(super) async fn add_followups(&self) -> otto_core::Result<usize> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let mut due = Vec::new();
        for task in snap.tasks.iter().filter(|t| t.status == TaskStatus::Done) {
            if task.title.starts_with("Follow-up: ") {
                continue;
            }
            if self
                .service
                .store
                .checkpoint(&self.run.id, &followup_key(&task.id))
                .await?
                .is_some()
                && self
                    .service
                    .store
                    .checkpoint(&self.run.id, &format!("{}-made", followup_key(&task.id)))
                    .await?
                    .is_none()
            {
                due.push(task.clone());
            }
        }
        if due.is_empty() {
            return Ok(0);
        }
        self.service
            .store
            .change(&self.run.id, |s, out| {
                if !self.live(s) {
                    return Ok(0);
                }
                let now = Utc::now();
                for task in &due {
                    let mut next = task.clone();
                    next.id = new_id();
                    next.seq = s.tasks.len() + 1;
                    next.title = format!("Follow-up: {}", task.title);
                    next.description = format!(
                        "The builder of task {} ran out of its turn budget. Finish only what its report lists as left, in a small change.\nIts report: {}",
                        task.seq,
                        crate::token_opt::clip(task.review_notes.as_deref().unwrap_or(""), 3_000)
                    );
                    next.status = TaskStatus::Pending;
                    next.assigned_provider = None;
                    next.assigned_model = None;
                    next.assigned_session_id = None;
                    next.worktree_path = None;
                    next.skill_checks = Vec::new();
                    next.review_notes = None;
                    next.fix_attempts = 0;
                    next.tokens_used = 0;
                    next.created_at = now;
                    next.updated_at = now;
                    next.bet = None;
                    s.tasks.push(next);
                    checkpoint(out, &format!("{}-made", followup_key(&task.id)), true);
                }
                Ok(due.len())
            })
            .await
    }
}
