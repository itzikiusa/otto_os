//! A stopped run's result, written from the store with no agent: what was
//! asked, what was finished, the checklist, the findings, what was not done,
//! where the work is, and why the run stopped with the next action. On a
//! failure the summarizer rewrites it afterwards; the deterministic text
//! stands until then.
use std::fmt::Write as _;
use std::sync::Arc;

use chrono::Utc;
use otto_core::{Error, Id, Result, cancel_signal::CancelSignal};
use tokio::sync::mpsc;

use crate::executor::FlowTurn;
use crate::service::FlowsService;
use crate::token_opt::clip;
use crate::types::*;

/// How a stop is settled: parked (resumable, every turn and worktree kept)
/// or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stop {
    pub status: RunStatus,
    pub reason: String,
    /// What Resume does; empty when the stop is a failure.
    pub resume: String,
}

/// Classify an engine error. A stop Resume can fix without a person
/// changing the plan parks the run with what Resume does: the caller's
/// branch moved, a provider limit, a missing tool, a timed-out, stalled or
/// unstoppable agent, a heavy-lock wait, a budget. Every other error fails
/// the run (Resume or "Use reply" still revive it from the failed step).
/// Whether an error says a program could not be found, as opposed to a file
/// or folder it was given: the shell's "command not found", or a spawn that
/// failed with "no such file or directory".
fn missing_tool(lower: &str) -> bool {
    lower.contains("command not found")
        || (lower.contains("no such file or directory")
            && [
                "spawn",
                "failed to run",
                "failed to start",
                "executable",
                "program not found",
            ]
            .iter()
            .any(|w| lower.contains(w)))
}

pub(crate) fn classify(error: &Error) -> Stop {
    let message = error.public_message();
    let lower = message.to_ascii_lowercase();
    let resume = match error {
        Error::Conflict(_) | Error::Upstream(_) => {
            if lower.contains("branch or head changed") || lower.contains("branch changed") {
                Some(
                    "Switch the checkout back to the branch the run started on, then Resume: Build continues from the last finished turn. New runs work on a branch of their own and are not affected.",
                )
            } else if lower.contains("rate limit") || lower.contains("usage limit") {
                Some(
                    "Resume once the provider limit resets: finished turns are replayed, not re-run.",
                )
            } else if lower.contains("token budget") {
                Some("Resume grants one more budget and continues from the last finished turn.")
            } else if missing_tool(&lower) {
                Some("Install or put the missing tool on PATH, then Resume: the step retries.")
            } else if lower.contains("no such file or directory") {
                // A path the step uses is gone (a deleted folder or file),
                // not a tool: PATH would not help.
                Some(
                    "A file or folder the step uses is missing: restore it, then Resume (the run's own worktree is checked out again if it was removed).",
                )
            } else if lower.contains("stalled")
                || lower.contains("timed out")
                || lower.contains("did not stop")
                || lower.contains("heavy lock")
            {
                Some("Resume retries the agent's turn; every finished turn and worktree is kept.")
            } else {
                None
            }
        }
        _ => None,
    };
    match resume {
        Some(resume) => Stop {
            status: RunStatus::Paused,
            reason: format!("Parked: {message}"),
            resume: resume.into(),
        },
        None => Stop {
            status: RunStatus::Failed,
            reason: message,
            resume: String::new(),
        },
    }
}

