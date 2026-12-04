use std::{path::PathBuf, sync::Arc, time::Duration};

use async_trait::async_trait;
use otto_agent_protocol::{
    AgentRuntime,
    step_runner::{DaemonStepHost, ThreadStepRunner},
};
use otto_agent_run::step::{StepEvent, StepRunner, StepTurn};
use otto_core::{
    Error, Id, Result,
    agent_runtime::{
        AttentionKind, CreateRuntimeSessionReq, OpenPeerReq, PROVIDER_SLUG_META_KEY,
        RuntimeEventBody, RuntimeReplay, TurnItem, TurnItemKind, TurnItemStatus, TurnTokenUsage,
    },
    cancel_signal::CancelSignal,
    event::Event,
    provider::{global_default, workspace_default},
};
use otto_sessions::{
    SessionManager,
    provider_models::{ModelProbe, probe_provider_models_cached},
};
use otto_state::{DbPool, McpApprovalRepo, SettingsRepo, WorkspacesRepo};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::types::{AgentRole, FlowRoleAssignment, ThreadFlowRun};

#[derive(Debug, Clone)]
pub struct FlowTurn {
    pub run: ThreadFlowRun,
    pub role: AgentRole,
    pub label: String,
    pub assignment: FlowRoleAssignment,
    pub cwd: PathBuf,
    pub thread: Option<Id>,
    pub task_id: Option<Id>,
    pub lens: Option<String>,
    pub prompt: String,
    pub read_only: bool,
    pub detached: bool,
    pub collect_commands: bool,
}

#[derive(Debug, Clone)]
pub enum AgentProgress {
    Started(Id),
    Activity(String),
    Waiting(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentOutput {
    pub session_id: Option<Id>,
    pub model: Option<String>,
    pub usage: TurnTokenUsage,
    pub reply: String,
    pub error: Option<String>,
    pub question: Option<String>,
    pub completed_commands: Vec<String>,
}

#[async_trait]
pub trait FlowAgentExecutor: Send + Sync + 'static {
    async fn resolve(
        &self,
        workspace: &str,
        role: &FlowRoleAssignment,
    ) -> Result<FlowRoleAssignment>;

    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>>;

    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput>;

    async fn discard_root(&self, _id: &Id) {}

    async fn stop(&self, _id: &Id) -> Result<()> {
        Ok(())
    }

    async fn command_running(&self, _id: &Id) -> bool {
        false
    }

    async fn nudge(&self, _id: &Id) -> Result<()> {
        Ok(())
    }

    /// Return the latest completed assistant message text on `id` updated after
    /// `since`, if any. Used when resuming a failed flow whose thread was
    /// manually continued by the user.
    async fn latest_reply_after(
        &self,
        _id: &Id,
        _since: chrono::DateTime<chrono::Utc>,
    ) -> Option<String> {
        None
    }
}

#[derive(Clone)]
pub struct RuntimeFlowExecutor {
    runtime: AgentRuntime,
    runner: Arc<ThreadStepRunner>,
    manager: Arc<SessionManager>,
    pool: DbPool,
}

impl RuntimeFlowExecutor {
    pub fn new(
        runtime: AgentRuntime,
        manager: Arc<SessionManager>,
        pool: DbPool,
        events: broadcast::Sender<Event>,
    ) -> Self {
        let host = DaemonStepHost {
            manager: manager.clone(),
            approvals: Some((McpApprovalRepo::new(pool.clone()), events)),
            resets: None,
        };
        let runner = ThreadStepRunner::new(runtime.clone(), Arc::new(host));
        Self {
            runtime,
            runner: Arc::new(runner),
            manager,
            pool,
        }
    }

    /// Metadata for the flow's main root thread: foreground in the main
    /// Threads list (`flow_root: true`, `surface: "threads"`, no background
    /// `source` so it is never hidden under Helpers).
    fn root_meta(&self, run: &ThreadFlowRun, slug: &str, read_only: bool) -> Value {
        json!({
            "surface": "threads", "flow_root": true, "run_id": run.id,
            "flow_preset": run.preset_name,
            "read_only": read_only, "project_settings": !read_only, PROVIDER_SLUG_META_KEY: slug,
        })
    }

