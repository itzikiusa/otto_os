//! How often a task or a stage was tried, and why the last time.

use otto_flows::types::*;

use crate::honest::clip;
use crate::machine::step_stage;
use crate::types::FactoryStage;

fn failed(a: &ThreadFlowAgent) -> bool {
    matches!(
        a.status,
        AgentStatus::Failed | AgentStatus::Stalled | AgentStatus::Cancelled
    )
}

/// What went wrong in `a`'s turn, in plain words.
fn why(a: &ThreadFlowAgent) -> String {
    match a.activity.trim() {
        "" | "Turn settled" | "Queued" => "The agent stopped before it finished".into(),
        text => clip(&otto_flows::plain_reason(text), 300),
    }
}

/// How often an agent built task `id`, and why the last time.
pub fn of_task(snap: &FlowRunSnapshot, id: &str) -> (u32, Option<String>) {
    let turns: Vec<&ThreadFlowAgent> = (snap.agents.iter())
        .filter(|a| a.task_id.as_deref() == Some(id))
        .collect();
    let builds: Vec<usize> = (turns.iter().enumerate())
        .filter(|(_, a)| matches!(a.role, AgentRole::Implementer | AgentRole::Fixer))
        .map(|(at, _)| at)
        .collect();
    let [.., before, last] = builds[..] else {
        return (builds.len() as u32, None);
    };
    let label = turns[last].label.as_str();
    let reviewed = (turns[before..last].iter()).any(|a| a.role == AgentRole::TaskReviewer);
    let reason = if failed(turns[before]) {
        why(turns[before])
    } else if label.ends_with("-skills") {
        "Its required skill checks were missing or failed".into()
    } else if label.ends_with("-fix") {
        "Its own checks failed".into()
    } else if reviewed {
        "Its review asked for changes".into()
    } else {
        "The earlier attempt was not used".into()
    };
    (builds.len() as u32, Some(reason))
}

/// The same for a stage: the most tries any of its jobs took, and why the
/// newest repeated one was needed.
pub fn of_stage(snap: &FlowRunSnapshot, stage: FactoryStage) -> (u32, Option<String>) {
    let (mut tries, mut reason) = (0, None);
    let mut take = |n: u32, why: Option<String>| {
        if n > tries {
            (tries, reason) = (n, why);
        }
    };
    let steps: Vec<&ThreadFlowStep> = (snap.steps.iter())
        .filter(|s| step_stage(snap, s) == stage)
        .collect();
    take(steps.iter().any(|s| s.started_at.is_some()).into(), None);
    if stage == FactoryStage::Build {
        for task in &snap.tasks {
            let (n, why) = of_task(snap, &task.id);
            take(
                n,
                why.map(|why| format!("{}: {why}", clip(&task.title, 120))),
            );
        }
    }
    if stage == FactoryStage::Verify {
        let rounds = crate::mapping::attempts(snap);
        let missed = (rounds.len().checked_sub(2)).map(|at| rounds[at].failing_check_ids.len());
        take(
            rounds.len() as u32,
            missed.map(|n| format!("{n} check{} failed", if n == 1 { "" } else { "s" })),
        );
    }
    // A step's own job runs again under the same label after it failed.
    for (at, last) in snap.agents.iter().enumerate() {
        let of_this = steps.iter().any(|s| {
            (last.label.strip_prefix(s.title.as_str())).is_some_and(|r| r.starts_with(" · "))
        });
        if !of_this || last.task_id.is_some() {
            continue;
        }
        let same: Vec<_> = (snap.agents[..at].iter())
            .filter(|a| a.label == last.label)
            .collect();
        if let Some(before) = same.last().filter(|a| failed(a)) {
            take(same.len() as u32 + 1, Some(why(before)));
        }
    }
    (tries, reason)
}
