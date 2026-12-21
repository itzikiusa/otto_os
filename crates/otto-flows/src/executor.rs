use std::{collections::HashSet, path::PathBuf, sync::Arc, time::Duration};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use otto_agent_protocol::{
    AgentRuntime,
    step_runner::{DaemonStepHost, ThreadStepRunner},
};
use otto_agent_run::step::{StepEvent, StepRunner, StepTurn};
use otto_core::{
    Error, Id, Result,
    agent_runtime::{
        AttentionKind, CreateRuntimeSessionReq, OpenPeerReq, PROVIDER_SLUG_META_KEY, PromptFile,
        PromptImage, RuntimeEventBody, RuntimeReplay, RuntimeSessionStatus, TurnItem, TurnItemKind,
        TurnItemStatus, TurnTokenUsage,
    },
    cancel_signal::CancelSignal,
    event::Event,
    new_id,
    provider::{global_default, workspace_default},
};
use otto_sessions::{
    SessionManager,
    provider_models::{ModelProbe, PickCheck, check_pick, probe_provider_models_cached},
};
use otto_state::{DbPool, McpApprovalRepo, SettingsRepo, WorkspacesRepo};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::types::{AgentRole, FlowRoleAssignment, ThreadFlowRun};

/// Callback returning when a provider's usage limit resets for the flow's
/// active account (`provider`, `meta` carrying `user_id` and optional `account_id`).
pub type UsageResetsLookup = Arc<
    dyn Fn(String, Value) -> otto_core::auth::BoxFuture<'static, Option<DateTime<Utc>>>
        + Send
        + Sync,
>;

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
    /// OT-06.26: Effective remaining step budget in seconds for the executing
    /// agent (honoring per-step overrides and subtracting elapsed active time).
    /// `None` means unlimited step budget.
    pub remaining_budget_secs: Option<u64>,
}

#[derive(Debug, Clone)]
pub enum AgentProgress {
    Started(Id),
    Activity(String),
    /// A live wait on a person (an approval); later activity keeps it.
    Waiting(String),
    /// The wait was answered and the turn goes on.
    Resumed,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentOutput {
    pub session_id: Option<Id>,
    pub model: Option<String>,
    pub usage: TurnTokenUsage,
    pub reply: String,
    /// A person's message ran as its own turn after the flow's prompt, so
    /// `reply` may answer them instead of being the report.
    #[serde(default)]
    pub person_turn: bool,
    pub error: Option<String>,
    /// The step runner's error class (`rate_limit`, `provider`, `spawn`, …).
    #[serde(default)]
    pub error_class: Option<String>,
    /// True when the underlying step runner already consulted the active
    /// account's usage-limit reset lookup for this turn.
    #[serde(default)]
    pub usage_limit_recovered: bool,
    /// Effective provider slug that actually ran this turn (inherited from a
    /// continued thread when reused, else the role's explicit provider).
    #[serde(default)]
    pub effective_provider: Option<String>,
    /// Effective account id resolved for this turn (role, continued thread, or
    /// same-provider root session).
    #[serde(default)]
    pub effective_account_id: Option<String>,
    pub question: Option<String>,
    /// Commands the thread ran in this turn (collected for gate turns).
    pub commands: Vec<ObservedCommand>,
}

/// A command the daemon saw a thread run, with its outcome.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ObservedCommand {
    pub command: String,
    pub exit_code: Option<i32>,
    /// Exit 0, or settled in the foreground when the provider gives no code.
    pub passed: bool,
    /// The last 2 KiB of output; `None` when the provider gave none.
    pub output_tail: Option<String>,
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

    /// Maximum open children in a group. Detached worktrees do not use a slot.
    async fn linked_capacity(&self) -> usize {
        usize::MAX
    }

    async fn discard_root(&self, _id: &Id) {}

    /// The flow run whose worker thread `id` is, from the thread's metadata.
    async fn flow_run_of(&self, _id: &Id) -> Option<Id> {
        None
    }

    async fn stop(&self, _id: &Id) -> Result<()> {
        Ok(())
    }

    async fn command_running(&self, _id: &Id) -> bool {
        false
    }

    async fn nudge(&self, _id: &Id) -> Result<()> {
        Ok(())
    }

