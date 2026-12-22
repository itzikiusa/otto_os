//! A flow run snapshot as the sections of a Factory item's detail. Pure:
//! the excerpts (file reads) and names (user lookups) are filled in by the
//! service.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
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
        .map(|s| clip(&s, 4_000));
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

fn agent_stage(a: &ThreadFlowAgent) -> FactoryStage {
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

/// Tokens × each agent's model price ([`otto_usage::estimate_cost`]);
/// `usd` is null when any agent that used tokens has no known price.
pub fn cost(snap: &FlowRunSnapshot) -> FactoryCost {
    let mut usd = Some(0.0);
    let (mut tokens_in, mut tokens_out) = (0u64, 0u64);
    for a in &snap.agents {
        tokens_in = tokens_in.saturating_add(a.tokens_in);
        tokens_out = tokens_out.saturating_add(a.tokens_out);
        if a.tokens_in + a.tokens_out + a.tokens_cached == 0 {
            continue;
        }
        usd = match (usd, a.model.as_deref()) {
            (Some(sum), Some(model)) if otto_usage::is_priced(model) => Some(
                sum + otto_usage::estimate_cost(
                    model,
                    a.tokens_in,
                    a.tokens_out,
                    a.tokens_cached,
                    0,
                ),
            ),
            _ => None,
        };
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
    snap.run.pull_requests.first().map(|p| FactoryPrRef {
        number: p.number,
        url: p.url.clone(),
        // Otto does not follow the PR after opening it in slice 1.
        state: if draft { "draft" } else { "open" }.into(),
        title: p.title.clone(),
    })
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
        findings_open: count("open") + count("fixing"),
        known_issues: known_issues(snap, marks),
        not_done,
        how_to_try: None,
        finished_at: run.finished_at.unwrap_or(run.updated_at),
    })
}

/// The pull request body Factory proposes: the request, the checks with who
/// ran them, and the accepted findings as known issues.
pub fn pr_body(request: &str, snap: &FlowRunSnapshot, marks: &HashMap<String, Mark>) -> String {
    let mut body = format!("## Request\n\n{}\n", clip(request.trim(), 2_000));
    let checks = checks(snap);
    if !checks.is_empty() {
        body.push_str("\n## Checks\n\n");
        for c in &checks {
            let mark = match c.status.as_str() {
                "passed" => "✅",
                "failed" => "❌",
                "waived" => "➖",
                _ => "⏳",
            };
            let by = match c.run_by.as_deref() {
                Some("otto") => " (run by Otto)",
                Some(_) if c.judged => " (judged by the agent; no command ran)",
                Some(_) => " (run by the agent, observed by Otto)",
                None => "",
            };
            body.push_str(&format!("- {mark} {}{by}\n", c.title));
        }
    }
    let issues = known_issues(snap, marks);
    if !issues.is_empty() {
        body.push_str("\n## Known issues\n\n");
        for issue in issues {
            body.push_str(&format!("- {issue}\n"));
        }
    }
    if let Some(summary) = snap
        .run
        .summary_markdown
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        body.push_str(&format!(
            "\n## Summary\n\n{}\n",
            clip(summary.trim(), 6_000)
        ));
    }
    body
}
