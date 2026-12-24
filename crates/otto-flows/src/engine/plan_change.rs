//! A change to the plan of an open run. Any worker may ask for one in its
//! result, and so may the person; the lead decides the open requests together
//! in one turn. Lowering the bar needs the plan reviewer's agreement, and what
//! only a person may change stays as it is.
//!
//! Where several tasks are built at once the lead decides beside them, and a
//! request holds back only the tasks and repositories it names. The change is
//! still applied in one step between two turns, never beside a working agent:
//! the step that builds laid out its tasks and repositories when it began, and
//! going back to Build ends that step, so what an agent returns after it would
//! be lost. Tasks the decision does not touch are started until then.
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use otto_core::{Error, Id, Result, cancel_signal::CancelSignal};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::agents::{Call, wait_for_human};
use super::plan_words;
use super::repos::{self, RepoDraft};
use super::tasks::{MAX_CHECKS, MOCKUPS, ONE_COMMAND, standing, task_context, valid_drafts};
use super::{
    CheckDraft, PlannedTask, QuestionDraft, Repo, RepoCheckpoint, Report, Stage, StageChoices,
    TaskDraft, cut, digest, null_as_default,
};
use crate::service::{FlowsService, checkpoint, ensure_open};
use crate::token_opt::{clip, context_file, is_owned};
use crate::types::*;

/// The most changes a run takes from its agents.
pub(crate) const MAX_ASKED: usize = 10;
/// How often one task may go to the lead because its review does not settle.
const MAX_TASK_ASKS: usize = 2;
/// The checkpoint, before a task's id, of the new tasks it goes on after.
pub(super) const AFTER: &str = "after-change:";
/// The checkpoint of the requests being decided together.
const BATCH: &str = "plan-change";
/// The checkpoint of a repository checked out for a change, before the change
/// is applied: followed by its folder and path.
const CUT: &str = "plan-change-cut:";
/// The checkpoint of the steps the blueprint dropped: a change may bring them back.
pub(super) const DROPPED: &str = "plan-dropped-steps";
/// The person's answers to a change that waits for them.
const APPLY: &str = "Apply the change";
const LEAVE: &str = "Leave the plan as it is";
/// How soon a request made while tasks are built is seen.
const LOOK: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 1_000 });
/// Every task, in [`FlowPlanAhead::holds`].
const ALL: &str = "*";

