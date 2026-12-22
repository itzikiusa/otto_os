//! What a run's depth changes in its pipeline: Quick plans in one step and
//! skips the blueprint's coverage reviewer, every depth caps the checks an
//! agent has to judge, and a builder that ran out of its turn budget gets one
//! smaller follow-up task.
use std::collections::{BTreeMap, HashMap};

use chrono::Utc;
use otto_core::new_id;
use serde_json::json;

use super::governor::followup_key;
use super::{CheckDraft, Receipt, Report, Stage};
use crate::service::checkpoint;
use crate::token_opt::title_words;
use crate::types::*;

/// A planned check with the 0-based indexes of the tasks it belongs to.
#[derive(Clone)]
pub(super) struct LinkedCheck {
    pub(super) draft: CheckDraft,
    pub(super) tasks: Vec<usize>,
}

impl LinkedCheck {
    /// Take over `twin`, which states the same thing: its tasks, its priority
    /// when that is higher, and its wording when that says more.
    fn absorb(&mut self, twin: Self) {
        for task in twin.tasks {
            if !self.tasks.contains(&task) {
                self.tasks.push(task);
            }
        }
        let priority = if rank(&twin.draft.priority) < rank(&self.draft.priority) {
            twin.draft.priority.clone()
        } else {
            self.draft.priority.clone()
        };
        if title_words(&twin.draft.title).len() > title_words(&self.draft.title).len() {
            self.draft = twin.draft;
        }
        self.draft.priority = priority;
    }
}

/// Whether one title says all the other does and hardly more. A word that
/// turns the statement around is never "hardly more".
fn repeats(a: &[String], b: &[String]) -> bool {
    let (few, many) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut extra = many.iter().filter(|word| !few.contains(word));
    few.len() >= 3
        && few.iter().all(|word| many.contains(word))
        && few.len() * 5 >= many.len() * 4
        && !extra.any(|w| matches!(w.as_str(), "no" | "not" | "never" | "without" | "only"))
}

fn rank(priority: &str) -> u8 {
    match priority.trim().to_ascii_lowercase().as_str() {
        "high" => 0,
        "low" => 2,
        _ => 1,
    }
}

/// Whether an agent's reading decides the check, not a command's exit code.
fn judged_by_agent(kind: CheckKind) -> bool {
    matches!(kind, CheckKind::Inspect | CheckKind::Ui | CheckKind::Api)
}

/// `1 check`, `2 checks`.
pub(super) fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// A planned title as plain text: it is shown where Markdown is not.
pub(super) fn plain_title(title: &str) -> String {
    title.trim().replace('`', "")
}

/// What stands in the Plan step's summary when Quick plans in one step.
pub(super) const ONE_STEP: &str = "Spec and Plan are done together at Quick depth: one step reads the code and returns the plan, the tasks and the checks.";

