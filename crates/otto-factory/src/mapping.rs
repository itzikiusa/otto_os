//! A flow run snapshot as the sections of a Factory item's detail. Pure:
//! the excerpts (file reads) and names (user lookups) are filled in by the
//! service.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use otto_core::agent_runtime::TurnTokenUsage;
use otto_flows::types::*;

use crate::honest::{self, clip};
use crate::machine::{Derived, Mark, severity, step_kind};
use crate::types::*;

pub fn questions(snap: &FlowRunSnapshot, names: &HashMap<String, String>) -> Vec<FactoryQuestion> {
    (snap.questions.iter())
        .map(|q| {
            let (status, by) = match q.status {
                QuestionStatus::Open => ("open", None),
                QuestionStatus::AnsweredUser => ("answered", Some("you")),
                QuestionStatus::AnsweredAi => ("answered", Some("otto")),
                QuestionStatus::Dismissed => ("dismissed", None),
            };
            FactoryQuestion {
                id: q.id.clone(),
                text: q.question.clone(),
                why: Some(q.context.clone()).filter(|c| !c.trim().is_empty()),
                blocking: q.blocking,
                status: status.into(),
                answer: q.answer.clone(),
                answered_by: by.map(str::to_string),
                answered_by_name: (by == Some("you"))
                    .then(|| q.answered_by.as_ref().and_then(|id| names.get(id).cloned()))
                    .flatten(),
                asked_at: q.created_at,
            }
        })
        .collect()
}

/// Each decided permission request: who decided what, on which command, why,
/// and what an allowed delete held.
pub fn permission_log(
    snap: &FlowRunSnapshot,
    names: &HashMap<String, String>,
) -> Vec<FactoryLogEntry> {
    (snap.run.permissions.iter())
        .filter_map(|p| {
            let at = p.decided_at?;
            let who = p.decided_by.as_deref();
            let (by, name) = match who {
                Some(BY_AI) => ("agent", None),
                Some(BY_RULE) | None => ("otto", None),
                Some(id) => ("you", names.get(id).cloned()),
            };
            let verb = match (p.status, who) {
                (PermissionStatus::Allowed, Some(BY_AI)) => "Allowed once by an AI of another role",
                (PermissionStatus::Allowed, _) => "Allowed once",
                (PermissionStatus::Denied, Some(BY_AI)) => "Denied by an AI of another role",
                (PermissionStatus::Denied, Some(BY_RULE)) => "Denied by Otto's own check",
                (PermissionStatus::Denied, _) => "Denied",
                _ => "Permission request withdrawn",
            };
            let waited = p.waited_ms(at) / 1000;
            // Blank for a reader who may not open the thread.
            let mut text = match p.command.as_str() {
                "" => verb.to_string(),
                command => format!("{verb}: {command}"),
            };
            for (label, value) in [
                ("Asked by", Some(p.asked_by.as_str())),
                ("Why its CLI asked", p.reason.as_deref()),
                ("Why", Some(p.why.as_str())),
            ] {
                if let Some(value) = value.filter(|v| !v.trim().is_empty()) {
                    text += &format!("\n{label}: {value}");
                }
            }
            let held = crate::machine::held(p);
            if !held.is_empty() {
                text += &format!("\nWhat was there: {}", held.join("; "));
            }
            text += &format!("\nWaited: {waited} s");
            Some(FactoryLogEntry {
                at,
                by: by.into(),
                by_name: name,
                text,
                stage: crate::machine::permission_stage(snap, p),
            })
        })
        .collect()
}