/// The lead's answer: what to change, by the ids it was given.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Decision {
    #[serde(deserialize_with = "null_as_default")]
    refused: Vec<Refusal>,
    goal: Option<String>,
    #[serde(deserialize_with = "null_as_default")]
    repos: Vec<RepoDraft>,
    #[serde(deserialize_with = "null_as_default")]
    tasks: Vec<PlannedTask>,
    #[serde(deserialize_with = "null_as_default")]
    edit_tasks: Vec<TaskEdit>,
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    order: Vec<String>,
    #[serde(deserialize_with = "null_as_default")]
    checklist: Vec<CheckDraft>,
    #[serde(deserialize_with = "null_as_default")]
    edit_checks: Vec<CheckEdit>,
    stages: Option<StageChoices>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Refusal {
    #[serde(deserialize_with = "null_as_default")]
    id: String,
    #[serde(deserialize_with = "null_as_default")]
    reason: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct TaskEdit {
    #[serde(deserialize_with = "null_as_default")]
    id: String,
    title: Option<String>,
    description: Option<String>,
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    owned_files: Vec<String>,
    #[serde(deserialize_with = "null_as_default")]
    drop: bool,
    #[serde(deserialize_with = "null_as_default")]
    reason: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct CheckEdit {
    #[serde(deserialize_with = "null_as_default")]
    id: String,
    title: Option<String>,
    detail: Option<String>,
    command: Option<String>,
    how: Option<String>,
    expect: Option<String>,
    priority: Option<String>,
    metric: Option<Value>,
    #[serde(deserialize_with = "null_as_default")]
    drop: bool,
    #[serde(deserialize_with = "null_as_default")]
    reason: String,
}

/// Whether the plan of a run with this configuration can change on the way:
/// not one that builds nothing, measures bets or tests security targets.
pub(crate) fn allowed(config: &FlowPresetConfig) -> bool {
    !config.read_only
        && !config.keep_only_measured_wins
        && !config.explore_on_miss
        && config.security.is_none()
}

fn undecided(change: &FlowPlanChange) -> bool {
    matches!(
        change.status,
        PlanChangeStatus::Requested | PlanChangeStatus::Waiting
    )
}

/// The lead decided `change` while tasks were built; it is still to be applied.
fn decided_ahead(change: &FlowPlanChange) -> Option<&[Id]> {
    change.ahead.as_ref()?.holds.as_deref()
}

/// Those of the `open` requests to decide together next: the ones the lead
/// already began with, else all of them.
fn together(mut open: Vec<FlowPlanChange>) -> Vec<FlowPlanChange> {
    let batch = |c: &FlowPlanChange| c.ahead.as_ref().map(|a| a.batch.clone());
    if let Some(begun) = open.iter().find_map(batch) {
        open.retain(|c| batch(c).as_ref() == Some(&begun));
    }
    open
}

/// Whether a task may start while requests are open.
#[derive(Clone, Copy, PartialEq)]
enum Hold {
    Free,
    /// Not before the lead decided a request that names nothing.
    Undecided,
    /// Not before the change is applied.
    Held,
}

/// What a request names.
struct Named {
    repos: BTreeSet<String>,
    files: Vec<String>,
}

/// A request is open: it is decided, and applied, before the next step.
pub(super) fn open(run: &ThreadFlowRun) -> bool {
    run.plan_changes.iter().any(undecided)
}

/// A run that ended decides nothing more.
pub(super) fn too_late(run: &mut ThreadFlowRun) {
    for change in run.plan_changes.iter_mut().filter(|c| undecided(c)) {
        change.status = PlanChangeStatus::Refused;
        change.decided_at = Some(Utc::now());
        change.decision = "The run ended before this was decided.".into();
    }
}

/// The repositories run `id` checked out for a change that was never applied:
/// a stop came in between. Its branch there is nobody else's to know of.
pub(crate) async fn left_behind(service: &FlowsService, id: &str) -> Result<Vec<Repo>> {
    let repo: RepoCheckpoint = match service.store.checkpoint(id, "repo").await? {
        Some(repo) => serde_json::from_value(repo)?,
        None => return Ok(Vec::new()),
    };
    let mut left = Vec::new();
    for state in service.store.checkpoints(id, CUT).await? {
        let state: Repo = serde_json::from_value(state)?;
        if !repo.repos.values().any(|r| r.checkout == state.checkout) {
            left.push(state);
        }
    }
    Ok(left)
}

/// The turns that decide a plan never ask to change it.
fn decides(job: &str) -> bool {
    job.starts_with("plan-change-") || job.starts_with("rethink-") || job == repos::JOB
}

/// Words compared without their spacing and case.
fn plain(text: &str) -> String {
    let words: Vec<_> = text.split_whitespace().collect();
    words.join(" ").to_lowercase()
}

/// What a request asks for: two with the same are one.
fn asks_for(change: &FlowPlanChange) -> BTreeSet<String> {
    let repos = (change.repos.iter()).map(|r| format!("{}\n{}", r.path.trim(), plain(&r.work)));
    let mut all: BTreeSet<String> = repos.chain(change.wants.iter().map(|w| plain(w))).collect();
    if all.is_empty() {
        all.insert(plain(&change.reason));
    }
    all
}

/// The change a worker's result asks for, if any.
fn wanted(report: &Report) -> Option<FlowPlanChange> {
    let list = |value: Option<&Value>| match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(rows)) => rows.clone(),
        Some(one) => vec![one.clone()],
    };
    let ask = report.plan_change.as_ref();
    let field = |name: &str| ask.and_then(|a| a.get(name));
    let text = |name: &str| {
        field(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    };
    let mut change = repos::asked(clip(text("reason"), 2_000).to_string(), Vec::new());
    change.evidence = clip(text("evidence"), 4_000).to_string();
    change.repos = (list(field("repos")).into_iter())
        .chain(list(report.needs_repos.as_ref()))
        .filter_map(|row| match row {
            Value::String(path) => Some(RepoDraft {
                path,
                ..RepoDraft::default()
            }),
            row => serde_json::from_value(row).ok(),
        })
        .filter(|r: &RepoDraft| !r.path.trim().is_empty())
        .take(repos::MAX_ADDED)
        .map(|r| FlowPlanRepo {
            path: r.path.trim().to_string(),
            name: String::new(),
            reason: clip(r.reason.trim(), 1_000).to_string(),
            work: clip(r.work.trim(), 4_000).to_string(),
        })
        .collect();
    for (name, label) in [("tasks", "Task"), ("checks", "Check")] {
        for row in list(field(name)).into_iter().take(30) {
            let words = match &row {
                Value::String(words) => words.trim().to_string(),
                row => row.to_string(),
            };
            change
                .wants
                .push(format!("{label}: {}", clip(&words, 2_000)));
        }
    }
    if change.reason.is_empty() {
        change.reason = (change.repos.iter())
            .map(|r| r.reason.clone())
            .find(|r| !r.is_empty())
            .unwrap_or_default();
    }
    let empty = change.repos.is_empty() && change.wants.is_empty() && change.reason.is_empty();
    (!empty).then_some(change)
}

/// Keep an agent's request for the lead: once, and a refused one only again
/// with new evidence.
pub(super) fn register(run: &mut ThreadFlowRun, by: String, change: FlowPlanChange) {
    let what = asks_for(&change);
    if let Some(prior) = (run.plan_changes.iter_mut().rev()).find(|c| asks_for(c) == what) {
        let news = !change.evidence.is_empty() && plain(&prior.evidence) != plain(&change.evidence);
        let waits = undecided(prior);
        if waits || !news {
            if !prior.asked_by.contains(&by) {
                prior.asked_by.push(by);
            }
            if waits && news {
                let both = format!("{}\n{}", prior.evidence, change.evidence);
                prior.evidence = clip(both.trim(), 8_000).to_string();
            }
            if waits {
                let new = (change.waiting.into_iter()).filter(|id| !prior.waiting.contains(id));
                prior.waiting.extend(new.collect::<Vec<_>>());
            }
            return;
        }
    }
    // The first choice of repositories is the plan itself.
    let asked = (run.plan_changes.iter())
        .filter(|c| c.user.is_none() && c.asked_by != ["Plan"])
        .count();
    if asked >= MAX_ASKED {
        if let Some(last) = run.plan_changes.last_mut().filter(|c| c.notes.len() < 40) {
            last.notes.push(format!(
                "Not considered: {by} asked for another change ({}). A run takes at most {MAX_ASKED} from its agents; you can still change the plan.",
                clip(&change.reason, 300)
            ));
        }
        return;
    }
    run.plan_changes.push(FlowPlanChange {
        asked_by: vec![by],
        ..change
    });
}

/// Task `id` goes on only after the lead decided.
pub(super) fn waits(run: &ThreadFlowRun, id: &Id) -> bool {
    (run.plan_changes.iter()).any(|c| undecided(c) && c.waiting.contains(id))
}

/// Whether task `id` may still go to the lead.
fn may_wait(run: &ThreadFlowRun, id: &Id) -> bool {
    allowed(&run.config)
        && (run.plan_changes.iter().filter(|c| c.waiting.contains(id))).count() < MAX_TASK_ASKS
}

/// Bring `task`, whose fixes ran out, to the lead. `false` when the lead has
/// refused this already, or the run or the task has asked often enough.
pub(super) fn ask_about(run: &mut ThreadFlowRun, by: &str, task: &ThreadFlowTask) -> bool {
    let review = clip(task.review_notes.as_deref().unwrap_or_default(), 4_000).to_string();
    let refused = |c: &FlowPlanChange| {
        c.status == PlanChangeStatus::Refused
            && c.waiting.contains(&task.id)
            && plain(&c.evidence).contains(&plain(&review))
    };
    if !may_wait(run, &task.id) || run.plan_changes.iter().any(refused) {
        return false;
    }
    let title = clip(&task.title, 120);
    let reason = format!(
        "Task {} ({title}) still needs fixes after {} attempts",
        task.seq,
        super::tasks::MAX_TASK_FIXES
    );
    let mut change = repos::asked(reason, Vec::new());
    change.wants = vec![format!(
        "Task: settle what the review of task {} asks for",
        task.seq
    )];
    change.evidence = review;
    change.waiting = vec![task.id.clone()];
    register(run, format!("{by} · {title}"), change);
    waits(run, &task.id)
}

/// What the lead last decided about task `id`, for its worker and reviewer.
pub(super) fn said_about(run: &ThreadFlowRun, id: &Id) -> String {
    let last = (run.plan_changes.iter().rev())
        .find(|c| c.waiting.contains(id) && !undecided(c))
        .filter(|c| !c.decision.is_empty());
    last.map_or(String::new(), |c| {
        let what = match c.status {
            PlanChangeStatus::Applied => "changed the plan for this task",
            _ => "did not change the plan for this task",
        };
        format!(
            "\nThe lead read the last review and {what}: {}",
            clip(&c.decision, 2_000)
        )
    })
}

/// The changes a rejected `task` needs in files that are not its own.
/// [`asked_files`] reads the file back.
fn outside(report: &Report, task: &ThreadFlowTask) -> Vec<String> {
    let rows = match &report.outside {
        Some(Value::Array(rows)) => rows.as_slice(),
        _ => return Vec::new(),
    };
    (rows.iter().take(30))
        .filter_map(|row| {
            let field = |name: &str| row.get(name).and_then(Value::as_str).unwrap_or_default();
            let file =
                crate::token_opt::normalize_owned_path(row.as_str().unwrap_or(field("file")));
            (!file.is_empty() && !is_owned(&file, &task.owned_files))
                .then(|| format!("Change {file}: {}", clip(field("change").trim(), 2_000)))
        })
        .collect()
}

/// The files of other tasks a request names, as [`outside`] wrote them.
fn asked_files(change: &FlowPlanChange) -> Vec<String> {
    (change.wants.iter())
        .filter_map(|want| want.strip_prefix("Change ")?.split_once(": "))
        .map(|(file, _)| file.to_string())
        .collect()
}

/// A check only a person changes: theirs, a standing one, or one they judge.
fn persons(check: &ThreadFlowCheck) -> bool {
    standing(check) || check.source == "user" || check.kind == CheckKind::Human
}

/// The task's work is on the run's branch.
fn built(task: &ThreadFlowTask) -> bool {
    task.status == TaskStatus::Done || super::tasks::under_review(task)
}

/// The findings `task` was to fix stand again: nobody builds it. Whether
/// there were any.
pub(crate) fn stands_again(findings: &mut [ThreadFlowFinding], task: &Id) -> bool {
    let mut any = false;
    for f in (findings.iter_mut()).filter(|f| {
        f.status == FindingStatus::Assigned && f.assigned_task_id.as_ref() == Some(task)
    }) {
        f.status = FindingStatus::Verified;
        f.assigned_task_id = None;
        f.updated_at = Utc::now();
        any = true;
    }
    any
}

/// Nobody has worked on the task yet, so it can still be rewritten.
fn untouched(snap: &FlowRunSnapshot, task: &ThreadFlowTask) -> bool {
    task.status == TaskStatus::Pending
        && task.assigned_session_id.is_none()
        && task.fix_attempts == 0
        && !(snap.agents.iter()).any(|a| a.task_id.as_ref() == Some(&task.id))
}

/// The two lists share a file.
fn overlap(a: &[String], b: &[String]) -> bool {
    a.iter().any(|f| is_owned(f, b)) || b.iter().any(|f| is_owned(f, a))
}

/// Tasks in the order they may be built: those whose files overlap run one
/// after the other, as they stand on the board, and one that waits for others
/// (`after`) comes last.
pub(super) fn waves(
    mut tasks: Vec<ThreadFlowTask>,
    after: &HashMap<Id, Vec<Id>>,
) -> Vec<Vec<ThreadFlowTask>> {
    let mut waves: Vec<Vec<ThreadFlowTask>> = Vec::new();
    tasks.sort_by_key(|t| after.contains_key(&t.id));
    for task in tasks {
        let first = after.get(&task.id);
        let before = |t: &ThreadFlowTask| {
            overlap(&t.owned_files, &task.owned_files) || first.is_some_and(|f| f.contains(&t.id))
        };
        let after = (waves.iter())
            .rposition(|w| w.iter().any(before))
            .map_or(0, |i| i + 1);
        match waves.get_mut(after) {
            Some(wave) => wave.push(task),
            None => waves.push(vec![task]),
        }
    }
    waves
}

/// The changes a run applied before its blueprint, with what was asked for.
pub(super) fn before_blueprint(run: &ThreadFlowRun) -> String {
    let rows: Vec<Value> = (run.plan_changes.iter())
        .filter(|c| c.status == PlanChangeStatus::Applied)
        .filter(|c| !c.wants.is_empty() || c.repos.iter().any(|r| !r.work.is_empty()))
        .map(|c| {
            let repos: Vec<_> = (c.repos.iter())
                .map(|r| json!({"repo": r.name, "work": r.work}))
                .collect();
            json!({"reason": c.reason, "repos": repos, "wants": c.wants})
        })
        .collect();
    if rows.is_empty() {
        return String::new();
    }
    format!(
        "\nAsked for before this blueprint; plan the tasks and checks for it: {}",
        clip(&json!(rows).to_string(), 12_000)
    )
}

/// The run's plan changes for its summary; empty when it had none.
pub(super) fn told(run: &ThreadFlowRun) -> String {
    let rows: Vec<Value> = (run.plan_changes.iter())
        .filter(|c| c.asked_by != ["Plan"] || !c.repos.is_empty())
        .map(|c| {
            let by = match &c.user {
                Some(_) => "the person".to_string(),
                None => c.asked_by.join(", "),
            };
            let repos: Vec<_> = c.repos.iter().map(|r| r.name.as_str()).collect();
            json!({"asked_by": by, "reason": c.reason, "status": c.status, "decision": c.decision,
                "repositories": repos, "added": c.added, "edited": c.edited, "dropped": c.dropped,
                "agreed_by": c.agreed_by, "notes": c.notes})
        })
        .collect();
    if rows.is_empty() {
        return String::new();
    }
    format!(
        "\nPlan changes (add a Plan changes section: each with who asked, why, and what was added, edited, dropped or refused):\n{}",
        clip(&json!(rows).to_string(), 12_000)
    )
}

/// What the settled decision will do, one line each.
#[derive(Default)]
struct Settled {
    decision: Decision,
    summary: String,
    repos: Vec<FlowPlanRepo>,
    notes: Vec<String>,
    agreed: Vec<String>,
    /// The lead's turn broke; nobody decided.
    broke: bool,
}

impl Settled {
    /// The tasks that must not start before this is applied: the ones it
    /// edits, drops or orders, and those whose checks it changes.
    fn holds(&self, snap: &FlowRunSnapshot) -> Vec<Id> {
        let d = &self.decision;
        let checks: Vec<&str> = d.edit_checks.iter().map(|e| e.id.trim()).collect();
        let judged = (snap.checks.iter())
            .filter(|c| checks.contains(&c.id.as_str()))
            .flat_map(|c| c.task_ids.iter().cloned());
        let named = (d.edit_tasks.iter().map(|e| &e.id)).chain(&d.order);
        let all: BTreeSet<Id> = (named.map(|id| id.trim().to_string()))
            .chain(judged)
            .collect();
        all.into_iter().collect()
    }
}

impl Stage<'_> {
    /// The request in a worker's result, kept with its receipt.
    pub(super) fn keep_request(&self, snap: &mut FlowRunSnapshot, job: &Call<'_>, report: &Report) {
        if !allowed(&self.run.config) || decides(job.key()) {
            return;
        }
        let task = (job.about()).and_then(|id| snap.tasks.iter().find(|t| &t.id == id));
        let mut change = wanted(report);
        // A fix that needs another task's file, or a new one, is not the
        // worker's: the task waits for the lead.
        if let Some(task) = task
            && job.role() == AgentRole::TaskReviewer
            && report.approved == Some(false)
            && may_wait(&snap.run, &task.id)
        {
            let files = outside(report, task);
            if change.is_some() || !files.is_empty() {
                let mut ask = change.unwrap_or_else(|| {
                    let reason = "What the review asks for needs files that are not the task's";
                    repos::asked(reason.into(), Vec::new())
                });
                ask.wants.extend(files);
                let both = format!("{}\n{}", ask.evidence, report.summary);
                ask.evidence = clip(both.trim(), 8_000).to_string();
                ask.waiting = vec![task.id.clone()];
                change = Some(ask);
            }
        }
        let Some(change) = change else {
            return;
        };
        let who = task.map_or(job.key(), |t| clip(&t.title, 120));
        let by = format!("{} · {who}", self.spec.title);
        register(&mut snap.run, by, change);
    }

    /// How a worker asks for a change, for its prompt.
    pub(super) fn may_ask(&self, job: &Call<'_>) -> &'static str {
        let plans = matches!(self.spec.kind, StepKind::FinalSummary | StepKind::Summary);
        if plans || !allowed(&self.run.config) || decides(job.key()) {
            return "";
        }
        "If the plan itself turns out wrong or incomplete (a repository, task or check is missing, or one no longer fits), finish what you can and add plan_change to your result: {reason, evidence: the file, line or output that shows it, repos: [{path, reason, work: what must change there}], tasks: [string], checks: [string]}. The lead decides; never work around a check or edit outside your files instead.\n"
    }

    /// The lead decides beside the tasks only where several agents may work at once.
    fn decides_beside(&self) -> bool {
        self.spec.kind == StepKind::Implement
            && allowed(&self.run.config)
            && !self.repo.repos.is_empty()
            && self.parallel_agents().min(self.run.config.max_worktrees) > 1
    }

    /// What the undecided `change` is about; `None` when it does not say.
    fn named(&self, change: &FlowPlanChange) -> Option<Named> {
        let files = asked_files(change);
        let repos: BTreeSet<String> = (self.repo.repos.iter())
            .filter(|(rel, repo)| {
                let path = repo.checkout.as_deref().unwrap_or(&repo.root);
                let there = format!("Task: in {path}: ");
                (change.repos.iter().map(|r| r.path.trim()))
                    .any(|asked| asked == path || (!rel.is_empty() && asked == rel.as_str()))
                    || change.wants.iter().any(|w| w.starts_with(&there))
            })
            .map(|(rel, _)| rel.clone())
            .collect();
        // One that is not in the run yet is nobody's.
        let says = !(change.waiting.is_empty()
            && change.repos.is_empty()
            && repos.is_empty()
            && files.is_empty());
        says.then_some(Named { repos, files })
    }

    /// What the open requests mean for task `id`, which has not started.
    fn hold_on(&self, snap: &FlowRunSnapshot, id: &Id) -> Hold {
        if !open(&snap.run) {
            return Hold::Free;
        }
        if !self.decides_beside() {
            return Hold::Held;
        }
        let Some(task) = snap.tasks.iter().find(|t| &t.id == id) else {
            return Hold::Free;
        };
        let working = (snap.tasks.iter())
            .any(|t| matches!(t.status, TaskStatus::InProgress | TaskStatus::InReview));
        let home = self.repo.holding(&task.owned_files).map(|(rel, _)| rel);
        let mut hold = Hold::Free;
        for change in snap.run.plan_changes.iter().filter(|c| undecided(c)) {
            if let Some(held) = decided_ahead(change) {
                // With nobody at work it is applied first.
                if !working || held.iter().any(|h| h == ALL || h == id) {
                    return Hold::Held;
                }
                continue;
            }
            let Some(named) = self.named(change) else {
                hold = Hold::Undecided;
                continue;
            };
            let words = plain(&format!("{} {}", change.reason, change.wants.join(" ")));
            if change.waiting.contains(id)
                || home.is_none_or(|rel| named.repos.contains(rel))
                || named.files.iter().any(|f| is_owned(f, &task.owned_files))
                || words.contains(&plain(&task.title))
            {
                return Hold::Held;
            }
        }
        hold
    }

    /// Task `id` may not start now: the lead first decides what the plan becomes.
    pub(super) fn held(&self, snap: &FlowRunSnapshot, id: &Id) -> bool {
        self.hold_on(snap, id) != Hold::Free
    }

    /// Wait while the lead decides a request that may be about any task. It is
    /// deciding already, beside the tasks at work.
    pub(super) async fn until_decided(&self, id: &Id) -> Result<()> {
        loop {
            let snap = self.service.store.snapshot(&self.run.id).await?;
            if !self.live(&snap)
                || snap.run.status != RunStatus::Running
                || self.hold_on(&snap, id) != Hold::Undecided
                || self.cancel.sleep(LOOK).await
            {
                return Ok(());
            }
        }
    }

    /// The run works: a task that waits for the lead does not stop the others.
    pub(super) async fn goes_on(&self) -> bool {
        (self.service.store.snapshot(&self.run.id).await)
            .is_ok_and(|s| self.live(&s) && s.run.status == RunStatus::Running)
    }

    /// The repositories the open requests are about, whose checks wait until
    /// the change is applied; `None` when all of them wait.
    pub(super) fn repos_held(&self, run: &ThreadFlowRun) -> Option<BTreeSet<String>> {
        let mut held = BTreeSet::new();
        for change in run.plan_changes.iter().filter(|c| undecided(c)) {
            if !self.decides_beside() {
                return None;
            }
            // The tasks it holds are unfinished, or get a task that follows.
            if let Some(tasks) = decided_ahead(change) {
                if tasks.iter().any(|t| t == ALL) {
                    return None;
                }
                continue;
            }
            let named = self.named(change)?;
            held.extend(named.repos);
            held.extend((named.files.into_iter()).filter_map(|file| {
                let (rel, _) = self.repo.holding(&[file])?;
                Some(rel.to_string())
            }));
        }
        Some(held)
    }

    /// Drive the `tasks` of a step and, beside them, have the lead decide what
    /// is asked for meanwhile. `None` also when the step goes on only after
    /// such a decision is applied.
    pub(super) async fn beside_changes(
        &self,
        tasks: impl Future<Output = Result<Option<String>>>,
    ) -> Result<Option<String>> {
        if !self.decides_beside() {
            return tasks.await;
        }
        let over = CancelSignal::new();
        let tasks = async {
            let out = tasks.await;
            over.cancel();
            out
        };
        // A turn under way ends by itself: its answer is kept.
        let lead = async {
            while !over.sleep(LOOK).await {
                if let Err(error) = otto_core::heap(|| self.decide_ahead()).await {
                    tracing::warn!(run_id = %self.run.id, %error, "deciding a plan change beside the tasks");
                }
            }
        };
        let (out, ()) = tokio::join!(tasks, lead);
        let out = out?;
        let run = self.service.store.run(&self.run.id).await?;
        let ready = (run.plan_changes.iter()).any(|c| undecided(c) && c.ahead.is_some());
        Ok(out.filter(|_| !ready))
    }

    /// Have the lead decide the requests it has not seen, and write down which
    /// tasks wait for the change. The turns are kept: [`Self::plan_changes`]
    /// applies the same answer. One that changes nothing ends here.
    async fn decide_ahead(&self) -> Result<()> {
        let store = &self.service.store;
        let unseen = |c: &FlowPlanChange| undecided(c) && decided_ahead(c).is_none();
        if !(store.run(&self.run.id).await?.plan_changes.iter()).any(unseen) {
            return Ok(());
        }
        let batch = store
            .change(&self.run.id, |s, _| {
                if !self.live(s) || s.run.status != RunStatus::Running || self.unplanned(s) {
                    return Ok(Vec::new());
                }
                let all = (s.run.plan_changes.iter()).filter(|c| unseen(c)).cloned();
                let batch = together(all.collect());
                for c in &mut s.run.plan_changes {
                    if batch.iter().any(|b| b.id == c.id) {
                        c.ahead = Some(FlowPlanAhead {
                            batch: batch[0].id.clone(),
                            holds: None,
                        });
                    }
                }
                Ok(batch)
            })
            .await?;
        let Some(first) = batch.first() else {
            return Ok(());
        };
        let job = format!("plan-change-{}", first.id);
        let snap = store.snapshot(&self.run.id).await?;
        let (holds, decision) = match self.decided_on(&job, &batch, &snap, false, false).await {
            Ok(None) => return Ok(()),
            // Asked again when nobody works: a busy moment refuses nothing.
            Ok(Some(settled)) if settled.broke => (vec![ALL.to_string()], String::new()),
            Ok(Some(settled)) => {
                let lines = self.lines(&snap, &settled);
                let d = &settled.decision;
                if lines.is_empty() && d.order.is_empty() && d.stages.is_none() {
                    return self.apply_change(&batch, settled, false).await;
                }
                let said = format!("{}\n- {}", settled.summary, lines.join("\n- "));
                (settled.holds(&snap), clip(&said, 4_000).to_string())
            }
            // It is asked again when nobody works, and may then stop the run.
            Err(error) => {
                tracing::warn!(run_id = %self.run.id, %error, "deciding a plan change beside the tasks");
                (vec![ALL.to_string()], String::new())
            }
        };
        store
            .change(&self.run.id, |s, _| {
                for c in s.run.plan_changes.iter_mut().filter(|c| undecided(c)) {
                    if let Some(ahead) = &mut c.ahead
                        && ahead.batch == first.id
                    {
                        ahead.holds = Some(holds.clone());
                        c.decision.clone_from(&decision);
                    }
                }
                Ok(())
            })
            .await
    }

    /// Settle every open request. `false` ends this drive: the run stopped, or
    /// it goes on from the changed plan.
    pub(super) async fn plan_changes(&self) -> Result<bool> {
        if !allowed(&self.run.config) {
            return self.rethink().await;
        }
        let rethinks = |d: &FlowDirection| d.rethink && d.plan.is_none();
        if !open(self.run) && !self.run.directions.iter().any(rethinks) {
            return Ok(true);
        }
        let store = &self.service.store;
        let kept: Vec<Id> = match store.checkpoint(&self.run.id, BATCH).await? {
            Some(ids) if !ids.is_null() => serde_json::from_value(ids)?,
            _ => Vec::new(),
        };
        let batch = store
            .change(&self.run.id, |s, out| {
                if !self.live(s) {
                    return Ok(Vec::new());
                }
                for d in s.run.directions.clone().iter().filter(|d| rethinks(d)) {
                    if s.run.plan_changes.iter().all(|c| c.id != d.id) {
                        s.run.plan_changes.push(FlowPlanChange {
                            id: d.id.clone(),
                            user: Some(d.by.clone()),
                            asked_at: d.at,
                            ..repos::asked(d.message.clone(), Vec::new())
                        });
                    }
                }
                let waiting = |c: &&FlowPlanChange| undecided(c);
                let all: Vec<FlowPlanChange> =
                    s.run.plan_changes.iter().filter(waiting).cloned().collect();
                // Decided together once, whatever is asked for meanwhile.
                let same: Vec<_> = (all.iter())
                    .filter(|c| kept.contains(&c.id))
                    .cloned()
                    .collect();
                if !same.is_empty() {
                    return Ok(same);
                }
                let batch = together(all);
                let ids: Vec<_> = batch.iter().map(|c| &c.id).collect();
                checkpoint(out, BATCH, ids);
                Ok(batch)
            })
            .await?;
        if batch.is_empty() {
            return Ok(false);
        }
        let snap = store.snapshot(&self.run.id).await?;
        let rethink =
            (batch.iter().rev()).find(|c| snap.run.directions.iter().any(|d| d.id == c.id));
        let job = match rethink {
            Some(change) => format!("rethink-{}", change.id),
            None => format!("plan-change-{}", batch[0].id),
        };
        // Before the blueprint there is no board to change: repositories
        // join, and the blueprint plans the rest.
        let planning = self.unplanned(&snap);
        let Some(mut settled) = self
            .decided_on(&job, &batch, &snap, planning, rethink.is_some())
            .await?
        else {
            return Ok(false);
        };
        if !(self.persons_word(&job, &batch, &snap, &mut settled)).await? {
            return Ok(false);
        }
        self.apply_change(&batch, settled, planning).await?;
        Ok(false)
    }

    /// The blueprint is still to come, or the run has no step that builds. A
    /// board waiting for the person's approval is there already.
    fn unplanned(&self, snap: &FlowRunSnapshot) -> bool {
        let rows = || snap.steps.iter().zip(&self.run.config.steps);
        rows().any(|(row, spec)| {
            spec.kind == StepKind::TaskList
                && snap.tasks.is_empty()
                && !matches!(row.status, StepStatus::Completed | StepStatus::Skipped)
        }) || !rows().any(|(_, spec)| spec.kind == StepKind::Implement && spec.enabled)
    }

    /// The lead's answer to `batch` with the agreement it needs from the plan
    /// reviewer. `None` when the run stopped.
    async fn decided_on(
        &self,
        job: &str,
        batch: &[FlowPlanChange],
        snap: &FlowRunSnapshot,
        planning: bool,
        rethink: bool,
    ) -> Result<Option<Settled>> {
        let decided = self.decide(job, batch, snap, planning, rethink).await?;
        let Some(mut settled) = decided else {
            return Ok(None);
        };
        let agreed = self.second_opinion(job, snap, &mut settled).await?;
        Ok(agreed.then_some(settled))
    }

    /// The lead's answer to `batch`, held to every rule. `None` when the run stopped.
    async fn decide(
        &self,
        job: &str,
        batch: &[FlowPlanChange],
        snap: &FlowRunSnapshot,
        planning: bool,
        rethink: bool,
    ) -> Result<Option<Settled>> {
        let offered = repos::candidates(self.service, &self.run.id).await?;
        let requested = |only_person: bool| -> Vec<RepoDraft> {
            (batch.iter())
                .filter(|c| !only_person || c.user.is_some())
                .flat_map(|c| &c.repos)
                .map(|r| RepoDraft {
                    path: r.path.clone(),
                    reason: r.reason.clone(),
                    work: r.work.clone(),
                })
                .collect()
        };
        if planning && !rethink {
            let mut settled = Settled::default();
            settled.decision.repos = requested(false);
            self.join_checked(batch, &offered, &mut settled).await;
            return Ok(Some(settled));
        }
        let brief = self.change_brief(batch, snap, &offered, planning).await?;
        let mut problem = String::new();
        for attempt in 0..2 {
            let key = match attempt {
                0 => job.to_string(),
                _ => format!("{job}-repair"),
            };
            let prompt = if problem.is_empty() {
                brief.clone()
            } else {
                format!(
                    "{brief}\n\nVALIDATION CORRECTION: your previous answer was rejected ({problem}). Return ONLY the corrected JSON object."
                )
            };
            let report = match self
                .call(Call::new(AgentRole::Planner, &key, &prompt))
                .await
            {
                Ok(Some(receipt)) => receipt.report,
                Ok(None) => return Ok(None),
                // A person's own request is tried again when they continue.
                Err(error) if batch.iter().any(|c| c.user.is_some()) => return Err(error),
                Err(error) => {
                    tracing::warn!(run_id = %self.run.id, %error, "deciding a plan change");
                    let why = format!(
                        "The lead could not decide ({})",
                        clip(&error.public_message(), 300)
                    );
                    let mut settled = Settled {
                        broke: true,
                        notes: vec![format!(
                            "{why}; only the repositories asked for were added."
                        )],
                        ..Settled::default()
                    };
                    settled.decision.repos = requested(false);
                    settled.decision.refused = (batch.iter())
                        .filter(|c| c.repos.is_empty())
                        .map(|c| Refusal {
                            id: c.id.clone(),
                            reason: format!("{why}."),
                        })
                        .collect();
                    self.join_checked(batch, &offered, &mut settled).await;
                    self.fill_tasks(batch, &mut settled);
                    return Ok(Some(settled));
                }
            };
            let mut settled = Settled {
                summary: clip(report.summary.trim(), 2_000).to_string(),
                decision: report.change.unwrap_or_default(),
                ..Settled::default()
            };
            // A person's repository joins whatever the lead thinks of it.
            settled.decision.repos.splice(0..0, requested(true));
            if planning {
                let Decision {
                    repos,
                    goal,
                    refused,
                    ..
                } = settled.decision;
                settled.decision = Decision {
                    refused,
                    goal,
                    repos,
                    ..Decision::default()
                };
            }
            self.join_checked(batch, &offered, &mut settled).await;
            problem = self.fit_tasks(snap, &mut settled);
            if problem.is_empty() || attempt == 1 {
                self.leave_persons(snap, &mut settled);
                if !planning {
                    self.fill_tasks(batch, &mut settled);
                }
                return Ok(Some(settled));
            }
        }
        Ok(None)
    }

    /// The lead's prompt: the requests, the board and what it may answer.
    async fn change_brief(
        &self,
        batch: &[FlowPlanChange],
        snap: &FlowRunSnapshot,
        offered: &[crate::service::RepoCandidate],
        planning: bool,
    ) -> Result<String> {
        let asks: Vec<_> = (batch.iter())
            .map(|c| {
                let by = match c.user {
                    Some(_) => "the person".to_string(),
                    None => c.asked_by.join(", "),
                };
                let repos: Vec<_> = (c.repos.iter())
                    .map(|r| json!({"path": r.path, "reason": r.reason, "work": r.work}))
                    .collect();
                let mut ask = json!({"id": c.id, "asked_by": by, "reason": c.reason, "evidence": c.evidence, "repos": repos, "wants": c.wants});
                if !c.waiting.is_empty() {
                    ask["waiting_tasks"] = json!(c.waiting);
                }
                ask
            })
            .collect();
        let waiting: Vec<&Id> = batch.iter().flat_map(|c| &c.waiting).collect();
        let stuck = if waiting.is_empty() {
            ""
        } else {
            "waiting_tasks are built, but their review still asks for changes, and they go on only after your decision. Edit such a task (edit_tasks: owned_files names the further files it may change, description says how to go on) and its worker gets new attempts with that; or add a task that does the rest, and the waiting one goes on after it. Refuse when the review asks for more than the request needs, and say why: worker and reviewer read it. A task whose attempts ran out stops the run when you refuse.\n"
        };
        let have: Vec<&str> = (self.repo.repos.values())
            .filter_map(|r| r.checkout.as_deref())
            .collect();
        let repos = if self.repo.picked.is_some() {
            format!(
                "A repository you add gets a folder named after its own; use its path as the task's repo. {}\nRepositories you may add:\n{}\n",
                repos::reading(self.repo.base()),
                repos::listed(offered, &have)
            )
        } else {
            "No repository can be added here.\n".into()
        };
        let head = format!(
            "PLAN CHANGE, DECIDE ONLY: do not edit, create or delete any file. You lead this run. Decide the requests below together, after reading the code they point to. Accept what the person's request needs and refuse the rest: a plan that already covers it stays as it is.\nRequests: {}\nGoal: {}\n",
            json!(asks),
            snap.run.goal.as_deref().unwrap_or(&snap.run.prompt),
        );
        // Decided beside the tasks and not on the board yet.
        let before: Vec<&str> = (snap.run.plan_changes.iter())
            .filter(|c| undecided(c) && !batch.iter().any(|b| b.id == c.id))
            .filter(|c| decided_ahead(c).is_some() && !c.decision.is_empty())
            .map(|c| c.decision.as_str())
            .collect();
        let before = match before.is_empty() {
            true => String::new(),
            false => format!(
                "You decided this already; it is applied before your answer and does not show below: {}\n",
                json!(before)
            ),
        };
        let refused = "refused: [{id: the request's, reason}]";
        if planning {
            return Ok(format!(
                "{head}The tasks and the checklist are planned after this. Return one JSON object: {{summary: the revised approach, with trade-offs, risks and how to verify it, change: {{{refused}, goal: only when it changes, repos: [{{path, reason, work}}]}}}}.\n{repos}{}",
                self.prior_summaries().await?
            ));
        }
        let cwd = std::path::Path::new(&self.run.cwd);
        let tasks: Vec<_> = (snap.tasks.iter())
            .map(|t| {
                let mut row = json!({"id": t.id, "seq": t.seq, "title": t.title, "description": clip(&t.description, 2_000), "owned_files": t.owned_files,
                    "status": t.status, "can_be_edited": untouched(snap, t) || waiting.contains(&&t.id), "built": built(t), "report": t.review_notes.as_deref().map(|n| clip(n, 1_000))});
                // Its work is not in the run's folder yet.
                if t.status == TaskStatus::InProgress
                    && let Some(folder) = &t.worktree_path
                {
                    row["works_in"] = json!(folder);
                }
                row
            })
            .collect();
        let checks: Vec<_> = (snap.checks.iter())
            .map(|c| {
                json!({"id": c.id, "title": c.title, "detail": c.detail, "kind": c.kind, "priority": c.priority, "command": c.command, "expect": c.expect,
                    "status": c.status, "tasks": c.task_ids, "only_a_person_changes_it": persons(c)})
            })
            .collect();
        let tasks = context_file(cwd, &self.run.id, "change-tasks.json", &tasks, "id").await?;
        let checks = context_file(cwd, &self.run.id, "change-checks.json", &checks, "id").await?;
        Ok(format!(
            "{head}Return one JSON object: {{summary: what you decided and why, in a few sentences, change: {{{refused}, goal: only when it changes, repos: [{{path, reason, work}}], \
             tasks: [{{title, description, owned_files, read_first, notes, repo, checks: [0-based indexes into checklist, or ids of existing checks, that it must make pass]}}], \
             edit_tasks: [{{id, title, description, owned_files, drop: bool, reason}}], order: [ids of the tasks not started yet, first to last], \
             checklist: [{{title, detail, kind: command|api|ui|metric|inspect|human, priority: high|medium|low, command: {ONE_COMMAND}, how, expect}}], \
             edit_checks: [{{id, title, detail, command, how, expect, priority, drop: bool, reason}}], \
             stages: {{build: bool, task_review: bool, review: bool}}, true to bring back a stage the plan dropped}}}}. Leave out every field that does not change.\n\
             Rules: finished work stays; an edit of a task somebody worked on becomes a task that follows it. Every new task gets a check that fails when its work is missing. Tasks run at the same time unless their files overlap: then in board order. Split a task by editing it to keep one part and adding the others. \
             Dropping or changing a check, or dropping a task, needs a reviewer's agreement: give the evidence that it is wrong, never that it is hard to pass. Never skip or disable a test, push, publish, deploy, or touch production or credentials.\n\
             {MOCKUPS}\n\
             {stuck}{before}{repos}Tasks: {tasks}\nChecklist: {checks}"
        ))
    }

    /// Hold the repositories to add to the rules of the first ones.
    async fn join_checked(
        &self,
        batch: &[FlowPlanChange],
        offered: &[crate::service::RepoCandidate],
        settled: &mut Settled,
    ) {
        let mut asked = std::mem::take(&mut settled.decision.repos);
        if asked.is_empty() {
            return;
        }
        if self.repo.one().is_some() || self.repo.repos.is_empty() {
            settled.notes.push(
                "No repository was added: this run works directly in one folder. Start a run that lets the plan add repositories.".into(),
            );
            return;
        }
        // Agents often name one by its folder alone.
        for draft in &mut asked {
            let mut named = offered.iter().filter(|c| c.name == draft.path.trim());
            if let (Some(only), None) = (named.next(), named.next()) {
                draft.path.clone_from(&only.path);
            }
        }
        let mut have: Vec<(String, String)> = (self.repo.repos.iter())
            .map(|(rel, r)| {
                (
                    rel.clone(),
                    r.checkout.clone().unwrap_or_else(|| r.root.clone()),
                )
            })
            .collect();
        let theirs: BTreeSet<&str> = (batch.iter())
            .filter(|c| c.user.is_some())
            .flat_map(|c| c.repos.iter().map(|r| r.path.as_str()))
            .collect();
        let (person, agents): (Vec<_>, Vec<_>) = asked
            .into_iter()
            .partition(|r| theirs.contains(r.path.trim()));
        for (offered, drafts) in [(None, person), (Some(offered), agents)] {
            let (added, notes) = repos::admit(offered, &drafts, &have).await;
            have.extend(added.iter().map(|r| (r.name.clone(), r.path.clone())));
            settled.repos.extend(added);
            settled.notes.extend(notes);
        }
    }

    /// The folder names a task may work in once the change is applied.
    fn folders(&self, settled: &Settled) -> Vec<String> {
        if self.repo.one().is_some() {
            return Vec::new();
        }
        let mut names: Vec<String> = self.repo.repos.keys().cloned().collect();
        names.extend(settled.repos.iter().map(|r| r.name.clone()));
        names
    }

    /// Give the new tasks, and the new file lists of edited ones, the paths of
    /// the run's folder. Returns what is wrong with those that cannot run,
    /// which are left out.
    fn fit_tasks(&self, snap: &FlowRunSnapshot, settled: &mut Settled) -> String {
        let folders = self.folders(settled);
        let by_path: Vec<(String, String)> = (self.repo.repos.iter())
            .filter_map(|(rel, r)| Some((r.checkout.clone()?, rel.clone())))
            .chain(
                settled
                    .repos
                    .iter()
                    .map(|r| (r.path.clone(), r.name.clone())),
            )
            .collect();
        let fit = |mut planned: PlannedTask| -> Result<PlannedTask> {
            let repo = planned.repo.trim().trim_end_matches('/').to_string();
            let known =
                (by_path.iter().find(|(path, _)| *path == repo)).map(|(_, rel)| rel.clone());
            planned.repo = match (known, folders.as_slice()) {
                (Some(rel), _) => rel,
                (None, [only]) if matches!(repo.as_str(), "" | ".") => only.clone(),
                _ => repo,
            };
            if folders.contains(&planned.repo) {
                let home = planned.repo.clone();
                if planned.task.owned_files.is_empty() {
                    planned.task.owned_files.push(home.clone());
                }
                for file in &mut planned.task.owned_files {
                    let path = crate::token_opt::normalize_owned_path(file);
                    if !is_owned(&path, &folders) {
                        *file = match path.as_str() {
                            "." | "" => home.clone(),
                            path => format!("{home}/{path}"),
                        };
                    }
                }
            }
            // One at a time: tasks that share files run one after the other.
            let mut one = valid_drafts(vec![planned], false, false, &folders)?;
            Ok(one.remove(0))
        };
        let mut problems = Vec::new();
        let tasks = std::mem::take(&mut settled.decision.tasks);
        for planned in tasks.into_iter().take(100) {
            let title = clip(planned.task.title.trim(), 80).to_string();
            match fit(planned) {
                Ok(planned) => settled.decision.tasks.push(planned),
                Err(error) => problems.push(format!("task '{title}': {}", error.public_message())),
            }
        }
        for edit in &mut settled.decision.edit_tasks {
            if edit.drop || edit.owned_files.is_empty() {
                continue;
            }
            let title = (snap.tasks.iter())
                .find(|t| t.id == edit.id.trim())
                .map_or("task", |t| t.title.as_str());
            let draft = TaskDraft {
                title: title.to_string(),
                description: String::new(),
                owned_files: std::mem::take(&mut edit.owned_files),
            };
            match fit(PlannedTask {
                task: draft,
                ..PlannedTask::default()
            }) {
                Ok(planned) => edit.owned_files = planned.task.owned_files,
                Err(error) => problems.push(format!("task '{title}': {}", error.public_message())),
            }
        }
        let problem = problems.join("; ");
        if !problem.is_empty() {
            settled
                .notes
                .push(format!("Left out: {}.", clip(&problem, 1_000)));
        }
        problem
    }

    /// Take out what the lead may not change, with a note for each.
    fn leave_persons(&self, snap: &FlowRunSnapshot, settled: &mut Settled) {
        let Settled {
            decision, notes, ..
        } = settled;
        decision.edit_checks.retain(|e| {
            let check = snap.checks.iter().find(|c| c.id == e.id.trim());
            let note = match check {
                None => format!("Left out: the checklist has no check {}.", clip(&e.id, 80)),
                Some(c) if persons(c) => {
                    format!("“{}” stays as it is: only a person changes it.", c.title)
                }
                Some(_) => return true,
            };
            notes.push(note);
            false
        });
        decision.edit_tasks.retain(|e| {
            let task = snap.tasks.iter().find(|t| t.id == e.id.trim());
            let note = match task {
                None => format!("Left out: the board has no task {}.", clip(&e.id, 80)),
                Some(t) if e.drop && built(t) => {
                    format!("“{}” is built already: its work stays.", t.title)
                }
                Some(t) if e.drop && t.status == TaskStatus::Skipped => return false,
                Some(_) => return true,
            };
            notes.push(note);
            false
        });
    }

    /// Every repository that joins gets a task, also when the lead named none.
    fn fill_tasks(&self, batch: &[FlowPlanChange], settled: &mut Settled) {
        for repo in &settled.repos {
            if settled.decision.tasks.iter().any(|t| t.repo == repo.name) {
                continue;
            }
            let asked = (batch.iter().flat_map(|c| &c.repos)).find(|r| r.path == repo.path);
            let words = [&repo.work, &repo.reason]
                .into_iter()
                .chain(asked.into_iter().flat_map(|r| [&r.work, &r.reason]))
                .find(|w| !w.trim().is_empty());
            settled.decision.tasks.push(PlannedTask {
                task: TaskDraft {
                    title: format!("Change {}", repo.name),
                    description: words.cloned().unwrap_or_else(|| {
                        "Do the part of the request that belongs in this repository.".into()
                    }),
                    owned_files: vec![repo.name.clone()],
                },
                repo: repo.name.clone(),
                ..PlannedTask::default()
            });
        }
    }

    /// Ask the plan reviewer about every check that would be dropped or
    /// changed and every task that would be dropped. Without its agreement
    /// they stay. `false` when the run stopped.
    async fn second_opinion(
        &self,
        job: &str,
        snap: &FlowRunSnapshot,
        settled: &mut Settled,
    ) -> Result<bool> {
        let decision = &settled.decision;
        let checks: Vec<_> = (decision.edit_checks.iter())
            .filter_map(|e| {
                let c = snap.checks.iter().find(|c| c.id == e.id.trim())?;
                Some(json!({"check": {"title": c.title, "detail": c.detail, "kind": c.kind, "priority": c.priority, "command": c.command, "expect": c.expect, "metric": c.metric, "status": c.status,
                    "last_evidence": c.evidence.last().map(|e| clip(&e.summary, 1_000))}, "change": e}))
            })
            .collect();
        let tasks: Vec<_> = (decision.edit_tasks.iter().filter(|e| e.drop))
            .filter_map(|e| {
                let t = snap.tasks.iter().find(|t| t.id == e.id.trim())?;
                Some(json!({"task": {"title": t.title, "description": clip(&t.description, 2_000), "status": t.status}, "drop_because": e.reason}))
            })
            .collect();
        if checks.is_empty() && tasks.is_empty() {
            return Ok(true);
        }
        let added: Vec<_> = (decision.checklist.iter())
            .map(|c| json!({"title": c.title, "command": c.command, "kind": c.kind}))
            .chain((decision.tasks.iter()).map(|t| json!({"new_task": t.task.title})))
            .collect();
        let prompt = format!(
            "REVIEW A PLAN CHANGE: read only. The lead wants to change or drop checks, or drop tasks, while the run is open. Nobody may pass by lowering the bar. Agree only when the code shows that each check is wrong or no longer fits, or that the task is not needed for the person's request, and the request stays covered. A check that is hard to pass is no reason.\n\
             Return one JSON object: {{approved: true or false, summary: why}}.\nThe lead's reasons: {}\nChecks: {}\nTasks to drop: {}\nAdded instead: {}",
            settled.summary,
            json!(checks),
            json!(tasks),
            json!(added),
        );
        let key = format!(
            "plan-change-review-{}",
            job.rsplit("-change-").next().unwrap_or(job)
        );
        let reviewer =
            Call::new(AgentRole::PlanReviewer, &key, &prompt).assignment(self.plan_reviewer());
        let (agrees, why) = match self.call(reviewer).await {
            Ok(None) => return Ok(false),
            Ok(Some(r)) => (r.report.approved == Some(true), r.report.summary),
            Err(error) => {
                tracing::warn!(run_id = %self.run.id, %error, "reviewing a plan change");
                (false, error.public_message())
            }
        };
        if agrees {
            settled.agreed.push("Plan reviewer".into());
            return Ok(true);
        }
        let Settled {
            decision, notes, ..
        } = settled;
        let title = |id: &str| {
            let check = (snap.checks.iter()).find(|c| c.id == id).map(|c| &c.title);
            let task = (snap.tasks.iter()).find(|t| t.id == id).map(|t| &t.title);
            format!("“{}”", check.or(task).map_or("", String::as_str))
        };
        let stay: Vec<_> = (decision.edit_checks.iter().map(|e| title(e.id.trim())))
            .chain((decision.edit_tasks.iter().filter(|e| e.drop)).map(|e| title(e.id.trim())))
            .collect();
        notes.push(format!(
            "{} stay as they were: the plan reviewer did not agree ({}).",
            stay.join(", "),
            clip(why.trim(), 600)
        ));
        decision.edit_checks.clear();
        decision.edit_tasks.retain(|e| !e.drop);
        Ok(true)
    }

    /// What the change does, one line each, for a person to read.
    fn lines(&self, snap: &FlowRunSnapshot, settled: &Settled) -> Vec<String> {
        let d = &settled.decision;
        let mut lines: Vec<String> = (d.goal.iter().map(|g| format!("New goal: {}", g.trim())))
            .chain(
                (settled.repos.iter())
                    .map(|r| format!("Add the repository {} ({}): {}", r.name, r.path, r.reason)),
            )
            .chain((d.tasks.iter()).map(|t| {
                format!(
                    "Add the task “{}”: {}",
                    t.task.title,
                    clip(&t.task.description, 500)
                )
            }))
            .collect();
        for e in &d.edit_tasks {
            let title = (snap.tasks.iter().find(|t| t.id == e.id.trim())).map_or("", |t| &t.title);
            let (verb, what) = match (e.drop, &e.description) {
                (true, _) => ("Drop", ""),
                (false, what) => ("Change", what.as_deref().unwrap_or_default()),
            };
            lines.push(format!(
                "{verb} the task “{title}”: {} {}",
                e.reason,
                clip(what, 500)
            ));
        }
        for c in &d.checklist {
            lines.push(format!(
                "Add the check “{}” {}",
                c.title,
                c.command.as_deref().unwrap_or_default()
            ));
        }
        for e in &d.edit_checks {
            let title = (snap.checks.iter().find(|c| c.id == e.id.trim())).map_or("", |c| &c.title);
            let verb = if e.drop { "Drop" } else { "Change" };
            let to = [
                &e.title,
                &e.detail,
                &e.command,
                &e.how,
                &e.expect,
                &e.priority,
            ];
            let to: Vec<&str> = to.into_iter().flatten().map(String::as_str).collect();
            lines.push(format!(
                "{verb} the check “{title}”: {} {}",
                e.reason,
                clip(&to.join("; "), 500)
            ));
        }
        lines
    }

    /// Ask the person when they approve every gate, or when the change
    /// touches what always waits for them. `false` when the run stopped.
    async fn persons_word(
        &self,
        job: &str,
        batch: &[FlowPlanChange],
        snap: &FlowRunSnapshot,
        settled: &mut Settled,
    ) -> Result<bool> {
        let lines = self.lines(snap, settled);
        // A dropped task or check has its own rule.
        let risky = (lines.iter()).any(|l| !l.starts_with("Drop") && plan_words::waits(l));
        if lines.is_empty() || !(self.run.config.pause_after_planning || risky) {
            return Ok(true);
        }
        let store = &self.service.store;
        let asked_key = format!("{job}-asked");
        let asked = match self.prior(&asked_key).await? {
            Some(id) => serde_json::from_value::<Option<Id>>(id)?,
            None => None,
        };
        let who: Vec<&str> = (batch.iter())
            .flat_map(|c| c.asked_by.iter().map(String::as_str))
            .collect();
        let question = self.question(
            None,
            QuestionDraft {
                question: "Approve this change to the plan?".into(),
                context: clip(
                    &format!(
                        "{}{}\n- {}",
                        settled.summary,
                        if who.is_empty() {
                            String::new()
                        } else {
                            format!("\nAsked for by {}.", who.join(", "))
                        },
                        lines.join("\n- ")
                    ),
                    8_000,
                )
                .to_string(),
                options: vec![APPLY.into(), LEAVE.into()],
            },
        );
        let id = store
            .change(&self.run.id, |s, out| {
                if !self.live(s) {
                    return Ok(None);
                }
                let kept = asked.filter(|id| s.questions.iter().any(|q| &q.id == id));
                let id = kept.unwrap_or_else(|| {
                    let id = question.id.clone();
                    checkpoint(out, &self.key(&asked_key), &id);
                    s.questions.push(question);
                    id
                });
                if (s.questions.iter()).any(|q| q.id == id && q.status == QuestionStatus::Open) {
                    for c in s.run.plan_changes.iter_mut() {
                        if batch.iter().any(|b| b.id == c.id) {
                            c.status = PlanChangeStatus::Waiting;
                        }
                    }
                    wait_for_human(s, &self.step.id, None);
                }
                Ok(Some(id))
            })
            .await?;
        let Some(id) = id else {
            return Ok(false);
        };
        self.notify_waiting(&["Approve this change to the plan?"])
            .await;
        let Some(now) = self.when_runnable().await? else {
            return Ok(false);
        };
        let answer = now.questions.into_iter().find(|q| q.id == id);
        let said = (answer.as_ref())
            .and_then(|q| q.answer.clone())
            .unwrap_or_default();
        let by = answer.and_then(|q| q.answered_by).unwrap_or_default();
        if said.trim().eq_ignore_ascii_case(APPLY) {
            settled.agreed.push(by);
            return Ok(true);
        }
        let reason = match said.trim() {
            "" | LEAVE => "You left the plan as it is.".to_string(),
            said => format!("You left the plan as it is: {}", clip(said, 1_000)),
        };
        *settled = Settled {
            decision: Decision {
                refused: (batch.iter())
                    .map(|c| Refusal {
                        id: c.id.clone(),
                        reason: reason.clone(),
                    })
                    .collect(),
                ..Decision::default()
            },
            summary: reason,
            notes: std::mem::take(&mut settled.notes),
            ..Settled::default()
        };
        Ok(true)
    }

    /// Cut the run's branch in a repository that joins, from the branch the
    /// picked one starts from.
    async fn cut_new(&self, new: &FlowPlanRepo, notes: &mut Vec<String>) -> Result<(Repo, usize)> {
        let base = match &self.repo.picked {
            Some(_) => {
                let (start, note) = repos::start_of(&new.name, &new.path, self.repo.base()).await;
                notes.extend(note);
                start
            }
            None => None,
        };
        cut(self.service, self.run, &new.name, &new.path, base).await
    }

    /// Check out the repositories that join, each once also over a restart.
    async fn check_out(&self, settled: &mut Settled) -> Result<Option<RepoCheckpoint>> {
        if settled.repos.is_empty() {
            return Ok(None);
        }
        let store = &self.service.store;
        let mut repo = self.repo.clone();
        for new in std::mem::take(&mut settled.repos) {
            let key = format!("{CUT}{}:{}", new.name, new.path);
            let kept: Option<Repo> = match store.checkpoint(&self.run.id, &key).await? {
                Some(kept) => serde_json::from_value(kept)?,
                None => None,
            };
            let state = match kept.filter(|r| std::path::Path::new(&r.root).join(".git").exists()) {
                Some(kept) => kept,
                None if self.repo.picked.is_none()
                    && std::path::Path::new(&self.run.cwd).join(&new.name).exists() =>
                {
                    settled.notes.push(format!(
                        "Left out: {}, because the run's folder has another {}.",
                        new.path, new.name
                    ));
                    continue;
                }
                None => match self.cut_new(&new, &mut settled.notes).await {
                    Ok((mut state, dirty)) => {
                        state.reason = Some(new.reason.clone());
                        if dirty > 0 {
                            settled.notes.push(format!(
                                "Your checkout of {} had {dirty} uncommitted change(s). They are not on the run's branch, which starts from the last commit.",
                                new.name
                            ));
                        }
                        store
                            .change(&self.run.id, |_, out| {
                                checkpoint(out, &key, &state);
                                Ok(())
                            })
                            .await?;
                        state
                    }
                    Err(error) => {
                        tracing::warn!(run_id = %self.run.id, path = %new.path, %error, "adding a repository");
                        settled.notes.push(format!(
                            "Left out: {} could not be checked out ({}).",
                            new.path,
                            clip(&error.public_message(), 300)
                        ));
                        continue;
                    }
                },
            };
            repo.repos.insert(new.name.clone(), state);
            settled.repos.push(new);
        }
        // A task planned for a repository that stayed out has nowhere to run.
        let folders: Vec<_> = repo.repos.keys().cloned().collect();
        (settled.decision.tasks).retain(|t| t.repo.is_empty() || folders.contains(&t.repo));
        Ok((!settled.repos.is_empty()).then_some(repo))
    }

    /// Apply the settled change to the run in one step.
    async fn apply_change(
        &self,
        batch: &[FlowPlanChange],
        mut settled: Settled,
        planning: bool,
    ) -> Result<()> {
        let store = &self.service.store;
        let grown = self.check_out(&mut settled).await?;
        let digest = match &grown {
            Some(repo) => digest(self.run, &self.run.cwd, repo).await?,
            None => None,
        };
        let by_plan: Vec<Id> = match store.checkpoint(&self.run.id, DROPPED).await? {
            Some(ids) => serde_json::from_value(ids)?,
            None => Vec::new(),
        };
        // Tasks and checks are written for the repositories the run has now.
        let stage = Stage {
            service: self.service,
            run: self.run,
            step: self.step,
            spec: self.spec,
            repo: grown.as_ref().unwrap_or(self.repo),
            cancel: self.cancel,
            deciding: otto_core::keyed_lock::KeyedLocks::new(),
        };
        let told = store
            .change(&self.run.id, |s, out| {
                if !self.live(s) {
                    return Ok(None);
                }
                if let Some(repo) = &grown {
                    s.run.branches = repo.branches();
                    if digest.is_some() {
                        s.run.context_digest = digest;
                    }
                    checkpoint(out, "repo", repo);
                }
                let mut change = Board::new(&stage, s, &settled, &by_plan);
                change.checks();
                change.tasks();
                change.edit_tasks(batch);
                change.edit_checks();
                change.release(batch, out);
                change.reopen();
                change.steps(out);
                let done = change.done;
                let told = record(s, batch, settled, done, planning);
                checkpoint(out, BATCH, Value::Null);
                // A plan that is being written knew nothing of this: it is
                // written again.
                let applied = |c: &FlowPlanChange| {
                    c.status == PlanChangeStatus::Applied && batch.iter().any(|b| b.id == c.id)
                };
                if planning && s.run.plan_changes.iter().any(applied) {
                    let rows = s.steps.iter().zip(&self.run.config.steps);
                    for (row, _) in rows.filter(|(_, spec)| spec.kind == StepKind::TaskList) {
                        for key in super::tasks::plan_keys() {
                            checkpoint(out, &format!("{}:{key}", row.id), Value::Null);
                        }
                    }
                }
                Ok(Some(told))
            })
            .await?;
        if let Some(told) = told {
            self.service.notify_root(self.run, &told).await;
        }
        Ok(())
    }
}

/// What a change did, one line each.
#[derive(Default)]
struct Done {
    added: Vec<String>,
    edited: Vec<String>,
    dropped: Vec<String>,
    checks_added: Vec<Id>,
    checks_dropped: Vec<Id>,
    notes: Vec<String>,
}

/// The run's rows while one change is applied to them.
struct Board<'a> {
    stage: &'a Stage<'a>,
    s: &'a mut FlowRunSnapshot,
    settled: &'a Settled,
    /// The steps the blueprint dropped.
    by_plan: &'a [Id],
    done: Done,
    /// The new checks by their place in the decision's checklist.
    new_checks: Vec<Option<Id>>,
    /// The tasks this change leaves to build.
    to_build: Vec<Id>,
}