    /// Metadata for background child worker threads opened by the flow engine.
    fn meta(&self, run: &ThreadFlowRun, slug: &str, read_only: bool) -> Value {
        json!({
            "source": "thread_flow", "surface": "threads", "flow_root": false,
            "run_id": run.id, "root_session_id": run.root_session_id,
            "flow_preset": run.preset_name,
            "read_only": read_only, "project_settings": !read_only, PROVIDER_SLUG_META_KEY: slug,
        })
    }

    async fn worker(&self, t: &FlowTurn, slug: &str) -> Result<Option<Id>> {
        if let Some(id) = &t.thread {
            return Ok(Some(id.clone()));
        }
        if t.detached {
            return Ok(None);
        }
        let Some(root) = &t.run.root_session_id else {
            return Ok(None);
        };
        let provider = self.runtime.resolve_runtime_provider(slug).ok_or_else(|| {
            Error::Invalid(format!("structured provider '{slug}' is unavailable"))
        })?;
        let s = self
            .runtime
            .open_peer(
                root,
                OpenPeerReq {
                    provider,
                    prompt: None,
                    title: Some(t.label.clone()),
                    model: t.assignment.model.clone(),
                    effort: t.assignment.effort.clone(),
                    cwd: Some(t.cwd.to_string_lossy().into_owned()),
                    meta: Some(self.meta(&t.run, slug, t.read_only)),
                },
            )
            .await?;
        Ok(Some(s.id))
    }
}

#[async_trait]
impl FlowAgentExecutor for RuntimeFlowExecutor {
    async fn resolve(
        &self,
        workspace: &str,
        role: &FlowRoleAssignment,
    ) -> Result<FlowRoleAssignment> {
        let registry = self.manager.providers();
        let provider = if let Some(provider) = role.provider.as_deref().filter(|p| !p.is_empty()) {
            provider.to_string()
        } else {
            let ws = WorkspacesRepo::new(self.pool.clone())
                .get(&workspace.to_string())
                .await?;
            let setting = SettingsRepo::new(self.pool.clone())
                .get("default_provider")
                .await?;
            [
                workspace_default(&ws.settings),
                global_default(setting.as_ref()),
                "claude",
            ]
            .map(str::to_string)
            .into_iter()
            .chain(registry.names())
            .find(|p| {
                self.runtime.resolve_runtime_provider(p).is_some()
                    && registry.program_for(p).is_some_and(|program| {
                        otto_sessions::tool_probe::command_resolves_fast(&program)
                    })
            })
            .ok_or_else(|| {
                Error::Invalid("no enabled, installed structured provider for Thread Flows".into())
            })?
        };
        if self.runtime.resolve_runtime_provider(&provider).is_none() {
            return Err(Error::Invalid(format!(
                "structured provider '{provider}' is unavailable"
            )));
        }
        let model = if let Some(model) =
            role.model.as_ref().filter(|model| !model.trim().is_empty())
        {
            Some(model.clone())
        } else {
            let catalog = probe_provider_models_cached(&ModelProbe::for_registry(registry)).await;
            match catalog.get(&provider) {
                Some(list) if !list.is_empty() => {
                    let ids = list.iter().map(|option| option.id.as_str());
                    Some(flagship_model(ids).ok_or_else(|| {
                        Error::Invalid(format!("no flagship model found for '{provider}'; choose a model in this flow's roles"))
                    })?.to_string())
                }
                // A provider without a catalog keeps its configured native default.
                _ => None,
            }
        };
        Ok(FlowRoleAssignment {
            provider: Some(provider),
            model,
            effort: role.effort.clone(),
        })
    }

    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>> {
        if let Some(id) = &run.root_session_id {
            let s = self.runtime.get(id).await?;
            if s.workspace_id != run.workspace_id || s.created_by != run.created_by {
                return Err(Error::Forbidden(
                    "the root thread must belong to the flow creator and workspace".into(),
                ));
            }
            if s.status == otto_core::agent_runtime::RuntimeSessionStatus::Closed
                || (s.meta_flag("read_only") && !run.config.read_only)
            {
                return Err(Error::Conflict(
                    "the root thread cannot host this flow".into(),
                ));
            }
            return Ok(Some(id.clone()));
        }
        let role = &run.config.roles.planner;
        let slug = role.provider.as_deref().unwrap_or("claude");
        let provider = self.runtime.resolve_runtime_provider(slug).ok_or_else(|| {
            Error::Invalid(format!("structured provider '{slug}' is unavailable"))
        })?;
        let s = self
            .runtime
            .create(
                &run.created_by,
                &run.workspace_id,
                CreateRuntimeSessionReq {
                    provider: Some(provider),
                    cwd: Some(run.cwd.clone()),
                    title: Some(run.title.clone()),
                    model: role.model.clone(),
                    meta: Some(self.root_meta(run, slug, run.config.read_only)),
                    ..Default::default()
                },
            )
            .await?;
        // The automatically created thread anchors the board and the child group.
        // Release its idle process so it cannot hold a slot needed by its children.
        if let Err(error) = self.runtime.release_process(&s.id).await {
            let _ = self.runtime.delete(&s.id).await;
            return Err(error);
        }
        Ok(Some(s.id))
    }