impl Stage<'_> {
    /// Whether this blueprint also is the plan: its Plan step was left to it.
    pub(super) fn plans_too(&self, snap: &FlowRunSnapshot) -> Option<usize> {
        let (plan, blueprint) = crate::presets::one_step_plan(&self.run.config)?;
        let left = (snap.steps[plan].output_summary.as_deref())
            .is_some_and(|summary| summary.starts_with(ONE_STEP));
        (left && blueprint == self.step.step_order).then_some(plan)
    }

    /// Whether Build leaves a task's checks to Verify: a Quick run of one
    /// task, whose integrated tree is the task's own, with a Verify to come.
    pub(super) fn verify_checks_it(&self, snap: &FlowRunSnapshot) -> bool {
        self.run.config.depth == FlowDepth::Quick
            && snap.tasks.len() == 1
            && (snap.steps.iter().zip(&self.run.config.steps)).any(|(step, spec)| {
                step.step_order > self.step.step_order
                    && spec.kind == StepKind::VerifyGate
                    && spec.enabled
                    && step.status == StepStatus::Pending
            })
    }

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

    /// The cap as the agents that write the checklist read it.
    pub(super) fn check_limit(&self) -> String {
        let cap = self.run.config.checks_per_task();
        format!(
            "A check whose command gives the verdict is cheap: write as many as the change needs, and always one for the repository's full test suite, if it has one, naming its command once. A check an agent has to judge (inspect, ui, api) is not: at most {cap} per task, and as many again for the change as a whole; over that the least important are left out. Never write two checks that say the same thing."
        )
    }

    /// Fit the plan's checks to the depth before anybody is asked to approve
    /// them: what is recorded afterwards is what runs. A check whose command
    /// gives the verdict is cheap, so the cap counts only the ones an agent
    /// has to judge: per task, and as many again for those of no single task.
    /// Repeats are merged first; then the least important go. Returns what is
    /// kept and a line for the step's summary (empty when nothing changed).
    pub(super) fn fit_checks(
        &self,
        planned: Vec<LinkedCheck>,
        tasks: usize,
    ) -> (Vec<LinkedCheck>, String) {
        let cap = self.run.config.checks_per_task();
        let mut kept: Vec<LinkedCheck> = Vec::new();
        // By kind, command and words: what an exact repeat has in common.
        let mut seen: HashMap<(Option<String>, String, Vec<String>), usize> = HashMap::new();
        let mut kinds: Vec<Option<CheckKind>> = Vec::new();
        let mut merged = 0;
        for check in planned {
            if check.draft.title.trim().is_empty() {
                continue;
            }
            let kind = self
                .check(check.draft.clone(), Vec::new(), 0)
                .map(|c| c.kind);
            let command = check.draft.command.as_deref().unwrap_or_default().trim();
            let key = (
                kind.map(|kind| format!("{kind:?}")),
                command.to_string(),
                title_words(&check.draft.title),
            );
            match seen.get(&key) {
                Some(&twin) => {
                    kept[twin].absorb(check);
                    merged += 1;
                }
                None => {
                    seen.insert(key, kept.len());
                    kept.push(check);
                    kinds.push(kind);
                }
            }
        }
        let words: Vec<Vec<String>> = (kept.iter()).map(|c| title_words(&c.draft.title)).collect();
        let mut groups: BTreeMap<Option<usize>, Vec<usize>> = BTreeMap::new();
        for (i, check) in kept.iter().enumerate() {
            if kinds[i].is_some_and(judged_by_agent) {
                let own = (check.tasks.len() == 1).then(|| check.tasks[0]);
                groups.entry(own).or_default().push(i);
            }
        }
        let mut gone = std::collections::BTreeSet::new();
        let mut left_out = Vec::new();
        for (task, mut own) in groups {
            let cap = if task.is_some() {
                cap
            } else {
                cap * tasks.max(1)
            };
            let mut i = 0;
            while i < own.len() && own.len() > cap {
                let near = (own[i + 1..].iter())
                    .position(|&j| kinds[own[i]] == kinds[j] && repeats(&words[own[i]], &words[j]));
                let Some(near) = near else {
                    i += 1;
                    continue;
                };
                let twin = own.remove(i + 1 + near);
                let check = kept[twin].clone();
                kept[own[i]].absorb(check);
                gone.insert(twin);
                merged += 1;
            }
            own.sort_by_key(|&i| (rank(&kept[i].draft.priority), i));
            for &i in own.iter().skip(cap) {
                left_out.push(plain_title(&kept[i].draft.title));
                gone.insert(i);
            }
        }
        let mut at = 0..;
        kept.retain(|_| !gone.contains(&at.next().unwrap_or_default()));
        let mut note = String::new();
        if merged > 0 {
            note = format!("\nMerged {} that repeated another.", count(merged, "check"));
        }
        if !left_out.is_empty() {
            note = format!(
                "{note}\nLeft out, because {} depth plans at most {} for an agent to judge per task: {}.",
                json!(self.run.config.depth).as_str().unwrap_or_default(),
                count(cap, "check"),
                left_out.join("; ")
            );
        }
        (kept, note)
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