/// The task's state in plain terms, from its row and its agents.
fn task_state(snap: &FlowRunSnapshot, task: &ThreadFlowTask) -> (&'static str, String) {
    let built = snap.agents.iter().any(|a| {
        a.task_id.as_ref() == Some(&task.id)
            && matches!(a.role, AgentRole::Implementer | AgentRole::Fixer)
            && a.status == AgentStatus::Done
    });
    let running = snap
        .agents
        .iter()
        .any(|a| a.task_id.as_ref() == Some(&task.id) && a.finished_at.is_none());
    let failing: Vec<&str> = snap
        .checks
        .iter()
        .filter(|c| c.task_ids.contains(&task.id) && c.status == CheckStatus::Failed)
        .map(|c| c.title.as_str())
        .collect();
    match task.status {
        TaskStatus::Done => ("integrated", "Integrated into the run's checkout.".into()),
        TaskStatus::ReadyForReview | TaskStatus::InReview => (
            "integrated",
            "Integrated; its review did not finish.".into(),
        ),
        TaskStatus::Skipped => ("skipped", "Skipped.".into()),
        _ if running => (
            "running",
            "An agent was working on it when the run stopped.".into(),
        ),
        TaskStatus::NeedsInput => ("built", "Waiting on an answer to its question.".into()),
        _ if built && !failing.is_empty() => (
            "failed",
            format!(
                "Built, not integrated: its checks fail ({}).",
                failing.join("; ")
            ),
        ),
        _ if built => ("built", "Built in its worktree, not integrated yet.".into()),
        _ => ("not_started", "Not started.".into()),
    }
}

/// The deterministic result of `snap` stopped with `stop` (Markdown + rows).
pub(crate) fn build(
    snap: &FlowRunSnapshot,
    files: Vec<String>,
    stop: &Stop,
) -> (FlowOutcome, String) {
    let kind = match snap.run.status {
        RunStatus::Cancelled => "cancelled",
        RunStatus::Paused if stop.reason.starts_with("Budget reached") => "budget",
        RunStatus::Paused => "paused",
        RunStatus::Failed => "failed",
        _ => "completed",
    };
    let exhausted = &snap.run.metrics.budget_exhausted_agents;
    let tasks: Vec<FlowTaskOutcome> = snap
        .tasks
        .iter()
        .map(|t| {
            let (state, detail) = task_state(snap, t);
            FlowTaskOutcome {
                task_id: t.id.clone(),
                seq: t.seq,
                title: t.title.clone(),
                state: state.into(),
                detail,
                fix_rounds_used: t.fix_attempts,
                fix_round_cap: super::tasks::MAX_TASK_FIXES,
                budget_exhausted: snap
                    .agents
                    .iter()
                    .any(|a| a.task_id.as_ref() == Some(&t.id) && exhausted.contains(&a.id)),
            }
        })
        .collect();
    let count = |s: CheckStatus| snap.checks.iter().filter(|c| c.status == s).count();
    let (passed, failed) = (count(CheckStatus::Passed), count(CheckStatus::Failed));
    let pending = snap
        .checks
        .iter()
        .filter(|c| matches!(c.status, CheckStatus::Pending | CheckStatus::NeedsDecision))
        .count();
    let live = snap.findings.iter().filter(|f| f.duplicate_of.is_none());
    let findings_accepted = live.clone().filter(|f| f.accepted()).count();
    let findings_fixed = live
        .clone()
        .filter(|f| matches!(f.status, FindingStatus::Fixed | FindingStatus::Reverified))
        .count();
    let findings_open = live
        .filter(|f| {
            !f.accepted()
                && matches!(
                    f.status,
                    FindingStatus::Unverified | FindingStatus::Verified | FindingStatus::Assigned
                )
        })
        .count();
    let cancelled = snap.run.status == RunStatus::Cancelled;
    let mut work_paths = Vec::new();
    // A cancelled run's worktrees are removed: its branch holds the work.
    if !(cancelled && snap.run.branch.is_some()) {
        work_paths.push(work_root(
            snap.run.branch.as_deref(),
            snap.run.worktree_path.as_deref(),
            &snap.run.cwd,
        ));
    }
    for t in snap.tasks.iter().filter(|_| !cancelled) {
        if let Some(path) = &t.worktree_path
            && t.status != TaskStatus::Done
            && !work_paths.contains(path)
        {
            work_paths.push(path.clone());
        }
    }
    let mut lock_waits: Vec<FlowLockWait> = snap
        .agents
        .iter()
        .filter(|a| a.lock_wait_secs > 0)
        .map(|a| FlowLockWait {
            label: a.label.clone(),
            secs: a.lock_wait_secs,
        })
        .collect();
    lock_waits.sort_by_key(|w| std::cmp::Reverse(w.secs));
    lock_waits.truncate(5);
    let kept = kept_in(snap.run.branch.as_deref());
    let next_action = match kind {
        "cancelled" => format!(
            "To do the work again, start it over from its request. The integrated work stays {kept}."
        ),
        _ if stop.resume.is_empty() => {
            format!(
                "Fix the cause above, then press Continue: the failed step runs again. The integrated work stays {kept}."
            )
        }
        _ => stop.resume.clone(),
    };
    let outcome = FlowOutcome {
        kind: kind.into(),
        reason: plain_reason(&stop.reason),
        next_action: next_action.clone(),
        resume: stop.resume.clone(),
        recoverable: !stop.resume.is_empty(),
        tasks,
        files_changed: files,
        checks_passed: passed,
        checks_failed: failed,
        checks_pending: pending,
        findings_open,
        findings_fixed,
        findings_accepted,
        work_paths,
        lock_waits,
        written_by: "deterministic".into(),
        at: Some(Utc::now()),
    };
    (outcome.clone(), markdown(snap, &outcome))
}