    async fn discard_root(&self, id: &Id) {
        let _ = self.runtime.delete(id).await;
    }

    async fn execute(
        &self,
        t: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput> {
        let slug = t.assignment.provider.as_deref().unwrap_or("claude");
        if let Some(id) = &t.thread {
            let session = self.runtime.get(id).await?;
            if session.workspace_id != t.run.workspace_id
                || session.created_by != t.run.created_by
                || session.cwd != t.cwd.to_string_lossy()
                || session.meta_flag("read_only") != t.read_only
                || session
                    .meta
                    .as_ref()
                    .and_then(|meta| meta["run_id"].as_str())
                    != Some(t.run.id.as_str())
            {
                return Err(Error::Conflict(
                    "flow worker thread no longer matches its assignment".into(),
                ));
            }
        }
        let mut new_peer = if t.thread.is_some() || t.detached {
            None
        } else {
            let owner = self.clone();
            let next = t.clone();
            let slug = slug.to_string();
            let (tx, rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                let result = owner.worker(&next, &slug).await.map(|id| {
                    id.map(|id| PeerCleanup {
                        runtime: owner.runtime.clone(),
                        id,
                    })
                });
                let _ = tx.send(result);
            });
            rx.await
                .map_err(|e| Error::Internal(format!("opening flow child: {e}")))??
        };
        let thread = new_peer
            .as_ref()
            .map(|peer| peer.id.clone())
            .or_else(|| t.thread.clone());
        let (start_sequence, mut start_ordinal) = if let Some(id) = &thread {
            let _ = progress.send(AgentProgress::Started(id.clone()));
            if t.collect_commands {
                (
                    self.runtime.get(id).await?.last_sequence,
                    self.runtime.turn_ordinal(id).await?,
                )
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        };
        let step = StepTurn {
            user_id: t.run.created_by.clone(),
            workspace_id: t.run.workspace_id.clone(),
            provider: slug.into(),
            model: t.assignment.model.clone(),
            effort: t.assignment.effort.clone(),
            cwd: t.cwd.clone(),
            title: t.label,
            meta: self.meta(&t.run, slug, t.read_only),
            prompt: t.prompt,
            continue_thread: thread.clone(),
            handoff: None,
            read_only: t.read_only,
            // The Flow watchdog counts engine and live heavy-lock waits separately.
            timeout: None,
            no_progress: None,
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let turn_cancel = CancelSignal::new();
        let execution = self.runner.run(step, tx, turn_cancel.clone());
        tokio::pin!(execution);
        let mut native_question = None;
        let mut stream_open = true;
        let outcome = loop {
            tokio::select! {
                outcome = &mut execution => break outcome,
                () = cancel.cancelled(), if !turn_cancel.is_cancelled() => turn_cancel.cancel(),
                event = rx.recv(), if stream_open => {
                    match event {
                        Some(StepEvent::Started { thread_id, start_ordinal: ordinal }) => {
                            start_ordinal = ordinal;
                            let _ = progress.send(AgentProgress::Started(thread_id));
                        }
                        Some(StepEvent::NeedsYou(att)) if att.kind == AttentionKind::Question => {
                            native_question = Some(att.text);
                            turn_cancel.cancel();
                        }
                        Some(StepEvent::NeedsYou(att)) => { let _ = progress.send(AgentProgress::Waiting(att.text)); }
                        Some(StepEvent::Waiting(reason)) => { let _ = progress.send(AgentProgress::Activity(reason.text)); }
                        Some(StepEvent::Activity(activity)) => { let _ = progress.send(AgentProgress::Activity(activity.phase)); }
                        Some(StepEvent::Working | StepEvent::Resumed { .. }) => {
                            let _ = progress.send(AgentProgress::Activity("Working".into()));
                        }
                        Some(StepEvent::Finishing) => { let _ = progress.send(AgentProgress::Activity("Finishing".into())); }
                        Some(StepEvent::Log(line)) => { let _ = progress.send(AgentProgress::Activity(line)); }
                        None => stream_open = false,
                    }
                }
            }
        };
        let settled = outcome
            .as_ref()
            .ok()
            .map(|o| o.thread_id.clone())
            .filter(|id| !id.is_empty())
            .or(thread);
        let mut completed_commands = Vec::new();
        if let Some(id) = &settled {
            if t.collect_commands && outcome.as_ref().is_ok_and(|o| o.error.is_none()) {
                match self.runtime.replay(id, start_sequence).await {
                    Ok(replay) => completed_commands = commands(replay, start_ordinal),
                    Err(error) => tracing::warn!(%id, %error, "reading Thread Flow gate evidence"),
                }
            }
            // Release process limits while keeping the conversation available
            // from the task board, and reopen this record on reuse.
            self.runner
                .close(id, chrono::Utc::now() + chrono::Duration::days(365))
                .await;
            if let Some(peer) = &mut new_peer {
                peer.id.clear();
            }
        }
        let outcome = outcome?;
        Ok(AgentOutput {
            session_id: settled,
            model: outcome.model,
            usage: outcome.usage,
            reply: outcome.reply,
            error: if native_question.is_some() {
                None
            } else {
                outcome.error.map(|e| e.message)
            },
            question: native_question,
            completed_commands,
        })
    }

    async fn stop(&self, id: &Id) -> Result<()> {
        let _ = self.runtime.interrupt(id).await;
        self.runtime.close(id).await.map(|_| ())
    }

    async fn command_running(&self, id: &Id) -> bool {
        tokio::time::timeout(
            Duration::from_secs(2),
            self.runtime.turn_has_active_work(id),
        )
        .await
        .is_ok_and(|result| result.unwrap_or(false))
    }

    async fn nudge(&self, id: &Id) -> Result<()> {
        tokio::time::timeout(
            Duration::from_secs(3),
            self.runtime
                .notice(id, "Thread Flow is waiting for agent progress."),
        )
        .await
        .map_err(|_| Error::Upstream("thread progress check timed out".into()))?
    }

    async fn latest_reply_after(
        &self,
        id: &Id,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Option<String> {
        let replay = tokio::time::timeout(Duration::from_secs(3), self.runtime.replay(id, 0))
            .await
            .ok()?
            .ok()?;
        let (turns, items): (Vec<otto_core::agent_runtime::ProviderTurn>, Vec<TurnItem>) =
            match replay {
                RuntimeReplay::Snapshot { snapshot, .. } => (snapshot.turns, snapshot.turn_items),
                RuntimeReplay::Events { events, .. } => {
                    let mut turn_map = std::collections::BTreeMap::new();
                    let mut item_map = std::collections::BTreeMap::new();
                    for event in events {
                        match event.body {
                            RuntimeEventBody::ProviderTurnUpdated { provider_turn } => {
                                turn_map.insert(provider_turn.id.clone(), provider_turn);
                            }
                            RuntimeEventBody::TurnItemUpdated { turn_item } => {
                                item_map.insert(turn_item.id.clone(), turn_item);
                            }
                            _ => {}
                        }
                    }
                    (
                        turn_map.into_values().collect(),
                        item_map.into_values().collect(),
                    )
                }
            };
        // Only adopt a reply from a COMPLETED user-initiated manual turn that
        // started (or completed, when started_at is absent) after the failure,
        // so in-progress turns or background/stale replies are never adopted.
        let qualifying_turn_ids: std::collections::HashSet<&Id> = turns
            .iter()
            .filter(|t| {
                t.status == otto_core::agent_runtime::ProviderTurnStatus::Completed
                    && t.origin == otto_core::agent_runtime::TurnOrigin::User
                    && t.started_at
                        .or(t.completed_at)
                        .is_some_and(|at| at >= since)
            })
            .map(|t| &t.id)
            .collect();
        if qualifying_turn_ids.is_empty() {
            return None;
        }
        items
            .into_iter()
            .filter(|item| {
                item.updated_at > since
                    && item
                        .turn_id
                        .as_ref()
                        .is_some_and(|tid| qualifying_turn_ids.contains(tid))
            })
            .filter_map(|item| match item.kind {
                TurnItemKind::AssistantMessage {
                    text,
                    streaming: false,
                    ..
                } if !text.trim().is_empty() => Some((item.ordinal, text)),
                _ => None,
            })
            .max_by_key(|(ordinal, _)| *ordinal)
            .map(|(_, text)| text)
    }
}

struct PeerCleanup {
    runtime: AgentRuntime,
    id: Id,
}

impl Drop for PeerCleanup {
    fn drop(&mut self) {
        if !self.id.is_empty() {
            let runtime = self.runtime.clone();
            let id = std::mem::take(&mut self.id);
            tokio::spawn(async move {
                let _ = runtime.interrupt(&id).await;
                let _ = runtime
                    .close_retained(&id, chrono::Utc::now() + chrono::Duration::days(365))
                    .await;
            });
        }
    }
}

fn flagship_model<'a>(models: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    models.into_iter().find(|id| {
        let lower = id.to_ascii_lowercase();
        !lower.split(['-', '/', '.', '_']).any(|part| {
            matches!(
                part,
                "mini"
                    | "nano"
                    | "haiku"
                    | "sonnet"
                    | "flash"
                    | "lite"
                    | "free"
                    | "fast"
                    | "sparks"
                    | "spark"
                    | "small"
                    | "oss"
            )
        })
    })
}

fn commands(replay: RuntimeReplay, start_ordinal: u32) -> Vec<String> {
    let completed = |item: TurnItem| match item.kind {
        TurnItemKind::CommandExecution {
            input, exit_code, ..
        } if item.status == TurnItemStatus::Completed && exit_code.is_none_or(|code| code == 0) => {
            Some(input)
        }
        _ => None,
    };
    match replay {
        RuntimeReplay::Events { events, .. } => {
            // Replays can include several upserts for one command. Only the
            // final status counts as evidence.
            let mut items = std::collections::BTreeMap::new();
            for event in events {
                if let RuntimeEventBody::TurnItemUpdated { turn_item } = event.body {
                    items.insert(turn_item.id.clone(), turn_item);
                }
            }
            items.into_values().filter_map(completed).collect()
        }
        RuntimeReplay::Snapshot { snapshot, .. } => {
            let turns: std::collections::HashSet<_> = snapshot
                .turns
                .into_iter()
                .filter(|t| t.ordinal > start_ordinal)
                .map(|t| t.id)
                .collect();
            snapshot
                .turn_items
                .into_iter()
                .filter(|i| i.turn_id.as_ref().is_some_and(|id| turns.contains(id)))
                .filter_map(completed)
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::flagship_model;

    #[test]
    fn default_selection_skips_lower_tiers_in_catalog_order() {
        assert_eq!(
            flagship_model(["claude-haiku", "claude-sonnet", "claude-opus"].into_iter()),
            Some("claude-opus")
        );
        assert_eq!(
            flagship_model(["gpt-5.4-mini", "gpt-5.4"].into_iter()),
            Some("gpt-5.4")
        );
        assert_eq!(
            flagship_model(["gemini-3-flash", "gemini-3-lite"].into_iter()),
            None
        );
    }
}