    /// Post a progress note to a thread without starting a turn. Best effort.
    async fn notify_thread(&self, _id: &Id, _message: &str) {}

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

    /// Look up the provider's usage-limit reset timestamp for the active flow
    /// account only (`provider`, `user_id`, optional `account_id`). Returns
    /// `None` when no reset time is known for that exact account.
    async fn usage_resets_at(
        &self,
        _provider: &str,
        _user_id: &str,
        _account_id: Option<&str>,
    ) -> Option<DateTime<Utc>> {
        None
    }
}

/// Wrap a host usage-reset lookup with per-turn single-resume enforcement and
/// step-budget gating so a missing reset time is recovered at most once within
/// budget for the selected flow account only.
pub(crate) fn scoped_usage_resets(lookup: UsageResetsLookup) -> UsageResetsLookup {
    let seen_turns: Arc<std::sync::Mutex<HashSet<String>>> = Arc::default();
    Arc::new(move |provider: String, meta: Value| {
        let lookup = lookup.clone();
        let seen_turns = seen_turns.clone();
        Box::pin(async move {
            let turn_id = meta
                .get("flow_turn_id")
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(tid) = &turn_id {
                let mut seen = seen_turns
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !seen.insert(tid.clone()) {
                    // Already recovered once for this turn; hold instead of looping.
                    return None;
                }
                if seen.len() > 2048 {
                    seen.clear();
                    seen.insert(tid.clone());
                }
            }
            let budget_secs = meta.get("reset_budget_secs").and_then(Value::as_u64);
            // Forward only the selected account identity and user_id.
            let mut scoped = json!({
                "user_id": meta.get("user_id").cloned().unwrap_or(Value::Null),
            });
            if let Some(account) = meta
                .get("account_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                scoped["account_id"] = json!(account);
            }
            let reset_at = lookup(provider, scoped).await?;
            let wait = (reset_at - Utc::now()).to_std().unwrap_or_default();
            if budget_secs.is_some_and(|b| wait > Duration::from_secs(b)) {
                return None;
            }
            Some(reset_at)
        })
    })
}

#[derive(Clone)]
pub struct RuntimeFlowExecutor {
    runtime: AgentRuntime,
    runner: Arc<dyn StepRunner>,
    manager: Arc<SessionManager>,
    pool: DbPool,
    resets: Option<UsageResetsLookup>,
}

impl RuntimeFlowExecutor {
    pub fn new(
        runtime: AgentRuntime,
        manager: Arc<SessionManager>,
        pool: DbPool,
        events: broadcast::Sender<Event>,
    ) -> Self {
        Self::new_with_runner(runtime, manager, pool, events, |runner| runner)
    }

    pub fn new_with_runner(
        runtime: AgentRuntime,
        manager: Arc<SessionManager>,
        pool: DbPool,
        events: broadcast::Sender<Event>,
        decorate: impl FnOnce(Arc<dyn StepRunner>) -> Arc<dyn StepRunner>,
    ) -> Self {
        Self::new_with_resets(runtime, manager, pool, events, None, decorate)
    }

    pub fn new_with_resets(
        runtime: AgentRuntime,
        manager: Arc<SessionManager>,
        pool: DbPool,
        events: broadcast::Sender<Event>,
        resets: Option<UsageResetsLookup>,
        decorate: impl FnOnce(Arc<dyn StepRunner>) -> Arc<dyn StepRunner>,
    ) -> Self {
        let host = DaemonStepHost {
            manager: manager.clone(),
            approvals: Some((McpApprovalRepo::new(pool.clone()), events)),
            resets: resets.clone().map(scoped_usage_resets),
        };
        let runner = ThreadStepRunner::new(runtime.clone(), Arc::new(host));
        Self {
            runtime,
            runner: decorate(Arc::new(runner)),
            manager,
            pool,
            resets,
        }
    }