fn markdown(snap: &FlowRunSnapshot, o: &FlowOutcome) -> String {
    let mut md = String::with_capacity(2048);
    let title = match o.kind.as_str() {
        "cancelled" => "Run cancelled",
        "budget" => "Run parked: budget reached",
        "paused" => "Run parked",
        "completed" => "Run result",
        _ => "Run failed",
    };
    let _ = writeln!(md, "## {title}\n");
    let _ = writeln!(md, "**Why it stopped:** {}\n", clip(&o.reason, 1_500));
    let _ = writeln!(md, "**Next:** {}\n", o.next_action);
    let _ = writeln!(
        md,
        "### Asked\n{}\n",
        clip(snap.run.goal.as_deref().unwrap_or(&snap.run.prompt), 1_500)
    );
    let done: Vec<_> = o.tasks.iter().filter(|t| t.state == "integrated").collect();
    let _ = writeln!(
        md,
        "### Finished ({})",
        integrated(done.len(), o.tasks.len())
    );
    for t in &done {
        let _ = writeln!(md, "- {}. {}", t.seq, t.title);
    }
    if !o.files_changed.is_empty() {
        let _ = writeln!(md, "\nFiles changed: {}", o.files_changed.len());
        for f in o.files_changed.iter().take(30) {
            let _ = writeln!(md, "- `{f}`");
        }
    }
    let _ = writeln!(md, "\n### Not done");
    for t in o.tasks.iter().filter(|t| t.state != "integrated") {
        let budget = if t.budget_exhausted {
            " (turn budget reached)"
        } else {
            ""
        };
        let _ = writeln!(
            md,
            "- {}. {} — {}: {}{budget} · fix rounds {}/{}",
            t.seq, t.title, t.state, t.detail, t.fix_rounds_used, t.fix_round_cap
        );
    }
    if o.tasks.is_empty() {
        let _ = writeln!(md, "- No tasks were planned yet.");
    }
    let _ = writeln!(
        md,
        "\n### Checks\n{} passed · {} failed · {} pending",
        o.checks_passed, o.checks_failed, o.checks_pending
    );
    for c in snap
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Failed)
        .take(10)
    {
        let _ = writeln!(md, "- ✗ {}", c.title);
    }
    for c in &snap.checks {
        let why = c.decision.as_ref().map(|d| d.note.as_str());
        if let Some(why) = why.filter(|w| w.starts_with(NOT_VERIFIED)) {
            let _ = writeln!(md, "- {}: {why}", c.title);
        }
    }
    if o.findings_open + o.findings_fixed + o.findings_accepted > 0 {
        let _ = writeln!(
            md,
            "\n### Findings\n{} fixed · {} open · {} accepted as known issues",
            o.findings_fixed, o.findings_open, o.findings_accepted
        );
    }
    let _ = writeln!(md, "\n### Where the work is");
    for b in branch_lines(snap.run.branch.as_deref(), &snap.run.branches) {
        let _ = writeln!(md, "- {b}");
    }
    for p in &o.work_paths {
        let _ = writeln!(md, "- `{p}`");
    }
    if !o.lock_waits.is_empty() {
        let _ = writeln!(md, "\n### Heavy-lock waits");
        for w in &o.lock_waits {
            let _ = writeln!(md, "- {}: {} s", w.label, w.secs);
        }
    }
    md
}