/// Each decision about something that ran long: who decided what, after how
/// long, and why.
pub fn wait_log(snap: &FlowRunSnapshot, names: &HashMap<String, String>) -> Vec<FactoryLogEntry> {
    let told = |w: &FlowWait, a: &FlowWaitAnswer| {
        let (by, by_name) = match a.by.as_str() {
            BY_AI => ("agent", None),
            BY_RULE => ("otto", None),
            id => ("you", names.get(id).cloned()),
        };
        let verb = match a.word {
            WaitWord::Wait => "Kept waiting",
            WaitWord::Look => "Looked closer",
            WaitWord::Again => "Stopped and tried again",
            WaitWord::Without => "Went on without it",
        };
        // Blank for a reader who may not open the thread.
        let mut text = match w.what.as_str() {
            "" => verb.to_string(),
            what => format!("{verb}: {what}"),
        };
        for (label, value) in [("Why", &a.reason), ("Instead", &a.how)] {
            if !value.trim().is_empty() {
                text += &format!("\n{label}: {value}");
            }
        }
        text += &format!("\nIt had run for {} s", a.elapsed_secs);
        FactoryLogEntry {
            at: a.at,
            by: by.into(),
            by_name,
            text,
            stage: crate::machine::wait_stage(snap, w),
        }
    };
    (snap.run.waits.iter())
        .flat_map(|w| w.answers.iter().map(move |a| told(w, a)))
        .collect()
}

pub fn task_status(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Pending => "pending",
        TaskStatus::InProgress
        | TaskStatus::ReadyForReview
        | TaskStatus::InReview
        | TaskStatus::NeedsFixes => "running",
        TaskStatus::Done => "done",
        TaskStatus::NeedsInput => "blocked",
        // Set aside (a stop, a dropped stage): `skipped` extends the contract.
        TaskStatus::Skipped => "skipped",
    }
}

pub fn plan(snap: &FlowRunSnapshot) -> FactoryPlan {
    // The plan itself; a blueprint step only counts its tasks and checks.
    let of =
        |kind: StepKind| (snap.steps.iter()).filter(move |s| step_kind(&snap.run, s) == Some(kind));
    let approach = of(StepKind::Plan)
        .chain(of(StepKind::TaskList))
        .find_map(|s| s.output_summary.clone().filter(|o| !o.trim().is_empty()))
        .map(|s| honest::clip_lines(&s, 64 * 1024));
    let tasks = (snap.tasks.iter())
        .map(|t| {
            let owner = (snap.agents.iter())
                .rev()
                .find(|a| a.task_id.as_ref() == Some(&t.id))
                .map_or_else(|| "lead".to_string(), |a| a.label.clone());
            let (attempt, retry_reason) = crate::attempts::of_task(snap, &t.id);
            FactoryTask {
                attempt,
                max_attempts: crate::attempts::most_of_task(snap, &t.id),
                retry_reason,
                id: t.id.clone(),
                title: t.title.clone(),
                files: t.owned_files.clone(),
                owner,
                provider: t.assigned_provider.clone(),
                status: task_status(t.status).into(),
            }
        })
        .collect();
    FactoryPlan {
        approach,
        // otto-flows keeps no separate risk list in slice 1.
        risks: Vec::new(),
        tasks,
    }
}

pub fn check_status(status: CheckStatus) -> &'static str {
    match status {
        CheckStatus::Pending => "pending",
        CheckStatus::Passed => "passed",
        CheckStatus::Failed => "failed",
        CheckStatus::NeedsDecision => "blocked",
        CheckStatus::Skipped | CheckStatus::NotRelevant => "waived",
    }
}

pub fn checks(snap: &FlowRunSnapshot) -> Vec<FactoryCheck> {
    (snap.checks.iter())
        .map(|c| {
            let last = c.evidence.iter().max_by_key(|e| (e.round, e.at));
            let kind = match c.kind {
                CheckKind::Command | CheckKind::Api | CheckKind::Metric => "command",
                CheckKind::Ui => "screenshot",
                CheckKind::Inspect | CheckKind::Human => "manual",
            };
            let blocked_reason = match c.status {
                CheckStatus::NeedsDecision => Some(
                    c.triage
                        .as_ref()
                        .map_or_else(|| "Needs a decision".into(), |t| t.why.clone()),
                ),
                _ => None,
            };
            FactoryCheck {
                id: c.id.clone(),
                title: c.title.clone(),
                criterion_id: None,
                task_ids: c.task_ids.clone(),
                kind: kind.into(),
                command: c
                    .command
                    .clone()
                    .or_else(|| last.and_then(|e| e.command.clone())),
                status: check_status(c.status).into(),
                run_by: honest::check_run_by(last),
                judged: last.is_some_and(honest::judged),
                exit_code: last.and_then(|e| e.exit_code),
                duration_secs: honest::check_duration_secs(last),
                output_tail: last
                    .map(|e| e.output_tail.clone())
                    .filter(|t| !t.is_empty())
                    .map(|t| clip(&t, 4_000)),
                preexisting: c.preexisting,
                blocked_reason,
                at: last.map(|e| e.at),
            }
        })
        .collect()
}

