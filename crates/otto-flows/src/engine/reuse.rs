//! Which conversation an agent's turn starts from: its own earlier one, a copy
//! of a neutral shared context, or none.

use std::path::Path;

use chrono::Utc;
use otto_core::economy::{self, CacheLifetime, Prompt};
use otto_core::keyed_lock::KeyedLocks;
use otto_core::{Id, Result};
use serde_json::{Value, json};

use super::Stage;
use super::agents::Call;
use crate::service::checkpoint;
use crate::types::*;

/// The turn that reads what several agents need, and judges nothing.
const SHARED_CONTEXT: &str = "shared-context";

static CONTEXTS: KeyedLocks<String> = KeyedLocks::new();

/// Where a turn starts.
#[derive(Clone, Debug)]
pub(super) enum Origin {
    Fresh,
    /// It goes on in this thread.
    Thread(Id),
    /// It starts as a copy of this thread.
    Copy(Id),
    /// What it was to start from did not come up: no thread of the run is
    /// taken again, or it would meet the same one.
    Anew,
}

impl From<Option<Id>> for Origin {
    fn from(thread: Option<Id>) -> Self {
        thread.map_or(Self::Fresh, Self::Thread)
    }
}

impl Origin {
    pub(super) fn began(&self) -> AgentStart {
        match self {
            Self::Fresh | Self::Anew => AgentStart::Fresh,
            Self::Thread(_) => AgentStart::Continued,
            Self::Copy(_) => AgentStart::Forked,
        }
    }

    /// Whoever judges work never starts from the conversation that made it,
    /// nor the other way round: such a turn starts fresh, whatever asked for it.
    /// In a shared context only its own reader goes on, asked again for its report.
    pub(super) fn independent(self, who: &ThreadFlowAgent, history: &[ThreadFlowAgent]) -> Self {
        let role = who.role;
        let made_by = |id: &Id| {
            let theirs = |a: &&ThreadFlowAgent| a.session_id.as_ref() == Some(id);
            history.iter().filter(theirs).collect::<Vec<_>>()
        };
        let ok = match &self {
            Self::Fresh | Self::Anew => true,
            Self::Thread(id) => {
                (made_by(id).iter()).all(|a| may_share(a.role, role) && neutral(a) == neutral(who))
            }
            Self::Copy(id) => {
                let made = made_by(id);
                !made.is_empty() && made.into_iter().all(neutral)
            }
        };
        if !ok {
            tracing::error!(
                ?role,
                "a turn may not start from this conversation; starting a fresh one"
            );
            return Self::Fresh;
        }
        self
    }
}

/// Whether an agent of role `to` may go on in a conversation of role `from`:
/// its own kind only. The one who fixes goes on where the code was written.
pub(super) fn may_share(from: AgentRole, to: AgentRole) -> bool {
    let writes = |role| matches!(role, AgentRole::Implementer | AgentRole::Fixer);
    from == to || (writes(from) && writes(to))
}

/// The thread of a shared context: facts only, no judgement of any role.
pub(super) fn neutral(agent: &ThreadFlowAgent) -> bool {
    let job = agent.label.rsplit(" · ").next().unwrap_or_default();
    agent.role == AgentRole::Conductor && job.starts_with(SHARED_CONTEXT)
}

/// The context size a role's conversation is compacted at. What a builder wrote
/// is in its folder by then. Who only reads has nothing but the conversation:
/// what it read is lost with the older messages and is read again, so it gets
/// the most room where the model has it.
pub(super) fn context_limit(role: AgentRole, assignment: &FlowRoleAssignment) -> u64 {
    match (role, wide(assignment)) {
        (AgentRole::Implementer | AgentRole::Fixer, true) => 400_000,
        (AgentRole::Implementer | AgentRole::Fixer, false) => 250_000,
        (_, true) => 600_000,
        (_, false) => 200_000,
    }
}

/// Whether the assigned model has a window of 1,000,000 tokens. A provider only
/// tells at the end of a turn, so the name decides, and a model this does not
/// know is not wide. A name without a version is its family's newest model.
fn wide(assignment: &FlowRoleAssignment) -> bool {
    if assignment.provider.as_deref().unwrap_or("claude") != "claude" {
        return false;
    }
    let Some(model) = assignment.model.as_deref() else {
        return false;
    };
    let model = model.trim().to_ascii_lowercase();
    if model.ends_with("[1m]") {
        return true;
    }
    let mut parts = model.trim_start_matches("claude-").split('-');
    let family = parts.next().unwrap_or_default();
    if !matches!(family, "fable" | "mythos" | "opus" | "sonnet" | "haiku") {
        return false;
    }
    let mut number = || parts.next().and_then(|n| n.parse::<u32>().ok());
    match (number(), number()) {
        (None, _) => model.trim_start_matches("claude-") == family,
        // A dated name (-4-20250514) has no minor version.
        (Some(4), minor) => family != "haiku" && minor.is_some_and(|m| (6..100).contains(&m)),
        (Some(major), _) => (5..100).contains(&major),
    }
}