/// The branches no list of the run shows: cut for a change of the plan the
/// cancel came before. They are the person's to delete.
fn left_behind(repos: &[super::Repo]) -> String {
    let mut md = String::new();
    for repo in repos {
        if let (Some(branch), Some(checkout)) = (&repo.branch, &repo.checkout) {
            if md.is_empty() {
                md = "\n### Left behind\n".into();
            }
            let _ = writeln!(
                md,
                "- Branch `{branch}` in `{checkout}`: made for a change of the plan that was not applied. No work is on it; delete it if you do not want it."
            );
        }
    }
    md
}

/// "1 of 1 task integrated".
fn integrated(done: usize, all: usize) -> String {
    let s = if all == 1 { "" } else { "s" };
    format!("{done} of {all} task{s} integrated")
}

/// Where an own-branch run's integrated work is: its branch; `None` (a
/// read-only run or one from before own branches) means the checkout.
fn kept_in(branch: Option<&str>) -> String {
    match branch {
        Some(branch) => format!("on the run's branch `{branch}`"),
        None => "in the checkout".into(),
    }
}

/// The folder the run worked in: its own worktree while it has one, else
/// the person's folder.
fn work_root(branch: Option<&str>, worktree: Option<&str>, cwd: &str) -> String {
    match (branch, worktree) {
        (Some(_), Some(path)) => path.into(),
        _ => cwd.into(),
    }
}

/// "Branch `x`" lines for the outcome's "Where the work is" (one per
/// repository for a run over several).
fn branch_lines(branch: Option<&str>, branches: &[FlowBranch]) -> Vec<String> {
    if branches.len() > 1 {
        return (branches.iter())
            .map(|b| format!("Branch `{}` in `{}`", b.branch, b.checkout))
            .collect();
    }
    branch.iter().map(|b| format!("Branch `{b}`")).collect()
}

/// The paths the run's integrations wrote, from its checkpoints.
async fn files_changed(service: &FlowsService, id: &str) -> Vec<String> {
    let (mut rels, mut named) = (vec![String::new()], false);
    if let Ok(Some(repo)) = service.store.checkpoint(id, "repo").await
        && let Ok(repo) = serde_json::from_value::<super::RepoCheckpoint>(repo)
    {
        rels = repo.repos.keys().cloned().collect();
        named = repo.picked.is_some();
    }
    let mut files = Vec::new();
    for rel in rels {
        if let Ok(Some(value)) = service
            .store
            .checkpoint(id, &super::written_blobs(&rel))
            .await
            && let Ok(map) =
                serde_json::from_value::<std::collections::BTreeMap<String, String>>(value)
        {
            files.extend(map.into_keys().map(|file| match named {
                true => format!("{rel}/{file}"),
                false => file,
            }));
        }
    }
    files.sort();
    files.dedup();
    files
}