    /// Resolve the active account selected for this flow turn, consulting only
    /// the explicit role assignment, the continued thread, or the flow root
    /// when it runs on the same provider.
    async fn active_account_id(&self, t: &FlowTurn, slug: &str) -> Option<String> {
        if let Some(account) = t
            .assignment
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(account.to_string());
        }
        if let Some(id) = &t.thread
            && let Ok(session) = self.runtime.get(id).await
            && session.provider_slug() == slug
            && let Some(account) = session
                .account_id()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Some(account.to_string());
        }
        if let Some(root) = &t.run.root_session_id
            && let Ok(session) = self.runtime.get(root).await
            && session.provider_slug() == slug
            && let Some(account) = session
                .account_id()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Some(account.to_string());
        }
        None
    }

    /// Metadata for the flow's main root thread: foreground in the main
    /// Threads list (`flow_root: true`, `surface: "threads"`, no background
    /// `source` so it is never hidden under Helpers).
    fn root_meta(&self, run: &ThreadFlowRun, slug: &str, read_only: bool) -> Value {
        let mut meta = json!({
            "surface": "threads", "flow_root": true, "run_id": run.id,
            "user_id": run.created_by,
            "flow_preset": run.preset_name,
            "read_only": read_only, "project_settings": !read_only, PROVIDER_SLUG_META_KEY: slug,
        });
        if let Some(account) = run
            .config
            .roles
            .planner
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            meta["account_id"] = json!(account);
        }
        meta
    }

    /// Metadata for background child worker threads opened by the flow engine.
    fn meta(
        &self,
        run: &ThreadFlowRun,
        slug: &str,
        read_only: bool,
        account_id: Option<&str>,
    ) -> Value {
        let mut meta = json!({
            "source": "thread_flow", "surface": "threads", "flow_root": false,
            "run_id": run.id, "root_session_id": run.root_session_id,
            "user_id": run.created_by,
            "flow_preset": run.preset_name,
            "read_only": read_only, "project_settings": !read_only, PROVIDER_SLUG_META_KEY: slug,
        });
        if let Some(account) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
            meta["account_id"] = json!(account);
        }
        meta
    }

    async fn worker(
        &self,
        t: &FlowTurn,
        slug: &str,
        account_id: Option<&str>,
    ) -> Result<Option<Id>> {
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
        let opened = self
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
                    meta: Some(self.meta(&t.run, slug, t.read_only, account_id)),
                },
            )
            .await;
        match opened {
            Ok(s) => Ok(Some(s.id)),
            // A closed or deleted root cannot host children; the step runner
            // then starts a standalone worker thread (same flow metadata).
            Err(error) => match self.runtime.get(root).await {
                Ok(session) if session.status == RuntimeSessionStatus::Closed => Ok(None),
                Err(Error::NotFound(_)) => Ok(None),
                // A full group, a refused folder or a spawn failure must
                // not start the same worker again as an unrelated thread.
                _ => Err(error),
            },
        }
    }
}