fn context(agent: &ThreadFlowAgent) -> Option<u64> {
    agent.usage.as_ref()?.peak_context_tokens
}

/// The last conversation about one of `tasks` that `role` may go on in, when that
/// is cheaper than a fresh one. It works in `cwd`: elsewhere it could not go on.
pub(super) fn earlier(
    role: AgentRole,
    tasks: &[Id],
    assignment: &FlowRoleAssignment,
    cwd: Option<&Path>,
    history: &[ThreadFlowAgent],
    cache: CacheLifetime,
) -> Option<Id> {
    let last = (history.iter().rev()).find(|a| {
        a.task_id.as_ref().is_some_and(|t| tasks.contains(t)) && may_share(a.role, role)
    })?;
    let idle = Utc::now() - last.finished_at?;
    // The row of a provider's default model names the model it turned out to be.
    let same = last.status == AgentStatus::Done
        && last.worktree_path.as_deref().map(Path::new) == cwd
        && last.provider == assignment.provider.as_deref().unwrap_or("claude")
        && (assignment.model.is_none() || last.model == assignment.model);
    let busy = history
        .iter()
        .any(|a| a.session_id == last.session_id && a.finished_at.is_none());
    (same && !busy && economy::goes_on(context(last), idle.to_std().unwrap_or_default(), cache))
        .then(|| last.session_id.clone())
        .flatten()
}

/// The conversation of `label`'s last turn when a pause or a restart cut it off:
/// its agent goes on there. One that another turn followed is over.
pub(super) fn cut_off(
    role: AgentRole,
    label: &str,
    assignment: &FlowRoleAssignment,
    cwd: Option<&Path>,
    history: &[ThreadFlowAgent],
) -> Option<Id> {
    let last = (history.iter().rev()).find(|a| a.role == role && a.label == label)?;
    let same = last.status == AgentStatus::Cancelled
        && last.finished_at.is_some()
        && last.worktree_path.as_deref().map(Path::new) == cwd
        && last.provider == assignment.provider.as_deref().unwrap_or("claude")
        && (assignment.model.is_none() || last.model == assignment.model);
    let id = last.session_id.as_ref().filter(|_| same)?;
    let busy =
        (history.iter()).any(|a| a.session_id.as_ref() == Some(id) && a.finished_at.is_none());
    (!busy).then(|| id.clone())
}

pub(super) fn reusable_thread(agent: &ThreadFlowAgent, history: &[ThreadFlowAgent]) -> Option<Id> {
    history.iter().rev().find_map(|prior| {
        let id = prior.session_id.as_ref()?;
        let compatible = prior.role == agent.role
            && prior.task_id == agent.task_id
            && prior.lens == agent.lens
            && prior.provider == agent.provider
            && prior.model == agent.model
            && prior.worktree_path == agent.worktree_path
            && prior.finished_at.is_some();
        let in_use = history.iter().any(|candidate| {
            candidate.session_id.as_ref() == Some(id) && candidate.finished_at.is_none()
        });
        (compatible && !in_use).then(|| id.clone())
    })
}

/// The checkpoint naming the task that built what fix `id` is to fix.
pub(super) fn built_by(id: &str) -> String {
    format!("fix-of:{id}")
}