/// Write the result of run `id` if it stopped and has no agent summary.
/// `stop` is the classified reason; `None` reads it from the run.
pub(crate) async fn record(service: &FlowsService, id: &str, stop: Option<Stop>) -> Result<()> {
    let snap = service.store.snapshot(id).await?;
    if !matches!(
        snap.run.status,
        RunStatus::Failed | RunStatus::Cancelled | RunStatus::Paused
    ) {
        return Ok(());
    }
    let stop = stop.unwrap_or_else(|| Stop {
        status: snap.run.status,
        reason: snap
            .run
            .error_message
            .as_deref()
            .map(plain_reason)
            .unwrap_or_else(|| match snap.run.status {
                RunStatus::Cancelled => "Cancelled by a person.".into(),
                RunStatus::Paused => "Paused.".into(),
                _ => "The run stopped.".into(),
            }),
        resume: match snap.run.status {
            RunStatus::Paused => "Resume continues from the last finished turn.".into(),
            _ => String::new(),
        },
    });
    let files = files_changed(service, id).await;
    let (outcome, mut md) = build(&snap, files, &stop);
    if snap.run.status == RunStatus::Cancelled {
        md += &left_behind(&super::plan_change::left_behind(service, id).await?);
    }
    md += &super::gaps::told(service, &snap.run.id).await?;
    let prior = snap.run.outcome.clone();
    service
        .store
        .change(id, |s, _| {
            // A summary an agent wrote for this run stands; a deterministic
            // one is replaced by the newer result.
            let ours = s
                .run
                .summary_markdown
                .as_deref()
                .is_none_or(|m| m.trim().is_empty())
                || prior.is_some();
            if ours {
                s.run.summary_markdown = Some(md);
            }
            s.run.outcome = Some(outcome);
            Ok(())
        })
        .await
}

/// Put the summarizer's words before the recorded result of failed run `id`,
/// unless the run went on or was summarized meanwhile.
pub(crate) async fn rewrite(service: Arc<FlowsService>, id: Id) {
    let done = async {
        let snap = service.store.snapshot(&id).await?;
        let Some(md) = snap.run.summary_markdown.clone() else {
            return Ok(());
        };
        let ours = (snap.run.outcome.as_ref()).is_some_and(|o| o.written_by == "deterministic");
        if snap.run.status != RunStatus::Failed || !ours {
            return Ok(());
        }
        let Some(text) = agent_rewrite(&service, &snap, &md).await else {
            return Ok(());
        };
        let change = service.store.change(&id, |s, _| {
            let same = s.run.status == RunStatus::Failed
                && s.run.summary_markdown.as_ref() == Some(&md)
                && s.run.outcome == snap.run.outcome;
            if let Some(outcome) = s.run.outcome.as_mut().filter(|_| same) {
                outcome.written_by = "agent".into();
                s.run.summary_markdown = Some(format!("{text}\n\n---\n\n{md}"));
            }
            Ok(())
        });
        change.await
    };
    let done: Result<()> = done.await;
    if let Err(error) = done {
        tracing::warn!(run_id = %id, %error, "rewriting a failed Thread Flow's result");
    }
}

/// One short summarizer turn on a failed run's result; `None` when it does
/// not answer usably.
async fn agent_rewrite(service: &FlowsService, snap: &FlowRunSnapshot, md: &str) -> Option<String> {
    let prompt = format!(
        "Otto Thread Flow | {} | Result\nThis run failed. Rewrite the record below as a short report for the person: what was asked, what got done, what did not, why it stopped and the next action. Keep every number and path; invent nothing. Do not run commands or edit files. Return one JSON object {{\"summary\": \"<the report, in Markdown>\"}}.\n\n{md}",
        snap.run.title
    );
    let turn = FlowTurn {
        run: snap.run.clone(),
        role: AgentRole::Summarizer,
        label: "Result · summary".into(),
        assignment: snap.run.config.roles.summarizer.clone(),
        cwd: snap.run.cwd.clone().into(),
        thread: None,
        copy_of: None,
        context_limit: super::reuse::context_limit(
            AgentRole::Summarizer,
            &snap.run.config.roles.summarizer,
        ),
        task_id: None,
        lens: None,
        prompt,
        shared_len: 0,
        read_only: true,
        detached: false,
        collect_commands: false,
        otto_tools: false,
        collects: false,
        git_dirs: Vec::new(),
    };
    let (tx, _rx) = mpsc::unbounded_channel();
    let cancel = CancelSignal::new();
    let run = service.executor.execute(turn, tx, cancel);
    let output = run.await.ok().filter(|o| o.error.is_none())?;
    super::parse_report(&output.reply)
        .ok()
        .map(|r| r.summary)
        .filter(|s| !s.trim().is_empty())
}

