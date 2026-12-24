//! The pure state machine: an item's gates, state, stage and track derived
//! from its flow run snapshot and its stored rows. No IO; every input is a
//! value, so each rule is unit-tested without a database or an agent.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use otto_flows::types::*;
use serde::{Deserialize, Serialize};

use crate::honest::clip;
use crate::types::*;

/// What the item itself knows besides its run.
#[derive(Debug, Clone, Default)]
pub struct ItemFacts {
    /// A person finished it without a pull request.
    pub done_without_pr: bool,
    /// Stopped before a run started.
    pub stopped: bool,
    /// Why the run could not start.
    pub error: Option<String>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Works in a folder outside Git: there is no pull request to open.
    pub outside_git: bool,
    /// Why no pull request can be opened for a finished run.
    pub no_pr: Option<String>,
    /// Repositories of a finished run that can get a pull request and have
    /// none yet, and all the repositories it changed.
    pub prs_left: usize,
    pub repos: usize,
}

/// A person's stored call on a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Accepted,
    Dismissed,
}

/// A gate the run's condition asks for, before it is stored.
#[derive(Debug, Clone, PartialEq)]
pub struct WantedGate {
    /// Identifies the condition: one open gate per key.
    pub key: String,
    pub stage: FactoryStage,
    pub kind: GateKind,
    pub title: String,
    pub body: String,
    pub reference: Option<GateRef>,
    pub actions: Vec<GateAction>,
}

/// A stored gate, as the reconciler needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredGate {
    pub id: String,
    pub key: String,
    pub kind: GateKind,
    pub stage: FactoryStage,
    pub title: String,
    pub status: GateStatus,
}

/// The text the flow's plan-approval pause asks (otto-flows'
/// `PAUSE_QUESTION`); switch to an explicit flag once the question has one.
pub fn is_plan_approval(q: &ThreadFlowQuestion) -> bool {
    q.question == "Review the checklist, then continue"
}

/// Gates about one record (a question, finding or check round): once
/// resolved they stay resolved. The others are conditions of the run
/// (paused, limit, conflict, ready to ship): raised again whenever the
/// condition holds and no gate of that key is open.
pub fn is_record_gate(kind: GateKind) -> bool {
    matches!(
        kind,
        GateKind::Question
            | GateKind::ApprovePlan
            | GateKind::Finding
            | GateKind::CheckDecision
            | GateKind::Permission
            | GateKind::Wait
    )
}

fn action(id: &str, label: &str, style: &str, effect: Option<String>) -> GateAction {
    GateAction {
        id: id.into(),
        label: label.into(),
        style: style.into(),
        needs_answer: false,
        effect,
    }
}

fn answer(mut a: GateAction) -> GateAction {
    a.needs_answer = true;
    a
}

fn stop(run: &ThreadFlowRun) -> GateAction {
    action(
        "stop",
        "Stop",
        "danger",
        Some(format!(
            "Stops the run; what it already changed stays {}",
            changes_at(run)
        )),
    )
}

/// Where the run's changes are: its own branch (every item's run asks for
/// `factory/<key>`) or, for a run without one, the person's checkout.
pub fn changes_at(run: &ThreadFlowRun) -> String {
    match run.branch.as_deref() {
        Some(branch) => format!("on branch {branch}; your checkout is untouched"),
        None => "in your checkout".into(),
    }
}

/// The kind of the step (its position in the run's config).
pub fn step_kind(run: &ThreadFlowRun, step: &ThreadFlowStep) -> Option<StepKind> {
    run.config
        .steps
        .get(step.step_order)
        .filter(|spec| spec.key == step.step_key)
        .or_else(|| run.config.steps.iter().find(|s| s.key == step.step_key))
        .map(|spec| spec.kind)
}

/// Understand → spec, Blueprint → plan, Build → build, Verify → verify,
/// Review → review, Summary → ship.
pub fn stage_of(kind: StepKind) -> FactoryStage {
    use StepKind::*;
    match kind {
        Plan | PlanReview | Scan | VerifyFindings => FactoryStage::Spec,
        TaskList => FactoryStage::Plan,
        Implement | TaskReview | Summary => FactoryStage::Build,
        VerifyGate => FactoryStage::Verify,
        FullReview | FixLoop => FactoryStage::Review,
        FinalSummary => FactoryStage::Ship,
    }
}