impl<'a> Board<'a> {
    fn new(
        stage: &'a Stage<'a>,
        s: &'a mut FlowRunSnapshot,
        settled: &'a Settled,
        by_plan: &'a [Id],
    ) -> Self {
        let mut done = Done::default();
        if let Some(goal) = (settled.decision.goal.as_deref()).map(str::trim)
            && !goal.is_empty()
            && s.run.goal.as_deref() != Some(goal)
        {
            s.run.goal = Some(clip(goal, 2_000).to_string());
            done.edited.push(format!("Goal: {}", clip(goal, 300)));
        }
        done.added.extend(
            settled
                .repos
                .iter()
                .map(|r| format!("Repository: {}", r.name)),
        );
        Self {
            stage,
            s,
            settled,
            by_plan,
            done,
            new_checks: Vec::new(),
            to_build: Vec::new(),
        }
    }

    fn add_check(&mut self, draft: CheckDraft, tasks: Vec<Id>) -> Option<Id> {
        let seq = self.s.checks.iter().map(|c| c.seq).max().unwrap_or(0) + 1;
        let title = draft.title.clone();
        let check = (self.s.checks.len() < MAX_CHECKS)
            .then(|| self.stage.check(draft, tasks, seq))
            .flatten();
        let Some(check) = check else {
            self.done.notes.push(format!(
                "Left out: the check “{title}” cannot be verified as written."
            ));
            return None;
        };
        let id = check.id.clone();
        self.done.added.push(format!("Check: {}", check.title));
        self.done.checks_added.push(id.clone());
        self.s.checks.push(check);
        Some(id)
    }