/// The verify→build rounds: one per verification round any check ran.
pub fn attempts(snap: &FlowRunSnapshot) -> Vec<FactoryAttempt> {
    let mut rounds: Vec<u32> = (snap.checks.iter())
        .flat_map(|c| c.evidence.iter().map(|e| e.round))
        .filter(|r| *r > 0)
        .collect();
    rounds.sort_unstable();
    rounds.dedup();
    rounds
        .into_iter()
        .filter_map(|n| {
            let rows: Vec<(&ThreadFlowCheck, &CheckEvidence)> = (snap.checks.iter())
                .flat_map(|c| {
                    (c.evidence.iter())
                        .filter(move |e| e.round == n)
                        .map(move |e| (c, e))
                })
                .collect();
            let at = rows.iter().map(|(_, e)| e.at).min()?;
            let failing: Vec<String> = (rows.iter())
                .filter(|(_, e)| !e.passed)
                .map(|(c, _)| c.id.clone())
                .collect();
            let metric = (rows.iter()).find_map(|(c, e)| {
                let m = c.metric.as_ref()?;
                Some(
                    format!("{} {} {}", m.name, e.value?, m.unit)
                        .trim()
                        .to_string(),
                )
            });
            Some(FactoryAttempt {
                n,
                at,
                summary: format!(
                    "Round {n}: {} of {} check{} passed",
                    rows.len() - failing.len(),
                    rows.len(),
                    if rows.len() == 1 { "" } else { "s" }
                ),
                failing_check_ids: failing,
                metric,
            })
        })
        .collect()
}

/// What people decided about the run's findings: Factory's `marks` and what
/// the run itself records. Everything that counts findings reads this.
pub fn decisions(
    snap: &FlowRunSnapshot,
    mut marks: HashMap<String, Mark>,
) -> HashMap<String, Mark> {
    for f in snap.findings.iter().filter(|f| f.accepted()) {
        marks.insert(f.id.clone(), Mark::Accepted);
    }
    marks
}

/// A finding's Factory status and note: a person's decision first, then the
/// run's status. It is being fixed only while the run goes on and its fix
/// task is not over; one that stands after that is open.
pub fn finding_status(
    f: &ThreadFlowFinding,
    snap: &FlowRunSnapshot,
    marks: &HashMap<String, Mark>,
) -> (&'static str, Option<String>) {
    match marks.get(&f.id) {
        Some(Mark::Accepted) => return ("accepted", Some("Accepted as a known issue".into())),
        Some(Mark::Dismissed) => return ("dismissed", Some("Dismissed by a person".into())),
        None => {}
    }
    let fixing = !snap.run.status.terminal()
        && f.assigned_task_id.as_ref().is_some_and(|id| {
            let task = snap.tasks.iter().find(|t| &t.id == id);
            task.is_none_or(|t| !matches!(t.status, TaskStatus::Done | TaskStatus::Skipped))
        });
    let note = f.verifier_note.clone().filter(|n| !n.trim().is_empty());
    match f.status {
        FindingStatus::Verified | FindingStatus::Assigned if fixing => ("fixing", note),
        FindingStatus::Verified | FindingStatus::Assigned => ("open", note),
        FindingStatus::Unverified => ("open", note.or(Some("Not verified yet".into()))),
        FindingStatus::Fixed | FindingStatus::Reverified => ("fixed", note),
        FindingStatus::Refuted | FindingStatus::Deduped => ("dismissed", note),
    }
}