pub(crate) fn step_stage(snap: &FlowRunSnapshot, step: &ThreadFlowStep) -> FactoryStage {
    step_kind(&snap.run, step).map_or(FactoryStage::Build, stage_of)
}

/// The stage the run is in.
pub fn current_stage(snap: &FlowRunSnapshot) -> FactoryStage {
    if snap.run.status == RunStatus::Completed {
        return FactoryStage::Ship;
    }
    let current = snap.run.current_step_id.as_ref();
    let step = snap
        .steps
        .iter()
        .find(|s| Some(&s.id) == current)
        .or_else(|| {
            snap.steps.iter().rev().find(|s| {
                matches!(
                    s.status,
                    StepStatus::Running | StepStatus::WaitingInput | StepStatus::Failed
                )
            })
        })
        .or_else(|| (snap.steps.iter().rev()).find(|s| s.status == StepStatus::Completed));
    step.map_or(FactoryStage::Spec, |s| step_stage(snap, s))
}

fn limit_reason(reason: &str) -> bool {
    let r = reason.to_ascii_lowercase();
    r.contains("rate limit") || r.contains("usage limit")
}

/// A merge that did not go through. `reason` is the plain one: "conflict: "
/// in front of a raw error is only its class.
fn conflict_reason(reason: &str) -> bool {
    let r = reason.to_ascii_lowercase();
    r.contains("conflict") || r.contains("since dispatch")
}

/// The checks that apply: one found not relevant is in no count.
fn relevant(snap: &FlowRunSnapshot) -> impl Iterator<Item = &ThreadFlowCheck> {
    (snap.checks.iter()).filter(|c| c.status != CheckStatus::NotRelevant)
}

/// A review step is still working through findings.
fn reviewing(snap: &FlowRunSnapshot) -> bool {
    !snap.run.status.terminal()
        && snap.steps.iter().any(|s| {
            matches!(
                step_kind(&snap.run, s),
                Some(StepKind::FixLoop | StepKind::FullReview)
            ) && !matches!(s.status, StepStatus::Completed | StepStatus::Skipped)
        })
}

/// A confirmed note nobody decided on: optional, so it is shown and stops nothing.
pub fn open_note(f: &ThreadFlowFinding, marks: &HashMap<String, Mark>) -> bool {
    f.severity == Severity::Note
        && f.status == FindingStatus::Verified
        && f.duplicate_of.is_none()
        && !marks.contains_key(&f.id)
}

/// A verified finding no fixer took, which no person decided on yet.
pub fn finding_needs_you(f: &ThreadFlowFinding, marks: &HashMap<String, Mark>) -> bool {
    f.status == FindingStatus::Verified
        && f.severity != Severity::Note
        && f.assigned_task_id.is_none()
        && f.duplicate_of.is_none()
        && !marks.contains_key(&f.id)
}