impl Stage<'_> {
    /// The task that built what `id`, the fix of a review's findings, fixes.
    pub(super) async fn builder_of(&self, id: &str) -> Result<Option<Id>> {
        let saved = (self.service.store)
            .checkpoint(&self.run.id, &built_by(id))
            .await?;
        Ok(saved.and_then(|v| v.as_str().map(Into::into)))
    }

    /// The tasks whose conversation a worker of `id` may go on in: its own, and
    /// for a fix those of the task that wrote the code and its earlier fixes.
    pub(super) async fn line_of(&self, snap: &FlowRunSnapshot, id: &Id) -> Result<Vec<Id>> {
        let mut line = vec![id.clone()];
        let Some(builder) = self.builder_of(id).await? else {
            return Ok(line);
        };
        let fixes: std::collections::BTreeSet<&Id> = (snap.findings.iter())
            .filter_map(|f| f.assigned_task_id.as_ref())
            .filter(|fix| *fix != id)
            .collect();
        for fix in fixes {
            if self.builder_of(fix).await?.as_ref() == Some(&builder) {
                line.push(fix.clone());
            }
        }
        line.push(builder);
        Ok(line)
    }

    /// The conversation `expected` readers of this commit start as a copy of:
    /// one agent reads the files most of them need, once. Too few readers use
    /// one that is there and do not have one made. `None` when a copy is
    /// not possible or would not save anything; the turn then starts fresh.
    pub(super) async fn shared_context(
        &self,
        assignment: &FlowRoleAssignment,
        shared: &Prompt,
        expected: usize,
    ) -> Result<Option<Id>> {
        if !self.service.executor.copies(assignment).await {
            return Ok(None);
        }
        let Some(stamp) = self.stamp().await? else {
            return Ok(None);
        };
        let who = json!([assignment, stamp, shared.shared_id()]).to_string();
        let name = super::check_runner::short_hash(&who);
        let key = format!("{SHARED_CONTEXT}:{name}");
        // Named after what it read, so a changed tree gets a reader of its own.
        let job = format!("{SHARED_CONTEXT}-{name}");
        let _one = CONTEXTS.lock(&format!("{}:{key}", self.run.id)).await;
        if let Some(known) = self.service.store.checkpoint(&self.run.id, &key).await? {
            return Ok(known.as_str().map(Into::into));
        }
        if expected < economy::FORK_AGENTS {
            return Ok(None);
        }
        let prompt = format!(
            "SHARED CONTEXT. {expected} agents will each start as a copy of this conversation and then do a different part of the request. Read what most of them will need, so that none has to read it again: the entry points of the request, the central code on their path, the shared types and the settings. Read those files whole, the most important first, all in as few messages as possible, and stop at about {} thousand tokens. Do not judge, plan or report problems: the others must form their own view. Return as summary one line per file you read: its path and what it holds.",
            economy::FORK_CONTEXT.end() / 1000 * 2 / 3
        );
        let read = self
            .call(Call::new(AgentRole::Conductor, &job, &prompt).assignment(assignment.clone()))
            .await;
        let session = match read {
            Ok(Some(receipt)) => receipt.session,
            Ok(None) => return Ok(None),
            Err(error) => {
                tracing::warn!(run_id = %self.run.id, %error, "no shared context; every agent reads for itself");
                None
            }
        };
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let size = (snap.agents.iter().rev())
            .find(|a| session.is_some() && a.session_id == session)
            .and_then(context);
        let usable = session.filter(|_| size.is_some_and(|s| economy::FORK_CONTEXT.contains(&s)));
        let saved = usable.as_ref().map_or(json!(false), |id| json!(id));
        (self.service.store)
            .change(&self.run.id, |_, out| {
                checkpoint(out, &key, &saved);
                Ok(())
            })
            .await?;
        Ok(usable)
    }

    /// What the attempt before this one did, for a worker that starts without
    /// its conversation: its report and the lines it changed.
    pub(super) async fn handed_over(&self, attempt: &str, rel: &str) -> Result<String> {
        for step in self.service.store.snapshot(&self.run.id).await?.steps {
            let read = |job: &str| {
                let key = format!("{}:{attempt}{job}", step.id);
                async move { self.service.store.checkpoint(&self.run.id, &key).await }
            };
            let (Some(Value::String(base)), Some(Value::String(end))) =
                (read("-base").await?, read("-integrated").await?)
            else {
                continue;
            };
            let root = super::at(Path::new(&self.run.cwd), rel);
            let lines = match crate::token_opt::changed_lines(&root, rel, &base, &end).await {
                Ok(lines) => format!("\nThe lines it changed (read these first):\n{lines}"),
                // Git may have dropped an old attempt's trees; the branch has the work.
                Err(error) => {
                    tracing::warn!(run_id = %self.run.id, %error, attempt, "handing over an attempt without its lines");
                    String::new()
                }
            };
            let report = (read("").await?)
                .and_then(|v| v["report"]["summary"].as_str().map(str::to_string))
                .unwrap_or_default();
            return Ok(format!(
                "\nWhat the worker before you did is on the branch. Its report: {}{lines}",
                crate::token_opt::clip(&report, 3000)
            ));
        }
        Ok(String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JUDGES: [AgentRole; 4] = [
        AgentRole::PlanReviewer,
        AgentRole::TaskReviewer,
        AgentRole::LensReviewer,
        AgentRole::Skeptic,
    ];
    const MAKERS: [AgentRole; 5] = [
        AgentRole::Planner,
        AgentRole::Scanner,
        AgentRole::Implementer,
        AgentRole::Fixer,
        AgentRole::Conductor,
    ];

    fn agent(role: AgentRole, label: &str) -> ThreadFlowAgent {
        let mut row: ThreadFlowAgent = serde_json::from_value(json!({
            "id": "a", "run_id": "r", "role": role, "label": label, "provider": "claude",
            "status": "done", "activity": "", "budget_secs": 0, "active_secs": 0,
            "lock_wait_secs": 0, "tokens_in": 0, "tokens_out": 0, "tokens_cached": 0,
            "last_heartbeat_at": Utc::now(), "started_at": Utc::now()
        }))
        .unwrap();
        row.session_id = Some("s".into());
        row.task_id = Some("t".into());
        row.worktree_path = Some("/w".into());
        row.finished_at = Some(Utc::now());
        row.usage = Some(otto_core::agent_runtime::TurnTokenUsage {
            peak_context_tokens: Some(90_000),
            ..Default::default()
        });
        row
    }

    fn before(role: AgentRole, history: &[ThreadFlowAgent]) -> Option<Id> {
        let who = FlowRoleAssignment::default();
        let cwd = Some(Path::new("/w"));
        earlier(role, &["t".into()], &who, cwd, history, CacheLifetime::Long)
    }

    #[test]
    fn a_judge_never_starts_from_the_conversation_it_judges() {
        for judge in JUDGES {
            for maker in MAKERS {
                assert!(!may_share(maker, judge), "{judge:?} from {maker:?}");
                assert!(!may_share(judge, maker), "{maker:?} from {judge:?}");
                let made = [agent(maker, "Build · task")];
                for origin in [Origin::Thread("s".into()), Origin::Copy("s".into())] {
                    let started = origin.independent(&agent(judge, "Review"), &made);
                    assert_eq!(
                        started.began(),
                        AgentStart::Fresh,
                        "{judge:?} from {maker:?}"
                    );
                }
                assert_eq!(before(judge, &made), None);
            }
        }
        assert!(may_share(AgentRole::Implementer, AgentRole::Fixer));
    }

    #[test]
    fn everybody_may_copy_neutral_facts_and_nothing_else() {
        let facts = [agent(AgentRole::Conductor, "Scan · shared-context")];
        for role in JUDGES.into_iter().chain(MAKERS) {
            let who = agent(role, "Review");
            let copied = Origin::Copy("s".into()).independent(&who, &facts);
            assert_eq!(copied.began(), AgentStart::Forked);
            // It stays neutral: nobody goes on in it.
            let went_on = Origin::Thread("s".into()).independent(&who, &facts);
            assert_eq!(went_on.began(), AgentStart::Fresh);
        }
        // Its own reader does, asked again; in another conversation it does not.
        let asked_again = Origin::Thread("s".into()).independent(&facts[0], &facts);
        assert_eq!(asked_again.began(), AgentStart::Continued);
        let judged = [agent(AgentRole::Conductor, "Plan · decide")];
        let elsewhere = Origin::Thread("s".into()).independent(&facts[0], &judged);
        assert_eq!(elsewhere.began(), AgentStart::Fresh);
        let who = agent(AgentRole::Scanner, "Scan");
        let unknown = Origin::Copy("s".into()).independent(&who, &[]);
        assert_eq!(unknown.began(), AgentStart::Fresh);
    }

    #[test]
    fn a_fix_goes_on_where_the_code_was_written_while_that_is_cheaper() {
        let at = |change: &dyn Fn(&mut ThreadFlowAgent)| {
            let mut wrote = agent(AgentRole::Implementer, "Build · task-t-0");
            change(&mut wrote);
            before(AgentRole::Fixer, &[wrote])
        };
        assert_eq!(at(&|_| {}), Some("s".into()));
        assert_eq!(
            at(&|a| a.usage.as_mut().unwrap().peak_context_tokens = Some(300_000)),
            None
        );
        assert_eq!(
            at(&|a| a.usage = None),
            None,
            "an unknown size starts fresh"
        );
        assert_eq!(at(&|a| a.finished_at = None), None, "still at work");
        assert_eq!(at(&|a| a.status = AgentStatus::Failed), None);
        assert_eq!(at(&|a| a.provider = "codex".into()), None);
        assert_eq!(
            at(&|a| a.model = Some("the default".into())),
            Some("s".into())
        );
        assert_eq!(at(&|a| a.task_id = Some("u".into())), None);
        assert_eq!(
            at(&|a| a.worktree_path = Some("/elsewhere".into())),
            None,
            "its folder is another one"
        );
        let cold = Utc::now() - chrono::Duration::hours(2);
        assert_eq!(
            at(&|a| a.finished_at = Some(cold)),
            None,
            "90k would be sent again"
        );
    }
}