    fn checks(&mut self) {
        for draft in self.settled.decision.checklist.clone() {
            let id = self.add_check(draft, Vec::new());
            self.new_checks.push(id);
        }
    }

    /// Add `planned` with its checks; without any, a verifier reads its work.
    fn add_task(&mut self, planned: PlannedTask, checks: Vec<Id>) {
        let seq = self.s.tasks.iter().map(|t| t.seq).max().unwrap_or(0) + 1;
        let mut task = self.stage.task(seq, planned.task);
        task.context = task_context(&planned.read_first, &planned.notes);
        if !self.stage.repo.multi() {
            task.group = planned.group.trim().to_string();
        }
        let mut linked = false;
        for id in checks {
            let Some(check) = (self.s.checks.iter_mut()).find(|c| {
                c.id == id && !matches!(c.status, CheckStatus::NotRelevant | CheckStatus::Skipped)
            }) else {
                continue;
            };
            linked = true;
            // A person's own check judges the whole change as they wrote it.
            if (standing(check) || !persons(check)) && !check.task_ids.contains(&task.id) {
                check.task_ids.push(task.id.clone());
                check.updated_at = Utc::now();
            }
        }
        self.done.added.push(format!("Task: {}", task.title));
        self.to_build.push(task.id.clone());
        if !linked {
            let draft = CheckDraft {
                title: task.title.clone(),
                detail: clip(&task.description, 2_000).to_string(),
                kind: "inspect".into(),
                priority: "high".into(),
                ..CheckDraft::default()
            };
            self.add_check(draft, vec![task.id.clone()]);
        }
        self.s.tasks.push(task);
    }