/// The gates the run asks for now. `settled`: keys of record gates already
/// resolved (never raised again).
pub fn wanted_gates(
    facts: &ItemFacts,
    snap: &FlowRunSnapshot,
    marks: &HashMap<String, Mark>,
    settled: &HashSet<String>,
) -> Vec<WantedGate> {
    let run = &snap.run;
    let stage = current_stage(snap);
    let mut out = Vec::new();
    let mut push = |g: WantedGate| {
        if !(is_record_gate(g.kind) && settled.contains(&g.key)) {
            out.push(g);
        }
    };
    for p in (run.permissions.iter()).filter(|p| p.status == PermissionStatus::Waiting) {
        let mut actions = Vec::new();
        if !p.elsewhere {
            actions = vec![
                action(
                    "allow",
                    "Allow once",
                    "primary",
                    Some("Runs exactly this command, this one time".into()),
                ),
                action(
                    "deny",
                    "Deny",
                    "default",
                    Some("The agent goes on without it".into()),
                ),
                answer(action(
                    "deny_note",
                    "Deny and say why",
                    "ghost",
                    Some("Sends your words to the agent, which goes on without it".into()),
                )),
            ];
        }
        actions.push(stop(run));
        push(WantedGate {
            key: format!("permission:{}", p.id),
            stage: permission_stage(snap, p).unwrap_or(stage),
            kind: GateKind::Permission,
            // The item's status and history repeat it, for every reader.
            title: format!("Permission needed: {} asks to run a command", p.asked_by),
            body: permission_body(p),
            reference: Some(GateRef {
                kind: "permission".into(),
                id: p.id.clone(),
            }),
            actions,
        });
    }
    for w in run.waits.iter().filter(|w| w.asks_person) {
        push(wait_gate(snap, w, wait_stage(snap, w).unwrap_or(stage)));
    }
    for q in snap
        .questions
        .iter()
        .filter(|q| q.status == QuestionStatus::Open)
    {
        let reference = Some(GateRef {
            kind: "question".into(),
            id: q.id.clone(),
        });
        if is_plan_approval(q) {
            let tasks = snap.tasks.len();
            let checks = relevant(snap).count();
            let agents = run.config.max_parallel_agents.min(tasks.max(1));
            push(WantedGate {
                key: format!("plan:{}", q.id),
                stage: FactoryStage::Plan,
                kind: GateKind::ApprovePlan,
                title: "Approve the plan".into(),
                body: format!(
                    "{tasks} task{} and {} check{} are ready. Approve to start building, or send notes first.",
                    plural(tasks),
                    checks,
                    plural(checks)
                ),
                reference,
                actions: vec![
                    action(
                        "approve",
                        "Approve plan",
                        "primary",
                        Some(format!(
                            "Starts Build: {tasks} task{} on up to {agents} agent{} at once",
                            plural(tasks),
                            plural(agents)
                        )),
                    ),
                    answer(action(
                        "change",
                        "Send notes, then continue",
                        "default",
                        Some("Sends your notes to the lead as a direction, then continues".into()),
                    )),
                    stop(run),
                ],
            });
            continue;
        }
        if !q.blocking {
            continue;
        }
        let mut actions: Vec<GateAction> = (q.options.iter().enumerate())
            .map(|(i, o)| {
                let effect = otto_flows::factory_hooks::option_effect(o);
                action(&format!("option:{i}"), o, "default", effect.map(Into::into))
            })
            .collect();
        let style = if actions.is_empty() {
            "primary"
        } else {
            "default"
        };
        actions.push(answer(action(
            "answer",
            "Answer",
            style,
            Some("Sends your answer to the agent that asked; the run continues".into()),
        )));
        actions.push(action(
            "skip",
            "Let the agent decide",
            "ghost",
            Some("Dismisses the question; the agent goes on with its own judgment".into()),
        ));
        actions.push(stop(run));
        let stage = (q.step_key.as_ref())
            .and_then(|k| snap.steps.iter().find(|s| &s.step_key == k))
            .map_or(stage, |s| step_stage(snap, s));
        push(WantedGate {
            key: format!("question:{}", q.id),
            stage,
            kind: GateKind::Question,
            title: clip(&q.question, 200),
            body: q.context.clone(),
            reference,
            actions,
        });
    }
    if !reviewing(snap) {
        let open = !run.status.terminal();
        let checks = relevant(snap).count();
        for f in snap.findings.iter().filter(|f| finding_needs_you(f, marks)) {
            let mut actions = Vec::new();
            if open {
                actions.push(action(
                    "fix",
                    "Fix it",
                    "primary",
                    Some(format!(
                        "Directs the lead to fix it; the {checks} check{} run again afterwards",
                        plural(checks)
                    )),
                ));
            }
            actions.push(action(
                "accept",
                "Accept as a known issue",
                if open { "default" } else { "primary" },
                Some("Ships as is; listed under known issues in the pull request body".into()),
            ));
            actions.push(action(
                "dismiss",
                "Dismiss",
                "ghost",
                Some("Records that it is not a problem; nothing changes in the code".into()),
            ));
            let at = match (f.file_path.as_str(), f.line_start) {
                ("", _) => String::new(),
                (file, Some(line)) => format!("\n\n{file}:{line}"),
                (file, None) => format!("\n\n{file}"),
            };
            push(WantedGate {
                key: format!("finding:{}", f.id),
                stage: FactoryStage::Review,
                kind: GateKind::Finding,
                title: format!("{}: {}", severity(f.severity), clip(&f.title, 180)),
                body: format!("{}{at}", f.claim),
                reference: Some(GateRef {
                    kind: "finding".into(),
                    id: f.id.clone(),
                }),
                actions,
            });
        }
    }
    for c in snap
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::NeedsDecision)
    {
        let rounds = run.config.verify_fix_rounds;
        let (body, effort) = match &c.triage {
            Some(t) => (
                format!("{}\n\nTo fix: {}\nRisk: {}", t.why, t.to_fix, t.risk),
                format!(" (a {} fix)", format!("{:?}", t.effort).to_lowercase()),
            ),
            None => (c.detail.clone(), String::new()),
        };
        push(WantedGate {
            key: format!("check:{}:{}", c.id, c.rounds_allowed),
            stage: FactoryStage::Verify,
            kind: GateKind::CheckDecision,
            title: format!("A check needs your decision: {}", clip(&c.title, 160)),
            body,
            reference: Some(GateRef {
                kind: "check".into(),
                id: c.id.clone(),
            }),
            actions: vec![
                action(
                    "fix",
                    "Keep fixing",
                    "primary",
                    Some(format!(
                        "Gives the fixers {rounds} more round{}{effort}, then runs this check again",
                        plural(rounds as usize)
                    )),
                ),
                action(
                    "skip",
                    "Skip this check",
                    "default",
                    Some("Ships without it; the summary lists it as skipped".into()),
                ),
                action(
                    "not_relevant",
                    "Not relevant",
                    "ghost",
                    Some("Drops it from the checklist".into()),
                ),
            ],
        });
    }
    let reason = crate::honest::run_reason(run).unwrap_or_default();
    match run.status {
        RunStatus::Paused if limit_reason(&reason) => push(WantedGate {
            key: "limit".into(),
            stage,
            kind: GateKind::Limit,
            title: "Paused at a provider limit".into(),
            body: reason,
            reference: None,
            actions: vec![
                action(
                    "resume",
                    "Resume now",
                    "primary",
                    Some(
                        "Retries the step; if the limit has not reset it pauses here again".into(),
                    ),
                ),
                stop(run),
            ],
        }),
        RunStatus::Paused => {
            let budget = reason.starts_with("Budget reached");
            let title = if budget {
                "Budget reached"
            } else if reason.starts_with("Daemon restarted") {
                "Otto restarted: resume when ready"
            } else if reason.contains("rethink") {
                "Paused to rethink the remaining work"
            } else {
                "Paused"
            };
            let step = current_step_title(snap).unwrap_or_else(|| "current".into());
            push(WantedGate {
                key: "resume".into(),
                stage,
                kind: GateKind::Resume,
                title: title.into(),
                body: reason,
                reference: None,
                actions: vec![
                    action(
                        "resume",
                        "Resume",
                        "primary",
                        Some(if budget {
                            format!("Grants one more budget and continues from the {step} step")
                        } else {
                            format!("Continues from the {step} step")
                        }),
                    ),
                    stop(run),
                ],
            });
        }
        RunStatus::Failed if conflict_reason(&reason) => push(WantedGate {
            key: "conflict".into(),
            stage,
            kind: GateKind::Conflict,
            title: if run.branch.is_some() {
                "A change conflicts with the run's branch".into()
            } else {
                "A change conflicts with your checkout".into()
            },
            body: reason,
            reference: None,
            actions: vec![
                action(
                    "retry",
                    "Retry",
                    "primary",
                    Some("Runs the failed step again; resolve the conflict first".into()),
                ),
                stop(run),
            ],
        }),
        _ => {}
    }
    let clean = out.is_empty();
    if clean && ships(facts, snap) {
        let checks = relevant(snap).count();
        let passed = relevant(snap)
            .filter(|c| c.status == CheckStatus::Passed)
            .count();
        let accepted = crate::mapping::known_issues(snap, marks).len();
        let notes = match snap.findings.iter().filter(|f| open_note(f, marks)).count() {
            0 => String::new(),
            1 => " Review has an optional note.".into(),
            n => format!(" Review has {n} optional notes."),
        };
        let no_pr = match &facts.no_pr {
            _ if facts.outside_git => Some(
                "The folder is not in Git, so there is no repository to open a pull request in",
            ),
            reason => reason.as_deref(),
        };
        out.push(WantedGate {
            key: if no_pr.is_some() { "finish" } else { "open_pr" }.into(),
            stage: FactoryStage::Ship,
            kind: GateKind::OpenPr,
            title: if no_pr.is_some() {
                "Ready for you to look at".into()
            } else if facts.repos > 1 {
                "Ready for a pull request in each repository".into()
            } else {
                "Ready for a pull request".into()
            },
            body: format!(
                "{passed} of {} check{} passed; {accepted} known issue{}.{}{notes}",
                checks,
                plural(checks),
                plural(accepted),
                no_pr.map(|why| format!(" {why}.")).unwrap_or_default()
            ),
            reference: None,
            actions: if no_pr.is_some() {
                let place = match snap.run.branch.as_deref() {
                    Some(branch) if !facts.outside_git => format!("on branch {branch}"),
                    _ => "in your folder".into(),
                };
                vec![action(
                    "finish",
                    "Finish",
                    "primary",
                    Some(format!("Marks the item done; the changes are {place}")),
                )]
            } else {
                vec![
                    action(
                        "open_pr",
                        "Open pull request…",
                        "primary",
                        Some("Shows the preview first; nothing is sent until you confirm".into()),
                    ),
                    action(
                        "finish",
                        if facts.repos > 1 {
                            "Finish without opening more"
                        } else {
                            "Finish without a pull request"
                        },
                        "default",
                        Some(match snap.run.branch.as_deref() {
                            Some(branch) => format!(
                                "Marks the item done; the changes stay on branch {branch} \
                             (your checkout is untouched): apply them to your checkout or \
                             open a pull request later"
                            ),
                            None => "Marks the item done; the changes stay uncommitted in your \
                                 checkout"
                                .into(),
                        }),
                    ),
                ]
            },
        });
    }
    out
}