/// The findings, duplicates folded into their primary.
pub fn findings(snap: &FlowRunSnapshot, marks: &HashMap<String, Mark>) -> Vec<FactoryFinding> {
    (snap.findings.iter())
        .filter(|f| f.duplicate_of.is_none())
        .map(|f| {
            let (status, status_note) = finding_status(f, snap, marks);
            let model = (f.reviewer_session_id.as_ref())
                .and_then(|s| {
                    snap.agents
                        .iter()
                        .find(|a| a.session_id.as_ref() == Some(s))
                })
                .map(|a| match &a.model {
                    Some(m) => format!("{} · {m}", a.provider),
                    None => a.provider.clone(),
                });
            let reviewer = match (f.lens.trim(), model) {
                ("", m) => m,
                (lens, Some(m)) => Some(format!("{lens} · {m}")),
                (lens, None) => Some(lens.to_string()),
            };
            FactoryFinding {
                id: f.id.clone(),
                severity: severity(f.severity).into(),
                title: f.title.clone(),
                claim: f.claim.clone(),
                file: Some(f.file_path.clone()).filter(|p| !p.is_empty()),
                line: f.line_start,
                excerpt: None,
                status: status.into(),
                status_note,
                reviewer,
            }
        })
        .collect()
}

pub(crate) fn agent_stage(a: &ThreadFlowAgent) -> FactoryStage {
    match a.role {
        AgentRole::Planner | AgentRole::PlanReviewer | AgentRole::Scanner => FactoryStage::Spec,
        AgentRole::Conductor => FactoryStage::Plan,
        AgentRole::Implementer | AgentRole::TaskReviewer => FactoryStage::Build,
        // The checklist verifier runs as a skeptic without a lens.
        AgentRole::Skeptic if a.lens.is_none() => FactoryStage::Verify,
        AgentRole::Skeptic | AgentRole::LensReviewer | AgentRole::Fixer => FactoryStage::Review,
        AgentRole::Summarizer => FactoryStage::Ship,
    }
}

/// Seconds without activity before a working agent shows as quiet.
const QUIET_SECS: u64 = 120;

pub fn agents(snap: &FlowRunSnapshot, now: DateTime<Utc>) -> Vec<FactoryAgent> {
    let mut out: Vec<(bool, FactoryAgent)> = (snap.agents.iter())
        .map(|a| {
            let live = a.finished_at.is_none();
            let quiet_secs = if live {
                honest::agent_quiet_secs(a, now)
            } else {
                0
            };
            let status = match a.status {
                AgentStatus::Queued => "starting",
                AgentStatus::Running if quiet_secs >= QUIET_SECS => "quiet",
                AgentStatus::Running => "working",
                AgentStatus::WaitingLock | AgentStatus::WaitingInput => "waiting",
                AgentStatus::Stalled => "stalled",
                AgentStatus::Done => "done",
                AgentStatus::Failed | AgentStatus::Cancelled => "failed",
            };
            let task = (a.task_id.as_ref()).and_then(|id| snap.tasks.iter().find(|t| &t.id == id));
            let agent = FactoryAgent {
                id: a.id.clone(),
                role: a.label.clone(),
                provider: a.provider.clone(),
                model: a.model.clone(),
                task_id: a.task_id.clone(),
                task_title: task.map(|t| t.title.clone()),
                status: status.into(),
                activity: honest::agent_activity(a),
                last_message: honest::agent_last_message(a),
                quiet_secs,
                active_secs: a.active_secs,
                budget_secs: Some(a.budget_secs).filter(|b| *b > 0),
                session_id: a.session_id.clone(),
                stage: agent_stage(a),
            };
            (live, agent)
        })
        .collect();
    // Live ones first, each group in start order.
    out.sort_by_key(|(live, _)| !*live);
    out.into_iter().map(|(_, a)| a).collect()
}