    fn tasks(&mut self) {
        for planned in self.settled.decision.tasks.clone() {
            let ids = (planned.checks.iter())
                .filter_map(|word| match word.trim().parse::<usize>() {
                    Ok(index) => self.new_checks.get(index).cloned().flatten(),
                    Err(_) => Some(word.trim().to_string()),
                })
                .collect();
            self.add_task(planned, ids);
        }
    }

    fn edit_tasks(&mut self, batch: &[FlowPlanChange]) {
        let settled = self.settled;
        let waiting: Vec<&Id> = batch.iter().flat_map(|c| &c.waiting).collect();
        for edit in &settled.decision.edit_tasks {
            let id = edit.id.trim();
            let Some(at) = self.s.tasks.iter().position(|t| t.id == id) else {
                continue;
            };
            let task = self.s.tasks[at].clone();
            let reason = edit.reason.trim();
            if edit.drop {
                if built(&task) || task.status == TaskStatus::Skipped {
                    continue;
                }
                let row = &mut self.s.tasks[at];
                row.status = TaskStatus::Skipped;
                row.review_notes = Some(format!("Dropped by a plan change: {reason}"));
                row.updated_at = Utc::now();
                // Nobody waits for an answer about work that is gone.
                for q in (self.s.questions.iter_mut()).filter(|q| {
                    q.task_id.as_ref() == Some(&task.id) && q.status == QuestionStatus::Open
                }) {
                    q.status = QuestionStatus::Dismissed;
                    q.answered_at = Some(Utc::now());
                }
                stands_again(&mut self.s.findings, &task.id);
                self.done.dropped.push(format!("Task: {}", task.title));
                continue;
            }
            let given = |field: &Option<String>| {
                field
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
            };
            let (title, description) = (given(&edit.title), given(&edit.description));
            if title.is_none() && description.is_none() && edit.owned_files.is_empty() {
                continue;
            }
            let files = match edit.owned_files.is_empty() {
                true => task.owned_files.clone(),
                false => edit.owned_files.clone(),
            };
            if untouched(self.s, &task) {
                let row = &mut self.s.tasks[at];
                if let Some(title) = title {
                    row.title = super::depth::plain_title(&title);
                }
                if let Some(description) = description {
                    row.description = description;
                }
                row.owned_files = files;
                row.updated_at = Utc::now();
                self.done.edited.push(format!("Task: {}", row.title));
                self.to_build.push(task.id);
                continue;
            }
            // Its review waits for this: it goes on itself, with what it needs.
            if waiting.contains(&&task.id) && task.status == TaskStatus::NeedsFixes {
                let row = &mut self.s.tasks[at];
                for file in files {
                    if !is_owned(&file, &row.owned_files) {
                        row.owned_files.push(file);
                    }
                }
                if let Some(description) = description {
                    row.description = format!("{}\n\n{description}", row.description);
                }
                row.updated_at = Utc::now();
                self.done.edited.push(format!("Task: {}", row.title));
                self.to_build.push(task.id);
                continue;
            }
            // Somebody worked on it: that work stays, and a task follows it.
            let linked = (self.s.checks.iter())
                .filter(|c| c.task_ids.contains(&task.id))
                .map(|c| c.id.clone())
                .collect();
            let planned = PlannedTask {
                task: TaskDraft {
                    title: title.unwrap_or_else(|| format!("Change: {}", task.title)),
                    description: format!(
                        "The plan changed after task {} (“{}”) was worked on: {reason}\nChange its work to match, and keep what still fits.\n{}",
                        task.seq,
                        task.title,
                        description.unwrap_or_default()
                    ),
                    owned_files: files,
                },
                group: task.group.clone(),
                ..PlannedTask::default()
            };
            self.done.edited.push(format!("Task: {}", task.title));
            self.add_task(planned, linked);
        }
        self.reorder();
    }