/// A completed run that still waits for its pull request.
fn ships(facts: &ItemFacts, snap: &FlowRunSnapshot) -> bool {
    snap.run.status == RunStatus::Completed
        && !snap.run.config.read_only
        && (snap.run.pull_requests.is_empty() || facts.prs_left > 0)
        && !facts.done_without_pr
}

/// What to store: the wanted gates no open gate holds yet, and the ids of
/// open gates whose condition is gone (expired).
pub fn reconcile(stored: &[StoredGate], wanted: &[WantedGate]) -> (Vec<WantedGate>, Vec<String>) {
    let open: HashSet<&str> = (stored.iter())
        .filter(|g| g.status == GateStatus::Open)
        .map(|g| g.key.as_str())
        .collect();
    let keys: HashSet<&str> = wanted.iter().map(|g| g.key.as_str()).collect();
    let insert = (wanted.iter())
        .filter(|g| !open.contains(g.key.as_str()))
        .cloned()
        .collect();
    let expire = (stored.iter())
        .filter(|g| g.status == GateStatus::Open && !keys.contains(g.key.as_str()))
        .map(|g| g.id.clone())
        .collect();
    (insert, expire)
}

/// Something runs long: the person decides what to do about it.
fn wait_gate(snap: &FlowRunSnapshot, w: &FlowWait, stage: FactoryStage) -> WantedGate {
    WantedGate {
        // One gate per question: "keep waiting" may bring another.
        key: format!("wait:{}:{}", w.id, w.answers.len()),
        stage,
        kind: GateKind::Wait,
        // As with a permission: every reader sees the title.
        title: match w.kind {
            WaitKind::Turn => "An agent takes long: keep waiting?",
            _ => "Something runs long: keep waiting?",
        }
        .into(),
        body: format!("{}\n\n{}", w.what, w.facts),
        reference: Some(GateRef {
            kind: "wait".into(),
            id: w.id.clone(),
        }),
        actions: wait_actions(&snap.run, w),
    }
}