#[cfg(test)]
mod where_tests {
    use super::*;

    fn flow_branch(branch: &str, checkout: &str) -> FlowBranch {
        FlowBranch {
            repo: String::new(),
            branch: branch.into(),
            base_branch: None,
            base_sha: "abc".into(),
            checkout: checkout.into(),
            worktree_path: None,
            reason: None,
        }
    }

    #[test]
    fn one_task_is_not_tasks() {
        assert_eq!(integrated(1, 1), "1 of 1 task integrated");
        assert_eq!(integrated(0, 2), "0 of 2 tasks integrated");
    }

    #[test]
    fn an_own_branch_run_names_its_branch_and_worktree() {
        assert_eq!(
            kept_in(Some("otto/flow-1")),
            "on the run's branch `otto/flow-1`"
        );
        assert_eq!(
            work_root(Some("otto/flow-1"), Some("/w/flow"), "/me"),
            "/w/flow"
        );
        assert_eq!(
            branch_lines(Some("otto/flow-1"), &[flow_branch("otto/flow-1", "/me")]),
            vec!["Branch `otto/flow-1`"]
        );
        let two = [flow_branch("otto/f", "/a"), flow_branch("otto/f", "/b")];
        assert_eq!(
            branch_lines(Some("otto/f"), &two),
            vec!["Branch `otto/f` in `/a`", "Branch `otto/f` in `/b`"]
        );
    }

    #[test]
    fn a_read_only_or_legacy_run_points_at_the_checkout() {
        assert_eq!(kept_in(None), "in the checkout");
        assert_eq!(work_root(None, None, "/me"), "/me");
        // A worktree removed after the run: the person's folder again.
        assert_eq!(work_root(Some("otto/f"), None, "/me"), "/me");
        assert!(branch_lines(None, &[]).is_empty());
    }
}

/// A run's stored error in words a person reads: without the error class
/// Otto's [`otto_core::Error`] prints in front, and saying what to do when an
/// agent never returned its report.
pub fn plain_reason(reason: &str) -> String {
    const CLASSES: [&str; 6] = [
        "upstream: ",
        "invalid: ",
        "conflict: ",
        "forbidden: ",
        "not found: ",
        "internal: ",
    ];
    // In front, and after what a layer put before it ("Parked: ", the step
    // an older run named: "Build · task: ").
    let mut text = format!(": {}", reason.trim());
    while let Some(class) = CLASSES.iter().find(|c| text.contains(&format!(": {c}"))) {
        text = text.replace(&format!(": {class}"), ": ");
    }
    let text = text.split_off(2);
    if text.contains("did not return the requested JSON report") {
        return "An agent finished without the report Otto asked for, also when asked again. \
                Continue runs this step once more."
            .into();
    }
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod plain_reason_tests {
    use super::plain_reason;

    #[test]
    fn a_reason_loses_its_error_class_and_says_what_to_do() {
        assert_eq!(
            plain_reason("upstream: forge returned 422"),
            "Forge returned 422"
        );
        assert_eq!(
            plain_reason("upstream: Build · Add the gate: upstream: the task broke"),
            "Build · Add the gate: the task broke"
        );
        for raw in [
            "Parked: conflict: the branch moved",
            "Parked: upstream: conflict: the branch moved",
        ] {
            assert_eq!(plain_reason(raw), "Parked: the branch moved");
        }
        assert_eq!(plain_reason("A conflict: twice"), "A conflict: twice");
        assert_eq!(plain_reason("Paused by you"), "Paused by you");
        assert_eq!(plain_reason(""), "");
        let report =
            plain_reason("upstream: the flow agent did not return the requested JSON report");
        assert!(
            report.starts_with("An agent finished without the report"),
            "{report}"
        );
    }
}