    /// Give the tasks nobody started the order the lead asked for.
    fn reorder(&mut self) {
        let settled = self.settled;
        let free =
            |s: &FlowRunSnapshot, id: &str| s.tasks.iter().any(|t| t.id == id && untouched(s, t));
        let mut first: Vec<String> = Vec::new();
        for id in settled.decision.order.iter().map(|id| id.trim()) {
            if free(self.s, id) && !first.iter().any(|f| f == id) {
                first.push(id.to_string());
            }
        }
        if first.is_empty() {
            return;
        }
        let rest: Vec<String> = (self.s.tasks.iter())
            .filter(|t| untouched(self.s, t) && !first.contains(&t.id))
            .map(|t| t.id.clone())
            .collect();
        first.extend(rest);
        let mut places: Vec<usize> = (self.s.tasks.iter())
            .filter(|t| first.contains(&t.id))
            .map(|t| t.seq)
            .collect();
        places.sort_unstable();
        let mut moved = false;
        for (id, seq) in first.iter().zip(places) {
            if let Some(task) = self.s.tasks.iter_mut().find(|t| &t.id == id)
                && task.seq != seq
            {
                (task.seq, task.updated_at, moved) = (seq, Utc::now(), true);
            }
        }
        if moved {
            self.s.tasks.sort_by_key(|t| t.seq);
            self.done
                .edited
                .push("Order of the tasks not started yet".into());
        }
    }