fn wait_actions(run: &ThreadFlowRun, w: &FlowWait) -> Vec<GateAction> {
    let say = |effect: &str| Some(effect.to_string());
    let goes_on = "It runs on; Otto asks again later if it still runs";
    let again = match w.kind {
        WaitKind::Command => "Stops it and runs the same command again",
        WaitKind::Tool => "Stops it; the agent goes on in the same conversation",
        WaitKind::Turn => "Interrupts the agent, which goes on in the same conversation",
    };
    let mut actions = vec![
        action("wait", "Keep waiting", "primary", say(goes_on)),
        action(
            "look",
            "Look closer",
            "default",
            say("Checks what its processes do, then asks again"),
        ),
        action("again", "Stop and try again", "default", say(again)),
    ];
    if w.kind != WaitKind::Command {
        actions.push(answer(action(
            "again_how",
            "Stop and say what to do",
            "ghost",
            say("Sends your words to the agent, which does that instead"),
        )));
    }
    if !w.needed {
        actions.push(action(
            "without",
            "Go on without it",
            "ghost",
            say("Stops it; what it would have shown counts as not verified"),
        ));
    }
    actions.push(stop(run));
    actions
}

/// The stage of the agent that waits.
pub(crate) fn wait_stage(snap: &FlowRunSnapshot, w: &FlowWait) -> Option<FactoryStage> {
    let agent = (snap.agents.iter()).find(|a| Some(&a.id) == w.agent_id.as_ref())?;
    Some(crate::mapping::agent_stage(agent))
}