#[async_trait]
impl FlowAgentExecutor for RuntimeFlowExecutor {
    async fn linked_capacity(&self) -> usize {
        self.manager.thread_max_linked_open().await
    }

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
        // A stale explicit pick is a configuration error. Reject it before
        // creating a root and workers instead of retrying every failed spawn.
        // An unavailable catalog remains unverified, just as in the runner.
        if let PickCheck::Invalid(reason) = check_pick(
            registry,
            &provider,
            role.model.as_deref(),
            role.effort.as_deref(),
        )
        .await
        {
            return Err(Error::Invalid(reason));
        }
        let model =
            if let Some(model) = role.model.as_ref().filter(|model| !model.trim().is_empty()) {
                Some(model.clone())
            } else {
                let catalog =
                    probe_provider_models_cached(&ModelProbe::for_registry(registry)).await;
                match catalog.get(&provider) {
                    Some(list) => flagship_model(list.iter().map(|option| option.id.as_str()))
                        .map(str::to_string),
                    // A provider without a catalog keeps its configured native default.
                    _ => None,
                }
            };
        Ok(FlowRoleAssignment {
            provider: Some(provider),
            model,
            effort: role.effort.clone(),
            account_id: role.account_id.clone(),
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
            // Mark the attached thread as the flow's root, as a created one
            // is, so it lists under Working with its Flow badge everywhere.
            let patch = json!({
                "flow_root": true, "run_id": run.id, "flow_preset": run.preset_name,
            });
            if let Value::Object(patch) = patch
                && let Err(error) = self.runtime.update_thread_meta(id, patch).await
            {
                tracing::warn!(%id, %error, "marking a Thread Flow root thread");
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
        // Reuse a worker thread only while it still matches this turn; a
        // deleted, moved or differently-confined thread gets a fresh one.
        let reused_session = match &t.thread {
            Some(id) => self.runtime.get(id).await.ok().filter(|session| {
                session.workspace_id == t.run.workspace_id
                    && session.created_by == t.run.created_by
                    && session.cwd == t.cwd.to_string_lossy()
                    && session.meta_flag("read_only") == t.read_only
                    && session
                        .meta
                        .as_ref()
                        .and_then(|meta| meta["run_id"].as_str())
                        == Some(t.run.id.as_str())
            }),
            None => None,
        };
        let effective_provider = reused_session
            .as_ref()
            .map(|session| session.provider.as_str().to_string())
            .or_else(|| {
                t.assignment
                    .provider
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            });
        let slug = effective_provider
            .clone()
            .unwrap_or_else(|| "claude".to_string());
        let reuse = reused_session.map(|session| session.id);
        if t.thread.is_some() && reuse.is_none() {
            tracing::warn!(run_id = %t.run.id, "Thread Flow worker thread changed; starting a fresh one");
        }
        // A fresh thread gets the request's attachments with its brief; a
        // reused one already has them.
        let (images, files) = if reuse.is_none() {
            attachments(&t.run).await
        } else {
            Default::default()
        };
        let t = FlowTurn { thread: reuse, ..t };
        let account_id = self.active_account_id(&t, &slug).await;
        let mut new_peer = if t.thread.is_some() || t.detached {
            None
        } else {
            let owner = self.clone();
            let next = t.clone();
            let slug = slug.clone();
            let account = account_id.clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                let result = owner
                    .worker(&next, &slug, account.as_deref())
                    .await
                    .map(|id| {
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
        let mut step_meta = self.meta(&t.run, &slug, t.read_only, account_id.as_deref());
        step_meta["flow_turn_id"] = json!(new_id());
        if let Some(remaining) = t.remaining_budget_secs {
            step_meta["reset_budget_secs"] = json!(remaining);
        }
        let step = StepTurn {
            user_id: t.run.created_by.clone(),
            workspace_id: t.run.workspace_id.clone(),
            provider: slug.clone(),
            model: t.assignment.model.clone(),
            effort: t.assignment.effort.clone(),
            cwd: t.cwd.clone(),
            title: t.label,
            meta: step_meta,
            prompt: t.prompt,
            images,
            files,
            continue_thread: thread.clone(),
            handoff: None,
            access_mode: None,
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
                        Some(StepEvent::Working) => {
                            let _ = progress.send(AgentProgress::Activity("Working".into()));
                        }
                        Some(StepEvent::Resumed { .. }) => { let _ = progress.send(AgentProgress::Resumed); }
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
        let mut observed = Vec::new();
        if let Some(id) = &settled {
            if t.collect_commands && outcome.as_ref().is_ok_and(|o| o.error.is_none()) {
                match self.runtime.replay(id, start_sequence).await {
                    Ok(replay) => observed = commands(replay, start_ordinal),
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
        // A decorated runner may refuse a launch before the provider runs.
        // Keep this distinct from a failed agent reply or a storage error.
        if let Err(Error::Invalid(reason)) = &outcome {
            return Ok(AgentOutput {
                session_id: settled,
                error: Some(reason.clone()),
                error_class: Some("admission".into()),
                ..Default::default()
            });
        }
        let outcome = outcome?;
        let error = outcome.error.filter(|_| native_question.is_none());
        let usage_limit_recovered = self.resets.is_some()
            && error
                .as_ref()
                .is_some_and(|e| e.class.as_str() == "usage_limit");
        Ok(AgentOutput {
            session_id: settled,
            model: outcome.model,
            usage: outcome.usage,
            reply: outcome.reply,
            person_turn: outcome.person_turn,
            error_class: error.as_ref().map(|e| e.class.as_str().to_string()),
            usage_limit_recovered,
            effective_provider,
            effective_account_id: account_id,
            error: error.map(|e| e.message),
            question: native_question,
            commands: observed,
        })
    }

    async fn flow_run_of(&self, id: &Id) -> Option<Id> {
        let session = self.runtime.get(id).await.ok()?;
        let meta = session.meta.as_ref()?;
        (meta["source"] == "thread_flow")
            .then(|| meta["run_id"].as_str().map(str::to_string))
            .flatten()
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

    async fn notify_thread(&self, id: &Id, message: &str) {
        match tokio::time::timeout(Duration::from_secs(3), self.runtime.notice(id, message)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::debug!(%id, %error, "posting a Thread Flow notice"),
            Err(_) => tracing::debug!(%id, "posting a Thread Flow notice timed out"),
        }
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

    async fn usage_resets_at(
        &self,
        provider: &str,
        user_id: &str,
        account_id: Option<&str>,
    ) -> Option<DateTime<Utc>> {
        let lookup = self.resets.as_ref()?;
        let mut meta = json!({ "user_id": user_id });
        if let Some(account) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
            meta["account_id"] = json!(account);
        }
        lookup(provider.to_string(), meta).await
    }
}

/// The run's request attachments as prompt parts (images, PDFs). A file
/// gone from disk is left out.
async fn attachments(run: &ThreadFlowRun) -> (Vec<PromptImage>, Vec<PromptFile>) {
    use base64::Engine;
    let (mut images, mut files) = (Vec::new(), Vec::new());
    for a in &run.attachments {
        let bytes = match tokio::fs::read(&a.path).await {
            Ok(b) => b,
            Err(error) => {
                tracing::warn!(run_id = %run.id, path = %a.path, %error, "reading a flow attachment");
                continue;
            }
        };
        let data_base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        if a.mime.starts_with("image/") {
            images.push(PromptImage {
                mime: a.mime.clone(),
                data_base64,
                name: Some(a.name.clone()),
            });
        } else {
            files.push(PromptFile {
                mime: a.mime.clone(),
                name: a.name.clone(),
                data_base64,
                path: None,
            });
        }
    }
    (images, files)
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

/// The first catalog model that is not a lower tier, else the catalog's first.
fn flagship_model<'a>(models: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let models: Vec<&str> = models.collect();
    let flagship = models.iter().copied().find(|id| {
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
    });
    flagship.or_else(|| models.first().copied())
}

fn commands(replay: RuntimeReplay, start_ordinal: u32) -> Vec<ObservedCommand> {
    let completed = |item: TurnItem| match item.kind {
        TurnItemKind::CommandExecution {
            input,
            output,
            exit_code,
        } if !item.status.is_open() => Some(ObservedCommand {
            passed: item.status == TurnItemStatus::Completed
                && item.error.is_none()
                && succeeded(exit_code, output.as_deref()),
            command: input,
            exit_code,
            output_tail: output.map(|out| tail(&out, 2048).to_string()),
        }),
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

/// The last `max` bytes of `text`, starting on a character boundary.
pub(crate) fn tail(text: &str, max: usize) -> &str {
    let start = text.ceil_char_boundary(text.len().saturating_sub(max));
    &text[start..]
}

/// Gate evidence: an explicit exit 0. Claude, ACP and Pi never report exit
/// codes, so for them a completed, error-free command counts unless it was
/// only started in the background.
fn succeeded(exit_code: Option<i32>, output: Option<&str>) -> bool {
    match exit_code {
        Some(code) => code == 0,
        None => !output.is_some_and(|out| out.contains("running in background")),
    }
}

#[cfg(test)]
mod tests {
    use super::{flagship_model, succeeded};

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
        // A catalog of lower tiers only falls back to its first model.
        assert_eq!(
            flagship_model(["gemini-3-flash", "gemini-3-lite"].into_iter()),
            Some("gemini-3-flash")
        );
        assert_eq!(flagship_model(std::iter::empty()), None);
    }

    #[test]
    fn gate_evidence_needs_exit_zero_or_a_settled_foreground_command() {
        assert!(succeeded(Some(0), None));
        assert!(!succeeded(Some(1), None));
        assert!(!succeeded(Some(101), Some("test result: FAILED")));
        // Drivers without exit codes: a settled foreground command counts.
        assert!(succeeded(None, Some("test result: ok")));
        assert!(succeeded(None, None));
        assert!(!succeeded(
            None,
            Some("Command running in background with ID: bash_1")
        ));
    }
}