    fn edit_checks(&mut self) {
        let settled = self.settled;
        let fresh = self.s.run.config.verify_fix_rounds;
        for edit in &settled.decision.edit_checks {
            let Some(check) =
                (self.s.checks.iter_mut()).find(|c| c.id == edit.id.trim() && !persons(c))
            else {
                continue;
            };
            let now = Utc::now();
            if edit.drop {
                if check.status == CheckStatus::NotRelevant {
                    continue;
                }
                check.status = CheckStatus::NotRelevant;
                check.decision = Some(CheckDecision {
                    decision: CheckDecisionKind::NotRelevant,
                    note: format!("Dropped by a plan change: {}", edit.reason.trim()),
                    by: "plan change".into(),
                    at: now,
                });
                check.updated_at = now;
                self.done.dropped.push(format!("Check: {}", check.title));
                self.done.checks_dropped.push(check.id.clone());
                continue;
            }
            let mut next = check.clone();
            macro_rules! set {
                ($($field:ident),+) => { $(if let Some(v) = &edit.$field { next.$field.clone_from(v); })+ };
            }
            set!(title, detail, how, expect);
            if let Some(command) = edit.command.as_ref().filter(|c| !c.trim().is_empty()) {
                next.command = Some(self.stage.repo.homed(command.clone()));
            }
            if let Some(priority) = &edit.priority
                && let Ok(p) = serde_json::from_value(json!(priority.trim().to_lowercase()))
            {
                next.priority = p;
            }
            if let Some(metric) = edit
                .metric
                .clone()
                .and_then(|m| serde_json::from_value(m).ok())
            {
                next.metric = Some(metric);
            }
            if next == *check {
                continue;
            }
            next.status = CheckStatus::Pending;
            next.triage = None;
            next.decision = None;
            next.rounds_allowed = next.rounds_allowed.max(next.attempts + fresh);
            next.updated_at = now;
            if let Err(error) = crate::service::check_fields(&next, true) {
                self.done.notes.push(format!(
                    "“{}” stays as it is: {}.",
                    check.title,
                    clip(&error.public_message(), 300)
                ));
                continue;
            }
            self.done.edited.push(format!("Check: {}", next.title));
            *check = next;
        }
    }