/// The stage of the agent that asked.
pub(crate) fn permission_stage(snap: &FlowRunSnapshot, p: &FlowPermission) -> Option<FactoryStage> {
    let agent = snap.agents.iter().find(|a| a.id == p.agent_id)?;
    Some(crate::mapping::agent_stage(agent))
}

/// What a request would delete or overwrite, one line per path.
pub(crate) fn held(p: &FlowPermission) -> Vec<String> {
    (p.holds.iter())
        .map(|h| {
            format!(
                "{}: {} file{}, {} bytes, {} with uncommitted work",
                h.path,
                h.files,
                plural(h.files as usize),
                h.bytes,
                h.uncommitted
            )
        })
        .collect()
}

/// All a person needs to decide: the command is never shortened.
fn permission_body(p: &FlowPermission) -> String {
    let mut out = format!("{}\n\nAsked by: {}", p.command, p.asked_by);
    if let Some(reason) = &p.reason {
        out += &format!("\nWhy its CLI asks: {reason}");
    }
    if !p.why.is_empty() {
        out += &format!("\nWhy you decide: {}", p.why);
    }
    let held = held(p);
    if !held.is_empty() {
        out += &format!("\nIt would delete or replace:\n{}", held.join("\n"));
    }
    out
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

pub fn severity(s: Severity) -> &'static str {
    match s {
        Severity::Blocker => "critical",
        Severity::Major => "major",
        Severity::Minor => "minor",
        Severity::Note => "note",
    }
}

fn current_step_title(snap: &FlowRunSnapshot) -> Option<String> {
    let id = snap.run.current_step_id.as_ref()?;
    snap.steps
        .iter()
        .find(|s| &s.id == id)
        .map(|s| s.title.clone())
}

/// The summary fields derived from the run (cached on the item row so the
/// list never loads a run).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Derived {
    pub state: FactoryState,
    pub stage: FactoryStage,
    pub now: String,
    pub waiting_on: Option<String>,
    pub stages: Vec<StageCell>,
    pub active_secs: u64,
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub paused_by: Option<PausedBy>,
}

impl Default for Derived {
    fn default() -> Self {
        Self {
            state: FactoryState::Queued,
            stage: FactoryStage::Spec,
            now: "Queued: not started yet".into(),
            waiting_on: None,
            stages: FactoryStage::TRACK
                .map(|stage| StageCell {
                    stage,
                    status: StageStatus::Pending,
                })
                .to_vec(),
            active_secs: 0,
            finished_at: None,
            paused_by: None,
        }
    }
}

/// An item that has no run (yet).
pub fn derive_without_run(facts: &ItemFacts) -> Derived {
    let mut d = Derived::default();
    if facts.stopped {
        d.state = FactoryState::Stopped;
        d.now = "Stopped before it started".into();
        d.finished_at = facts.finished_at;
    } else if let Some(error) = &facts.error {
        d.state = FactoryState::Failed;
        d.now = clip(&otto_flows::plain_reason(error), 200);
        d.finished_at = facts.finished_at;
    }
    d
}