pub fn stage_info(snap: &FlowRunSnapshot, derived: &Derived) -> Vec<FactoryStageInfo> {
    (derived.stages.iter())
        .map(|cell| {
            let steps: Vec<&ThreadFlowStep> = (snap.steps.iter())
                .filter(|s| crate::machine::step_stage(snap, s) == cell.stage)
                .collect();
            let (attempt, retry_reason) = crate::attempts::of_stage(snap, cell.stage);
            let done = matches!(cell.status, StageStatus::Done | StageStatus::Skipped);
            FactoryStageInfo {
                stage: cell.stage,
                status: cell.status,
                started_at: steps.iter().filter_map(|s| s.started_at).min(),
                finished_at: done
                    .then(|| steps.iter().filter_map(|s| s.finished_at).max())
                    .flatten(),
                active_secs: steps.iter().map(|s| s.active_secs).sum(),
                summary: (steps.iter().rev())
                    .find_map(|s| s.output_summary.clone().filter(|o| !o.trim().is_empty()))
                    .map(|s| clip(s.trim(), 400)),
                attempt,
                retry_reason,
            }
        })
        .collect()
}

/// What the run's agents cost: each turn's own figure where its provider
/// reported one, else its tokens at the price of the model that answered
/// ([`otto_usage::estimate_turn_cost`]); `usd` is null when an agent that used
/// tokens has neither.
pub fn cost(snap: &FlowRunSnapshot) -> FactoryCost {
    let mut usd = Some(0.0);
    let (mut tokens_in, mut tokens_out) = (0u64, 0u64);
    for a in &snap.agents {
        tokens_in = tokens_in.saturating_add(a.tokens_in);
        tokens_out = tokens_out.saturating_add(a.tokens_out);
        // A row from before the usage was kept has the three totals only.
        let turn = a.usage.clone().unwrap_or_else(|| TurnTokenUsage {
            input_tokens: a.tokens_in,
            output_tokens: a.tokens_out,
            cached_input_tokens: Some(a.tokens_cached),
            ..TurnTokenUsage::default()
        });
        if turn.cost_usd.is_none() && turn.input_tokens + turn.output_tokens == 0 {
            continue;
        }
        let model = turn.answered_by.as_deref().or(a.model.as_deref());
        let cost = turn.cost_usd.or_else(|| {
            let model = model.filter(|m| otto_usage::is_priced(m))?;
            Some(otto_usage::estimate_turn_cost(model, &turn))
        });
        usd = usd.zip(cost).map(|(sum, cost)| sum + cost);
    }
    FactoryCost {
        usd: usd.map(|v| (v * 100.0).round() / 100.0),
        estimated: true,
        tokens_in,
        tokens_out,
        as_of: Some(snap.run.updated_at),
    }
}

pub fn pr_ref(snap: &FlowRunSnapshot, draft: bool) -> Option<FactoryPrRef> {
    let opened = &snap.run.pull_requests;
    // The item's own mark is from before each pull request had one.
    let draft = draft && opened.len() == 1;
    opened.first().map(|p| one_pr(p, draft))
}

pub fn one_pr(p: &FlowPullRequest, draft: bool) -> FactoryPrRef {
    FactoryPrRef {
        number: p.number,
        url: p.url.clone(),
        // Otto does not follow the PR after opening it in slice 1.
        state: if draft || p.draft { "draft" } else { "open" }.into(),
        title: p.title.clone(),
    }
}

/// The known issues: accepted findings and skipped checks.
pub fn known_issues(snap: &FlowRunSnapshot, marks: &HashMap<String, Mark>) -> Vec<String> {
    let findings = (snap.findings.iter())
        .filter(|f| marks.get(&f.id) == Some(&Mark::Accepted))
        .map(|f| match (f.file_path.as_str(), f.line_start) {
            ("", _) => format!("{} ({})", f.title, severity(f.severity)),
            (file, Some(l)) => format!("{} ({}, {file}:{l})", f.title, severity(f.severity)),
            (file, None) => format!("{} ({}, {file})", f.title, severity(f.severity)),
        });
    let skipped = (snap.checks.iter())
        .filter(|c| c.status == CheckStatus::Skipped)
        .map(|c| format!("Check skipped: {}", c.title));
    findings.chain(skipped).collect()
}