    /// A pass says nothing about files that change after it.
    fn reopen(&mut self) {
        let files: Vec<String> = (self.s.tasks.iter())
            .filter(|t| self.to_build.contains(&t.id))
            .flat_map(|t| t.owned_files.iter().cloned())
            .collect();
        if files.is_empty() {
            return;
        }
        let touched: Vec<&Id> = (self.s.tasks.iter())
            .filter(|t| overlap(&t.owned_files, &files))
            .map(|t| &t.id)
            .collect();
        let fresh = self.s.run.config.verify_fix_rounds;
        for c in (self.s.checks.iter_mut())
            .filter(|c| c.status == CheckStatus::Passed && c.kind != CheckKind::Human)
        {
            if c.task_ids.is_empty() || c.task_ids.iter().any(|id| touched.contains(&id)) {
                c.status = CheckStatus::Pending;
                c.rounds_allowed = c.rounds_allowed.max(c.attempts + fresh);
                c.updated_at = Utc::now();
            }
        }
    }

    /// Give the tasks that waited for this change new fix attempts, after the
    /// tasks it added.
    fn release(&mut self, batch: &[FlowPlanChange], out: &mut Vec<(&'static str, Value)>) {
        let done = &self.done;
        if done.added.is_empty() && done.edited.is_empty() && done.dropped.is_empty() {
            return;
        }
        let refused = |c: &FlowPlanChange| {
            (self.settled.decision.refused.iter()).any(|r| r.id.trim() == c.id)
        };
        let waited: BTreeSet<Id> = (batch.iter().filter(|c| !refused(c)))
            .flat_map(|c| c.waiting.iter().cloned())
            .chain(self.to_build.iter().cloned())
            .collect();
        let new: Vec<Id> = (self.to_build.iter())
            .filter(|id| !batch.iter().any(|c| c.waiting.contains(id)))
            .cloned()
            .collect();
        for task in (self.s.tasks.iter())
            .filter(|t| t.status == TaskStatus::NeedsFixes && waited.contains(&t.id))
        {
            checkpoint(out, &format!("fix-base:{}", task.id), task.fix_attempts);
            checkpoint(out, &format!("{AFTER}{}", task.id), &new);
            if !self.to_build.contains(&task.id) {
                self.to_build.push(task.id.clone());
            }
        }
    }

    /// Bring back dropped stages, and send the run back to Build when there
    /// is something to build. What is integrated stays.
    fn steps(&mut self, out: &mut Vec<(&'static str, Value)>) {
        use StepKind::*;
        let specs = self.s.run.config.steps.clone();
        let builds = !self.to_build.is_empty();
        let stages = self.settled.decision.stages.clone().unwrap_or_default();
        let back = |kind: StepKind| match kind {
            Implement => builds || stages.build.run == Some(true),
            TaskReview => stages.task_review.run == Some(true),
            FullReview | VerifyFindings | FixLoop => stages.review.run == Some(true),
            _ => false,
        };
        for (row, spec) in self.s.steps.iter_mut().zip(&specs) {
            if row.status == StepStatus::Skipped
                && self.by_plan.contains(&row.id)
                && back(spec.kind)
            {
                row.status = StepStatus::Pending;
                row.output_summary = None;
                row.finished_at = None;
                self.done
                    .edited
                    .push(format!("Stage: {} is back", row.title));
            }
        }
        let here = self.stage.step.step_order;
        let build = specs.iter().position(|s| s.kind == Implement && s.enabled);
        let from = build.filter(|b| builds && *b <= here);
        for (row, spec) in self.s.steps.iter_mut().zip(&specs) {
            let order = row.step_order;
            // What the step remembers of the round that is over.
            let stale: &[&str] = match spec.kind {
                FinalSummary if order == here => &["final"],
                _ if from.is_none_or(|b| order < b) || order > here => continue,
                FullReview => &["full-review-round"],
                FixLoop => &["fix-start-round", "fix-progress", "closing-verify"],
                Summary => &["summary"],
                Implement | TaskReview | VerifyGate | VerifyFindings => &[],
                _ => continue,
            };
            for job in stale {
                checkpoint(out, &format!("{}:{job}", row.id), Value::Null);
            }
            if from.is_some() && row.status != StepStatus::Skipped {
                row.status = StepStatus::Pending;
                row.finished_at = None;
            }
        }
    }
}

/// Write down who asked for what and what came of it. Returns the note for
/// the run's thread.
fn record(
    s: &mut FlowRunSnapshot,
    batch: &[FlowPlanChange],
    settled: Settled,
    done: Done,
    planning: bool,
) -> String {
    let now = Utc::now();
    let Settled {
        decision,
        summary,
        repos,
        mut notes,
        agreed,
        broke: _,
    } = settled;
    notes.extend(done.notes);
    let changed = !(done.added.is_empty() && done.edited.is_empty() && done.dropped.is_empty());
    for d in s
        .run
        .directions
        .iter_mut()
        .filter(|d| batch.iter().any(|c| c.id == d.id))
    {
        d.plan = Some(match summary.is_empty() {
            true => "The plan stays as it is.".into(),
            false => summary.clone(),
        });
    }
    let directed = |id: &Id| s.run.directions.iter().any(|d| &d.id == id);
    let refusal = |c: &FlowPlanChange| -> Option<String> {
        let said = (decision.refused.iter()).find(|r| r.id.trim() == c.id);
        // A person's repository is not the lead's to refuse.
        if let Some(said) = said.filter(|_| c.user.is_none() || c.repos.is_empty() || !changed) {
            return Some(said.reason.trim().to_string());
        }
        (!changed && !directed(&c.id) && !(planning && !c.wants.is_empty())).then(|| {
            if summary.is_empty() {
                "Nothing in the plan had to change.".into()
            } else {
                summary.clone()
            }
        })
    };
    let settled: Vec<(Id, Option<String>)> =
        batch.iter().map(|c| (c.id.clone(), refusal(c))).collect();
    let mut told = false;
    let mut line = String::from("↻ Plan change.");
    for (id, refused) in settled {
        let Some(c) = s.run.plan_changes.iter_mut().find(|c| c.id == id) else {
            continue;
        };
        c.decided_at = Some(now);
        c.ahead = None;
        c.repos
            .retain_mut(|r| match repos.iter().find(|a| a.path == r.path) {
                Some(added) => {
                    r.name.clone_from(&added.name);
                    true
                }
                None => false,
            });
        if let Some(reason) = refused {
            c.status = PlanChangeStatus::Refused;
            c.repos.clear();
            c.decision = reason;
            line.push_str(&format!(
                "\nRefused: {} ({})",
                clip(&c.reason, 300),
                clip(&c.decision, 300)
            ));
            continue;
        }
        c.status = PlanChangeStatus::Applied;
        c.decision.clone_from(&summary);
        if told {
            c.notes
                .push("Decided together with the request before it.".into());
            continue;
        }
        told = true;
        for r in &repos {
            if !c.repos.iter().any(|have| have.path == r.path) {
                c.repos.push(r.clone());
            }
        }
        c.agreed_by = (!agreed.is_empty()).then(|| agreed.join(", "));
        c.added.clone_from(&done.added);
        c.edited.clone_from(&done.edited);
        c.dropped.clone_from(&done.dropped);
        c.checks_added.clone_from(&done.checks_added);
        c.checks_dropped.clone_from(&done.checks_dropped);
        for (verb, rows) in [
            ("Added", &c.added),
            ("Changed", &c.edited),
            ("Dropped", &c.dropped),
        ] {
            if !rows.is_empty() {
                line.push_str(&format!("\n{verb}: {}", clip(&rows.join("; "), 1_000)));
            }
        }
    }
    if let Some(first) =
        (s.run.plan_changes.iter_mut()).find(|c| batch.iter().any(|b| b.id == c.id))
    {
        first.notes.extend(notes);
    }
    line
}

impl FlowsService {
    /// Why [`Self::add_repository`] would refuse this, before anything is
    /// changed for it; else the run, the repository's real path and whether
    /// the run has it.
    pub async fn takes_repository(
        self: &Arc<Self>,
        id: &str,
        path: &str,
        note: &str,
    ) -> Result<(FlowRunSnapshot, String, bool)> {
        self.initialize().await?;
        if note.trim().len() > 2_000 {
            return Err(Error::Invalid("keep the note under 2000 bytes".into()));
        }
        let snap = self.store.snapshot(id).await?;
        ensure_open(&snap)?;
        let repo: Option<RepoCheckpoint> = match self.store.checkpoint(id, "repo").await? {
            Some(kept) => Some(serde_json::from_value(kept)?),
            None => None,
        };
        let grows = match &repo {
            Some(repo) => repo.multi() && repo.own_branch(),
            None => repos::picks(&snap.run.config),
        };
        if !grows || !allowed(&snap.run.config) {
            return Err(Error::Conflict(
                "this run works directly in one folder: start one that lets the plan add repositories".into(),
            ));
        }
        let path = repos::vet(None, path).await.map_err(Error::Invalid)?;
        let have: Vec<String> = match &repo {
            Some(repo) => (repo.repos.values())
                .filter_map(|r| r.checkout.clone())
                .collect(),
            None => vec![snap.run.cwd.clone()],
        };
        let present = have.contains(&path);
        if !present
            && let Some(other) =
                repos::same_repository(&path, have.iter().map(String::as_str)).await
        {
            return Err(Error::Conflict(format!(
                "{path} is another checkout of {other}, where the run works already"
            )));
        }
        Ok((snap, path, present))
    }

    /// A person adds a repository to an open run, whether it is running or
    /// paused: the lead gives it its tasks at the next safe point. The caller
    /// checked that this person may pick the repository at `path`. Adding one
    /// the run has changes nothing, unless `note` says what to do there.
    pub async fn add_repository(
        self: &Arc<Self>,
        id: &str,
        user: &Id,
        path: &str,
        note: &str,
    ) -> Result<FlowRunSnapshot> {
        let note = note.trim();
        let (snap, path, present) = self.takes_repository(id, path, note).await?;
        if present && note.is_empty() {
            return Ok(snap);
        }
        let mut change = repos::asked(note.to_string(), Vec::new());
        change.user = Some(user.clone());
        if present {
            change.wants.push(format!("Task: in {path}: {note}"));
        } else {
            change.repos.push(FlowPlanRepo {
                path,
                name: String::new(),
                reason: match note {
                    "" => "Added by you".into(),
                    note => note.to_string(),
                },
                work: note.to_string(),
            });
        }
        self.store
            .change(id, |snap, _| {
                ensure_open(snap)?;
                let what = asks_for(&change);
                if !(snap.run.plan_changes.iter()).any(|c| undecided(c) && asks_for(c) == what) {
                    snap.run.plan_changes.push(change);
                }
                Ok(())
            })
            .await?;
        self.snapshot(id).await
    }
}