/// What becomes of an item whose run was deleted (Settings → Storage): it is
/// settled where it stood. A settled one keeps its last summary.
pub fn derive_run_gone(last: &Derived, facts: &ItemFacts, now: DateTime<Utc>) -> Derived {
    let mut d = last.clone();
    if d.state.finished() {
        return d;
    }
    (d.state, d.now) = if facts.done_without_pr {
        (FactoryState::Done, "Done".into())
    } else {
        let text = "Stopped: its run was cleaned up";
        (FactoryState::Stopped, text.into())
    };
    d.waiting_on = None;
    d.paused_by = None;
    d.finished_at = facts.finished_at.or(Some(now));
    for cell in &mut d.stages {
        if !matches!(cell.status, StageStatus::Done | StageStatus::Skipped) {
            cell.status = StageStatus::Pending;
        }
    }
    d
}

/// State, stage, track and the one-line "now" of an item with a run, given
/// its open gates (after [`reconcile`]).
pub fn derive(facts: &ItemFacts, snap: &FlowRunSnapshot, open: &[StoredGate]) -> Derived {
    let run = &snap.run;
    let stage = current_stage(snap);
    let blocking: Vec<&StoredGate> = open.iter().filter(|g| g.kind != GateKind::OpenPr).collect();
    let reason = crate::honest::run_reason(run).unwrap_or_default();
    let lock_wait = snap
        .agents
        .iter()
        .any(|a| a.finished_at.is_none() && a.status == AgentStatus::WaitingLock);
    let verifying = stage == FactoryStage::Verify
        && snap
            .checks
            .iter()
            .any(|c| c.status == CheckStatus::Failed && c.attempts > 0);
    let pr = run.pull_requests.first();
    let shipped = pr.is_some() && facts.prs_left == 0;
    let (state, waiting_on) = match run.status {
        RunStatus::Cancelled => (FactoryState::Stopped, None),
        RunStatus::Failed if open.iter().any(|g| g.kind == GateKind::Conflict) => {
            (FactoryState::NeedsYou, None)
        }
        RunStatus::Failed => (FactoryState::Failed, None),
        RunStatus::Completed if shipped || facts.done_without_pr || run.config.read_only => {
            (FactoryState::Done, None)
        }
        RunStatus::Completed => (FactoryState::NeedsYou, None),
        RunStatus::Paused if open.iter().any(|g| g.kind == GateKind::Limit) => {
            (FactoryState::Waiting, Some(clip(&reason, 160)))
        }
        RunStatus::Paused => (FactoryState::Paused, None),
        RunStatus::Queued => (FactoryState::Queued, None),
        RunStatus::Running | RunStatus::WaitingInput if !blocking.is_empty() => {
            let text = blocking.iter().find_map(|g| match g.kind {
                GateKind::Permission => Some("Your permission to run a command"),
                GateKind::Wait => Some("Your decision about something that runs long"),
                _ => None,
            });
            (FactoryState::NeedsYou, text.map(Into::into))
        }
        _ if lock_wait => (
            FactoryState::Waiting,
            Some(match run.metrics.heavy_lock_queue_depth {
                0 => "Heavy-build lock".to_string(),
                n => format!("Heavy-build lock · {n} queued"),
            }),
        ),
        RunStatus::WaitingInput => (
            FactoryState::Waiting,
            Some("An answer in the flow run".into()),
        ),
        _ if verifying => (FactoryState::Failing, None),
        _ => (FactoryState::Running, None),
    };
    let now = match state {
        FactoryState::NeedsYou => open
            .iter()
            .find(|g| g.kind != GateKind::OpenPr)
            .or(open.first())
            .map_or_else(|| "Needs you".into(), |g| g.title.clone()),
        FactoryState::Waiting => format!("Waiting: {}", waiting_on.clone().unwrap_or_default()),
        FactoryState::Paused if !reason.is_empty() => clip(&reason, 200),
        FactoryState::Paused => "Paused".into(),
        FactoryState::Queued => "Starting".into(),
        FactoryState::Done => match pr {
            Some(_) if run.pull_requests.len() > 1 => {
                format!("{} pull requests opened", run.pull_requests.len())
            }
            Some(pr) => format!("Pull request #{} opened", pr.number),
            None if facts.done_without_pr => match run.branch.as_deref() {
                Some(branch) => format!("Done: the changes are on branch {branch}"),
                None => "Done: the changes are in your checkout".into(),
            },
            None => "Done".into(),
        },
        FactoryState::Stopped => "Stopped".into(),
        FactoryState::Failed => clip(if reason.is_empty() { "Failed" } else { &reason }, 200),
        FactoryState::Running | FactoryState::Failing => {
            let step = current_step_title(snap).unwrap_or_else(|| "Working".into());
            let live = (snap.agents.iter()).filter(|a| a.finished_at.is_none());
            let again = (live.clone().filter_map(|a| a.task_id.as_ref()))
                .map(|task| crate::attempts::of_task(snap, task).0)
                .max();
            let step = match again {
                Some(n) if n > 1 => format!("{step} · attempt {n}"),
                _ => step,
            };
            match live.clone().find_map(crate::honest::agent_activity) {
                Some(line) => clip(&format!("{step} · {line}"), 200),
                None => step,
            }
        }
    };
    let paused_by = (run.status == RunStatus::Paused).then(|| {
        if limit_reason(&reason) || reason.starts_with("Budget reached") {
            PausedBy::Limit
        } else if reason == otto_flows::factory_hooks::INTERRUPTED {
            PausedBy::Restart
        } else if reason.is_empty() || reason == "Paused." {
            PausedBy::Person
        } else {
            PausedBy::Problem
        }
    });
    let finished_at = match state {
        FactoryState::Done => pr
            .map(|p| p.created_at)
            .or(facts.finished_at)
            .or(run.finished_at),
        FactoryState::Stopped | FactoryState::Failed => run.finished_at.or(facts.finished_at),
        _ => None,
    };
    Derived {
        state,
        stage,
        now,
        waiting_on,
        stages: track(facts, snap, open, state),
        active_secs: run.metrics.active_secs,
        finished_at,
        paused_by,
    }
}