pub fn result(
    snap: &FlowRunSnapshot,
    derived: &Derived,
    marks: &HashMap<String, Mark>,
) -> Option<FactoryResult> {
    let run = &snap.run;
    let outcome = match run.status {
        RunStatus::Completed => "done",
        RunStatus::Failed if derived.state == FactoryState::Failed => "failed",
        RunStatus::Cancelled => "stopped",
        _ => return None,
    };
    let summary = match (&run.summary_markdown, outcome) {
        // The item gives the reason on its own line.
        (Some(s), "failed" | "stopped") if !s.trim().is_empty() => {
            let lines = (s.lines()).filter(|l| !l.starts_with("**Why it stopped:**"));
            clip(lines.collect::<Vec<_>>().join("\n").trim(), 6_000)
        }
        (Some(s), _) if !s.trim().is_empty() => clip(s.trim(), 6_000),
        (_, "failed") => crate::honest::run_reason(run).unwrap_or_else(|| "The run failed.".into()),
        (_, "stopped") => "Stopped by a person.".into(),
        _ => "The run finished without a summary.".into(),
    };
    let listed = findings(snap, marks);
    let count = |s: &str| listed.iter().filter(|f| f.status == s).count() as u32;
    let relevant: Vec<&ThreadFlowCheck> = (snap.checks.iter())
        .filter(|c| c.status != CheckStatus::NotRelevant)
        .collect();
    let not_done = (snap.tasks.iter())
        .filter(|t| t.status != TaskStatus::Done)
        .map(|t| format!("Task: {}", t.title))
        .chain(
            (relevant.iter())
                .filter(|c| {
                    matches!(
                        c.status,
                        CheckStatus::Failed | CheckStatus::Pending | CheckStatus::NeedsDecision
                    )
                })
                .map(|c| format!("Check not passing: {}", c.title)),
        )
        .collect();
    Some(FactoryResult {
        outcome: outcome.into(),
        summary,
        criteria_met: 0,
        criteria_total: 0,
        checks_passed: relevant
            .iter()
            .filter(|c| c.status == CheckStatus::Passed)
            .count() as u32,
        checks_total: relevant.len() as u32,
        findings_fixed: count("fixed"),
        findings_accepted: count("accepted"),
        findings_open: (listed.iter())
            .filter(|f| f.status == "fixing" || (f.status == "open" && f.severity != "note"))
            .count() as u32,
        known_issues: known_issues(snap, marks),
        not_done,
        how_to_try: None,
        finished_at: run.finished_at.unwrap_or(run.updated_at),
    })
}

/// The most lines "How it was tested" takes; the rest is counted.
const TESTED: usize = 12;

/// The pull request body Factory proposes: why, what changed, how it was
/// tested (only what really ran and passed) and what is known to be open.
/// It is the author's text: nothing of how Otto worked is in it.
pub fn pr_body(request: &str, snap: &FlowRunSnapshot, marks: &HashMap<String, Mark>) -> String {
    let request = request.trim();
    // A long request is a brief for the work; its goal says why in a line.
    let goal = snap.run.goal.as_deref().map_or("", str::trim);
    let why = if request.chars().count() > 600 && !goal.is_empty() {
        goal
    } else {
        request
    };
    let mut body = format!("## Why\n\n{}\n", clip(why, 2_000));
    let mut section = |title: &str, text: String| {
        if !text.is_empty() {
            body.push_str(&format!("\n## {title}\n\n{}\n", text.trim_end()));
        }
    };
    let list = |lines: Vec<String>| {
        (lines.iter())
            .map(|line| format!("- {line}\n"))
            .collect::<String>()
    };
    let written = (snap.run.summary_markdown.as_deref())
        .and_then(|summary| markdown_section(summary, "what changed"))
        .map(|text| honest::clip_lines(&text, 4_000));
    section(
        "What changed",
        written.unwrap_or_else(|| {
            let done = (snap.tasks.iter()).filter(|t| t.status == TaskStatus::Done);
            list(done.map(|t| t.title.clone()).collect())
        }),
    );
    section("How it was tested", list(tested(snap)));
    let mut open = known_issues(snap, marks);
    open.extend((snap.checks.iter()).filter_map(|c| match c.status {
        CheckStatus::Failed => Some(format!("Does not pass yet: {}", c.title)),
        CheckStatus::Pending | CheckStatus::NeedsDecision => {
            Some(format!("Not tested: {}", c.title))
        }
        _ => None,
    }));
    section("Known issues", list(open));
    body.truncate(body.trim_end().len());
    body
}

