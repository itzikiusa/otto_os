use std::{path::PathBuf, sync::Arc, time::Duration};

use async_trait::async_trait;
use otto_agent_protocol::{
    AgentRuntime, OpenWork,
    runtime::Asked,
    step_runner::{DaemonStepHost, RESUME_FAILED, ThreadStepRunner},
};
use otto_agent_run::step::{StepError, StepErrorClass, StepEvent, StepRunner, StepTurn};
use otto_core::{
    Error, Id, Result,
    agent_runtime::{
        ApprovalDecision, Attention, AttentionKind, AttentionVia, CreateRuntimeSessionReq,
        FACT_COLLECTOR_META_KEY, OTTO_READS_META_KEY, OpenPeerReq, PROVIDER_SLUG_META_KEY,
        PromptFile, PromptImage, RuntimeEventBody, RuntimeProvider, RuntimeReplay, RuntimeSession,
        RuntimeSessionStatus, TurnItem, TurnItemKind, TurnItemStatus, TurnTokenUsage,
    },
    cancel_signal::CancelSignal,
    economy::{
        CACHE_META_KEY, CONTEXT_META_KEY, CacheLifetime, FORK_META_KEY, Prompt, SHARED_META_KEY,
    },
    event::Event,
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

use crate::engine::Ended;
use crate::types::{AgentRole, FlowRoleAssignment, ThreadFlowRun};

#[derive(Debug, Clone)]
pub struct FlowTurn {
    pub run: ThreadFlowRun,
    pub role: AgentRole,
    pub label: String,
    pub assignment: FlowRoleAssignment,
    pub cwd: PathBuf,
    pub thread: Option<Id>,
    /// Start as a copy of this thread, under this turn's own rights.
    pub copy_of: Option<Id>,
    /// The context size the agent compacts its conversation at.
    pub context_limit: u64,
    pub task_id: Option<Id>,
    pub lens: Option<String>,
    pub prompt: String,
    /// So many bytes at the start of `prompt` every agent of the role gets.
    pub shared_len: usize,
    pub read_only: bool,
    pub detached: bool,
    pub collect_commands: bool,
    /// A read-only turn that gets Otto's governed tools, for reads only; the
    /// other read-only turns get none.
    pub otto_tools: bool,
    /// A fact collector's turn: it answers from the folder, not from the web.
    pub collects: bool,
    /// The git dirs of the repositories checked out in folders of `cwd`,
    /// which the agent sandbox lets the turn commit to. Empty when `cwd` is
    /// inside a repository itself.
    pub git_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub enum AgentProgress {
    Started(Id),
    Activity(String),
    /// A live wait on a person (an approval); later activity keeps it.
    Waiting(String),
    /// The wait was answered and the turn goes on.
    Resumed,
    /// The turn waits for a permission until `Answered` names its request.
    Asks(Box<PermissionAsk>),
    /// Somebody answered the request, or it is gone (`allowed` unset).
    Answered {
        request: Id,
        allowed: Option<bool>,
        by: Option<Id>,
    },
    /// What the agent is doing right now, from its timeline items
    /// (`otto_agent_protocol::live_line`; structured runtime only).
    Live(otto_core::agent_runtime::LiveLine),
}

/// A permission request of a worker.
#[derive(Debug, Clone)]
pub struct PermissionAsk {
    /// The thread that asks: the worker's, or one below it.
    pub thread: Id,
    pub request: Id,
    pub asked: Asked,
    /// A governed Otto tool asks: it is answered in Otto's approvals.
    pub elsewhere: bool,
}

/// A command a thread ran, with the time it ran in.
#[derive(Debug, Clone)]
pub struct RanCommand {
    pub command: String,
    pub output: Option<String>,
    pub from: std::time::SystemTime,
    pub to: std::time::SystemTime,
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
    pub question: Option<String>,
    /// Commands the thread ran in this turn (collected for gate turns).
    pub commands: Vec<ObservedCommand>,
    /// The decision that ended the turn.
    #[serde(skip)]
    pub told: Option<Ended>,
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

    /// Refuse an account that is not `owner`'s, is gone, or belongs to another
    /// provider than the role runs on.
    async fn check_account(&self, _owner: &Id, role: &FlowRoleAssignment) -> Result<()> {
        match role.account() {
            Some(_) => Err(Error::Invalid("accounts are not available here".into())),
            None => Ok(()),
        }
    }

    async fn root(&self, run: &ThreadFlowRun) -> Result<Option<Id>>;

    async fn execute(
        &self,
        turn: FlowTurn,
        progress: mpsc::UnboundedSender<AgentProgress>,
        cancel: CancelSignal,
    ) -> Result<AgentOutput>;

    /// The model of `provider` that looks up facts as well as its flagship and
    /// costs less, when it is known and enabled.
    async fn lighter(&self, _provider: &str) -> Option<String> {
        None
    }

    /// Whether a thread of `role`'s provider can start as a copy of another.
    async fn copies(&self, _role: &FlowRoleAssignment) -> bool {
        false
    }

    /// Whether a read-only worker of `provider` has no shell and no web access.
    fn sealed(&self, provider: &str) -> bool {
        provider == "claude"
    }

    /// Maximum open children in a group. Detached worktrees do not use a slot.
    async fn linked_capacity(&self) -> usize {
        usize::MAX
    }

    /// How people read a pick: the provider's name and the model's, if any.
    async fn describe(&self, role: &FlowRoleAssignment) -> (String, Option<String>) {
        let provider = role.provider.clone().unwrap_or_default();
        (provider, role.model.clone())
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

    /// The process of thread `id`, and the command or tool it waits for.
    async fn open_work(&self, _id: &Id) -> (Option<u32>, Option<OpenWork>) {
        (None, None)
    }

    /// Answer permission request `request` of thread `id` for `by`: allow it
    /// once, or deny it with `denied`, which the agent reads.
    async fn answer_permission(
        &self,
        _id: &Id,
        _request: &str,
        _by: &str,
        _denied: Option<&str>,
    ) -> Result<()> {
        Err(Error::Invalid(
            "permission requests are not supported".into(),
        ))
    }

    /// The commands thread `id` ran that succeeded.
    async fn ran(&self, _id: &Id) -> Vec<RanCommand> {
        Vec::new()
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
}

/// The longest usage limit a turn waits out in its place, with the agent and
/// heavy-command places it holds: a five-hour window. A weekly one pauses the
/// run, which shows the reset.
const MAX_LIMIT_WAIT_HOURS: i64 = 6;

fn long_wait(att: &Attention, now: chrono::DateTime<chrono::Utc>) -> bool {
    att.kind == AttentionKind::UsageLimit
        && (att.resets_at).is_none_or(|at| at - now > chrono::Duration::hours(MAX_LIMIT_WAIT_HOURS))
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

    fn turn_meta(&self, t: &FlowTurn, slug: &str) -> Value {
        let mut meta = self.meta(&t.run, slug, t.read_only);
        if t.otto_tools {
            meta[OTTO_READS_META_KEY] = Value::Bool(true);
        }
        if t.collects {
            meta[FACT_COLLECTOR_META_KEY] = Value::Bool(true);
        }
        // Named also when it is the default login: a linked thread would take
        // its opener's account otherwise.
        meta["account_id"] = json!(t.assignment.account());
        meta[CACHE_META_KEY] = json!(CacheLifetime::of_turn(!t.read_only).word());
        meta[CONTEXT_META_KEY] = json!(t.context_limit);
        if t.shared_len > 0 {
            meta[SHARED_META_KEY] = json!(Prompt::split(&t.prompt, t.shared_len).shared_id());
        }
        if let Some(source) = &t.copy_of {
            meta[FORK_META_KEY] = json!(source);
        }
        meta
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
                    meta: Some(self.turn_meta(t, slug)),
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
    async fn copies(&self, role: &FlowRoleAssignment) -> bool {
        let slug = role.provider.as_deref().unwrap_or("claude");
        // Not Codex, which can fork too: it keys the prompt cache by thread, so
        // every copy pays for the shared conversation again. Measured, that
        // took twice the new tokens of agents that read the code themselves.
        self.runtime.resolve_runtime_provider(slug) == Some(RuntimeProvider::Claude)
    }

    async fn linked_capacity(&self) -> usize {
        self.manager.thread_max_linked_open().await
    }

    async fn describe(&self, role: &FlowRoleAssignment) -> (String, Option<String>) {
        let slug = role.provider.clone().unwrap_or_default();
        // A custom provider keeps the name the person gave it.
        let name = otto_core::agent_runtime::RuntimeProvider::parse(&slug)
            .map_or(slug.clone(), |p| {
                otto_agent_protocol::driver::provider_name(p).into()
            });
        let Some(model) = &role.model else {
            return (name, None);
        };
        let registry = self.manager.providers();
        let catalog = probe_provider_models_cached(&ModelProbe::for_registry(registry)).await;
        let label = (catalog.get(&slug).into_iter().flatten())
            .find(|option| &option.id == model)
            .map(|option| option.label.clone())
            .filter(|label| !label.trim().is_empty());
        (name, Some(label.unwrap_or_else(|| model.clone())))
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
            account_id: role.account().cloned(),
        })
    }

    async fn check_account(&self, owner: &Id, role: &FlowRoleAssignment) -> Result<()> {
        let Some(id) = role.account() else {
            return Ok(());
        };
        let provider = role
            .provider
            .as_deref()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| Error::Invalid("pick the provider along with its account".into()))?;
        self.manager.check_account(owner, provider, id).await
    }

    async fn lighter(&self, provider: &str) -> Option<String> {
        let registry = self.manager.providers();
        if registry.cli_family(provider) != "claude" {
            return None;
        }
        let catalog = probe_provider_models_cached(&ModelProbe::for_registry(registry)).await;
        (catalog.get(provider)?.iter())
            .find(|option| option.id == LIGHT_CLAUDE)
            .map(|option| option.id.clone())
    }

    fn sealed(&self, provider: &str) -> bool {
        self.manager.providers().cli_family(provider) == "claude"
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
        let slug = t
            .assignment
            .provider
            .as_deref()
            .unwrap_or("claude")
            .to_string();
        // Reuse a worker thread only while it still matches this turn and its
        // provider holds a conversation; a deleted, moved or
        // differently-confined thread cannot go on.
        let reuse = match &t.thread {
            Some(id) => self.runtime.get(id).await.ok().filter(|session| {
                of_run(session, &t)
                    && session.native_thread_id.is_some()
                    && session.meta_flag("read_only") == t.read_only
                    && session.meta_flag(OTTO_READS_META_KEY) == t.otto_tools
                    && session.meta_flag(FACT_COLLECTOR_META_KEY) == t.collects
                    && session.account_id() == t.assignment.account().map(String::as_str)
            }),
            None => None,
        };
        // Only what was said is copied; the rights are this turn's own.
        let copied = match &t.copy_of {
            Some(id) if reuse.is_none() => self.runtime.get(id).await.ok().filter(|session| {
                of_run(session, &t)
                    && session.provider_slug() == slug
                    && session.account_id() == t.assignment.account().map(String::as_str)
                    && session.native_thread_id.is_some()
            }),
            _ => None,
        };
        let shared = Prompt::split(&t.prompt, t.shared_len);
        let holds = reuse.as_ref().or(copied.as_ref()).map(|session| {
            let meta = session.meta.as_ref();
            meta.and_then(|m| m[SHARED_META_KEY].as_str())
                .unwrap_or_default()
                .to_string()
        });
        let (prompt, shared_len) = shared.for_conversation(holds.as_deref());
        let reuse = reuse.map(|session| session.id);
        let copied = copied.map(|session| session.id);
        // Not a fresh one in its place: `t.prompt` was written for an agent
        // that remembers. The engine starts one with all it has to know.
        if t.thread.is_some() && reuse.is_none() {
            return Ok(AgentOutput {
                error: Some("the thread of the earlier turn cannot go on with this one".into()),
                error_class: Some(StepErrorClass::Spawn.as_str().into()),
                ..AgentOutput::default()
            });
        }
        // A fresh thread gets the request's attachments with its brief; a
        // reused or copied one already has them.
        let (images, files) = if reuse.is_none() && copied.is_none() {
            attachments(&t.run).await
        } else {
            Default::default()
        };
        let t = FlowTurn {
            thread: reuse,
            copy_of: copied,
            ..t
        };
        if !t.git_dirs.is_empty() {
            self.manager.set_git_dirs(&t.cwd, t.git_dirs.clone());
        }
        let mut new_peer = if t.thread.is_some() || t.detached {
            None
        } else {
            let owner = self.clone();
            let next = t.clone();
            let slug = slug.clone();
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
            provider: slug.clone(),
            model: t.assignment.model.clone(),
            effort: t.assignment.effort.clone(),
            cwd: t.cwd.clone(),
            meta: self.turn_meta(&t, &slug),
            title: t.label,
            prompt,
            shared_len,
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
        // The limit a turn does not wait out, with its reset.
        let mut limit = None;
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
                        Some(StepEvent::NeedsYou(att)) if long_wait(&att, chrono::Utc::now()) => {
                            limit = Some(att.text);
                            turn_cancel.cancel();
                        }
                        Some(StepEvent::NeedsYou(att)) => {
                            let _ = progress.send(match (att.kind, att.thread_id, att.request_id) {
                                (AttentionKind::Approval, Some(thread), Some(request)) => {
                                    let elsewhere = att.via == Some(AttentionVia::Mcp);
                                    let asked = match elsewhere {
                                        true => None,
                                        false => self.runtime.asked(&thread, &request).await,
                                    };
                                    let asked = asked.unwrap_or_else(|| Asked { shown: att.text, ..Asked::default() });
                                    AgentProgress::Asks(Box::new(PermissionAsk { thread, request, asked, elsewhere }))
                                }
                                _ => AgentProgress::Waiting(att.text),
                            });
                        }
                        Some(StepEvent::Waiting(reason)) => { let _ = progress.send(AgentProgress::Activity(reason.text)); }
                        Some(StepEvent::Activity(activity)) => {
                            // The live line when the runtime has one, else the bare phase.
                            let _ = progress.send(match activity.live {
                                Some(line) => AgentProgress::Live(line),
                                None => AgentProgress::Activity(activity.phase),
                            });
                        }
                        Some(StepEvent::Working) => {
                            let _ = progress.send(AgentProgress::Activity("Working".into()));
                        }
                        Some(StepEvent::Resumed { request_id: Some(request), answer, by }) => {
                            let allowed = answer.map(|a| a.starts_with("approved"));
                            let _ = progress.send(AgentProgress::Answered { request, allowed, by });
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
        let mut outcome = outcome?;
        if let Some(text) = limit {
            outcome.error = Some(StepError::new(StepErrorClass::UsageLimit, text));
        }
        let mut error = outcome.error.filter(|_| native_question.is_none());
        // Its conversation is gone: only a fresh start helps, not a retry in it.
        if let Some(e) = error.as_mut().filter(|e| e.message == RESUME_FAILED) {
            e.class = StepErrorClass::Spawn;
        }
        Ok(AgentOutput {
            told: None,
            session_id: settled,
            model: outcome.model,
            usage: outcome.usage,
            reply: outcome.reply,
            person_turn: outcome.person_turn,
            error_class: error.as_ref().map(|e| e.class.as_str().to_string()),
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

    async fn open_work(&self, id: &Id) -> (Option<u32>, Option<OpenWork>) {
        self.runtime.open_work(id).await.unwrap_or_default()
    }

    async fn answer_permission(
        &self,
        id: &Id,
        request: &str,
        by: &str,
        denied: Option<&str>,
    ) -> Result<()> {
        self.runtime.note_resolver(id, request, by).await;
        match denied {
            Some(why) => self.runtime.decline(id, request, why).await,
            // This request only: never "for the session".
            None => {
                (self.runtime)
                    .respond(id, request, ApprovalDecision::Accept)
                    .await
            }
        }
    }

    async fn ran(&self, id: &Id) -> Vec<RanCommand> {
        let items = match self.runtime.replay(id, 0).await {
            Ok(RuntimeReplay::Snapshot { snapshot, .. }) => snapshot.turn_items,
            Ok(RuntimeReplay::Events { events, .. }) => {
                let mut items = std::collections::BTreeMap::new();
                for event in events {
                    if let RuntimeEventBody::TurnItemUpdated { turn_item } = event.body {
                        items.insert(turn_item.id.clone(), turn_item);
                    }
                }
                items.into_values().collect()
            }
            Err(error) => {
                tracing::warn!(%id, %error, "reading a Thread Flow worker's commands");
                return Vec::new();
            }
        };
        let ran = |item: TurnItem| {
            let (from, to) = (item.started_at?, item.completed_at?);
            let ok = item.status == TurnItemStatus::Completed && item.error.is_none();
            match item.kind {
                TurnItemKind::CommandExecution {
                    input,
                    output,
                    exit_code,
                } if ok && succeeded(exit_code, output.as_deref()) => Some(RanCommand {
                    command: input,
                    output,
                    from: from.into(),
                    to: to.into(),
                }),
                _ => None,
            }
        };
        items.into_iter().filter_map(ran).collect()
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
}

/// The run's request attachments as prompt parts (images, PDFs). A file
/// gone from disk is left out.
/// Whether `session` is a worker of `t`'s run, in the folder `t` works in.
fn of_run(session: &RuntimeSession, t: &FlowTurn) -> bool {
    session.workspace_id == t.run.workspace_id
        && session.created_by == t.run.created_by
        && session.cwd == t.cwd.to_string_lossy()
        && (session.meta.as_ref())
            .and_then(|meta| meta["run_id"].as_str())
            .is_some_and(|run| run == t.run.id)
}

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
/// Tested as a fact collector. The next lighter model named a wrong origin
/// commit and was slower on files.
const LIGHT_CLAUDE: &str = "claude-sonnet-5-6";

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
    use super::{Attention, AttentionKind, flagship_model, long_wait, succeeded};

    #[test]
    fn a_weekly_limit_pauses_the_run_and_a_five_hour_one_is_waited_out() {
        let now = chrono::Utc::now();
        let mut limit = Attention::new(AttentionKind::UsageLimit, "x", now);
        limit.resets_at = Some(now + chrono::Duration::hours(5));
        assert!(!long_wait(&limit, now));
        limit.resets_at = Some(now + chrono::Duration::days(5));
        assert!(long_wait(&limit, now));
        limit.kind = AttentionKind::Approval;
        assert!(!long_wait(&limit, now));
    }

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