/// The six-stage track.
pub fn track(
    facts: &ItemFacts,
    snap: &FlowRunSnapshot,
    open: &[StoredGate],
    state: FactoryState,
) -> Vec<StageCell> {
    let current = current_stage(snap);
    let failing = state == FactoryState::Failing;
    FactoryStage::TRACK
        .map(|stage| {
            let status = stage_status(facts, snap, open, stage, current, failing);
            StageCell { stage, status }
        })
        .to_vec()
}

fn stage_status(
    facts: &ItemFacts,
    snap: &FlowRunSnapshot,
    open: &[StoredGate],
    stage: FactoryStage,
    current: FactoryStage,
    failing: bool,
) -> StageStatus {
    let run = &snap.run;
    if open.iter().any(|g| g.stage == stage) {
        return StageStatus::NeedsYou;
    }
    let steps: Vec<&ThreadFlowStep> = (snap.steps.iter())
        .filter(|s| step_stage(snap, s) == stage)
        .collect();
    let live =
        |s: &&ThreadFlowStep| matches!(s.status, StepStatus::Running | StepStatus::WaitingInput);
    if stage == FactoryStage::Ship {
        let shipped = !run.pull_requests.is_empty() && facts.prs_left == 0;
        return if shipped || facts.done_without_pr {
            StageStatus::Done
        } else if steps.iter().any(live) {
            StageStatus::Running
        } else if run.status == RunStatus::Completed && run.config.read_only {
            StageStatus::Skipped
        } else {
            StageStatus::Pending
        };
    }
    if steps.is_empty() {
        return if stage < current || run.status == RunStatus::Completed {
            StageStatus::Skipped
        } else {
            StageStatus::Pending
        };
    }
    if steps.iter().any(live) {
        return if failing && stage == FactoryStage::Verify {
            StageStatus::Failing
        } else {
            StageStatus::Running
        };
    }
    if steps.iter().any(|s| s.status == StepStatus::Failed) {
        return StageStatus::Failing;
    }
    let settled =
        |s: &&ThreadFlowStep| matches!(s.status, StepStatus::Completed | StepStatus::Skipped);
    // A task's own checks also run while it is built: what fails there is
    // still being worked on, and Verify has not started.
    let failed = |c: &ThreadFlowCheck| c.status == CheckStatus::Failed && !c.evidence.is_empty();
    if stage == FactoryStage::Verify
        && current >= stage
        && !steps.iter().all(settled)
        && snap.checks.iter().any(failed)
    {
        return StageStatus::Failing;
    }
    if steps.iter().all(settled) {
        return if steps.iter().all(|s| s.status == StepStatus::Skipped) {
            StageStatus::Skipped
        } else {
            StageStatus::Done
        };
    }
    StageStatus::Pending
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;