/// What ran and passed, the important first: one line per command, however
/// many checks it answered.
fn tested(snap: &FlowRunSnapshot) -> Vec<String> {
    let mut passed: Vec<&ThreadFlowCheck> = (snap.checks.iter())
        .filter(|c| c.status == CheckStatus::Passed)
        .collect();
    passed.sort_by_key(|c| (c.priority as u8, c.seq));
    // The run's only repository lies in a folder of its own, which whoever
    // reads its pull request does not have.
    let folder = match snap.run.branches.as_slice() {
        [only] if !only.repo.is_empty() => Some(only.repo.as_str()),
        _ => None,
    };
    let mut lines: Vec<(Option<&str>, String)> = Vec::new();
    for c in passed {
        // A planned command that an agent only read about did not run.
        let read = c.kind == CheckKind::Inspect || c.evidence.last().is_some_and(honest::judged);
        // A one-line command worth typing; a script is told by its title.
        let command = (c.command.as_deref().filter(|_| !read))
            .map(|c| {
                folder
                    .map_or(c, |f| otto_flows::factory_hooks::out_of_folder(f, c))
                    .trim()
            })
            .filter(|_| matches!(c.kind, CheckKind::Command | CheckKind::Metric))
            .filter(|s| !s.is_empty() && s.len() <= 80 && !s.contains(['\n', '`']));
        let title = c.title.trim().trim_end_matches('.');
        if let Some((_, line)) = (lines.iter_mut()).find(|(of, _)| of.is_some() && *of == command) {
            line.push_str(&format!("; {title}"));
            continue;
        }
        let how = match c.kind {
            CheckKind::Human => " (checked by hand)",
            _ if read => " (read through)",
            _ => "",
        };
        let line = match command {
            Some(command) => format!("`{command}`: {title}"),
            None => format!("{title}{how}"),
        };
        lines.push((command, line));
    }
    let more = lines.len().saturating_sub(TESTED);
    let mut lines: Vec<String> = (lines.into_iter().take(TESTED))
        .map(|(_, line)| line)
        .collect();
    if more > 0 {
        lines.push(format!("and {more} more that passed"));
    }
    lines
}

/// The text under the heading `title` of a Markdown document, whatever the
/// heading's level; `None` without one, or with nothing under it.
fn markdown_section(markdown: &str, title: &str) -> Option<String> {
    let level = |line: &str| {
        let marks = line.bytes().take_while(|b| *b == b'#').count();
        ((1..=6).contains(&marks) && line[marks..].starts_with(' ')).then_some(marks)
    };
    let (mut under, mut fenced, mut text) = (None, false, Vec::new());
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        match (under, level(line).filter(|_| !fenced)) {
            (None, Some(at)) => {
                let name = line[at..].trim().trim_end_matches(':');
                if name.eq_ignore_ascii_case(title) {
                    under = Some(at);
                }
            }
            (Some(of), Some(at)) if at <= of => break,
            (Some(_), _) => text.push(line),
            (None, None) => {}
        }
    }
    Some(text.join("\n").trim().to_string()).filter(|t| !t.is_empty())
}
