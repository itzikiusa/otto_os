//! [`AssistantCtx`] — everything the Assistant and the Personal Agents engine
//! need from the daemon. `otto-server` implements it for `ServerCtx`; this
//! crate never names the server.
//!
//! Two kinds of members:
//! * **handles** — the shared services the moved code used as `ctx.<field>`
//!   (pool, event bus, session manager, memory, MCP approvals, …);
//! * **hooks** — daemon-owned helpers that belong to other subsystems
//!   (session driving / retries, report delivery, run notices, transcript
//!   resolution). They are thin delegations in the server; every method takes
//!   `&self` so [`AssistantCtx`] is dyn-compatible and the engine compiles once
//!   inside `otto-assistant`.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use otto_core::agent_runtime::RuntimeSession;
use otto_core::cancel_signal::CancelSignal;
use otto_core::domain::Session;
use otto_core::event::Event;
use otto_core::{Error, Id, Result};
use otto_state::{DbPool, PersonalAgent, WorkspacesRepo};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::personal_agents_engine::RunPlan;

/// What [`AssistantCtx::reopen_thread`] / [`AssistantCtx::thread_notice`]
/// refuse with on a runtime that cannot do it yet.
pub const RUNTIME_UNSUPPORTED: &str = "the agent runtime does not support this yet";

/// Boxed `Send` future for the hook methods.
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One personal-agent run's visible session (a Threads thread on the
/// structured runtime, or a terminal session for the other providers — see
/// `personal_agent_threads::run_agent_session`).
pub struct AgentSessionRun<'a> {
    pub agent: &'a PersonalAgent,
    pub run_id: &'a str,
    /// The owning user the session opens under.
    pub owner: &'a str,
    pub cwd: &'a str,
    /// The fully wrapped prompt (user context + read-only preamble applied).
    pub prompt: &'a str,
    pub plan: &'a RunPlan,
    pub cancel: &'a CancelSignal,
}

/// What the attempt loop produced.
pub struct AgentSessionOutcome {
    /// The report file's contents (`None` when no attempt produced one).
    pub report: Option<String>,
    /// The last session the loop opened.
    pub session_id: Option<String>,
    /// Attempts made (≥ 1 once the loop ran).
    pub attempts: i64,
    /// `Some(reason)` when the loop errored (`FailReason::as_str`, or
    /// `"unknown"`).
    pub failure: Option<String>,
}

/// A notification-center notice for an unattended run's failure streak
/// (`run_notices::RunNotice`, severity Error).
pub struct RunFailureNotice {
    pub key: String,
    pub title: String,
    pub body: String,
    pub route: String,
    pub workspace_id: Option<String>,
    pub user_id: Option<String>,
}

/// Server-side context required by the Assistant + Personal Agents engines.
pub trait AssistantCtx: Send + Sync + 'static {
    /// Clone this context into a type-erased `'static` handle (for spawned tasks).
    fn clone_arc(&self) -> Arc<dyn AssistantCtx>;

    // ---- handles -----------------------------------------------------------
    fn pool(&self) -> &DbPool;
    fn events(&self) -> &broadcast::Sender<Event>;
    /// Daemon data dir (`~/Library/Application Support/Otto`).
    fn data_dir(&self) -> &Path;
    fn manager(&self) -> &Arc<otto_sessions::SessionManager>;
    fn workspaces(&self) -> &WorkspacesRepo;
    fn mcp(&self) -> &Arc<otto_mcp::McpService>;
    fn orchestrator(&self) -> &Arc<otto_orchestrator::Orchestrator>;
    fn context_library(&self) -> &otto_context::Library;
    fn memory(&self) -> &Arc<otto_memory::MemoryService>;
    fn roles(&self) -> &Arc<dyn otto_core::auth::RoleChecker>;
    /// The structured agent runtime (Threads): personal-agent runs and chats
    /// on a runtime provider are threads.
    fn agent_runtime(&self) -> &otto_agent_protocol::AgentRuntime;
    /// Reopen a CLOSED structured-runtime thread in place: its history stays
    /// and the next prompt resumes the provider's own session
    /// (`AgentRuntime::reopen`). An agent's chat is permanent — a closed one
    /// is reopened, never silently replaced. The default (a runtime without
    /// reopen) refuses with [`RUNTIME_UNSUPPORTED`]; the chat then falls back
    /// to a fresh thread.
    fn reopen_thread<'a>(&'a self, id: &'a Id) -> BoxFut<'a, Result<RuntimeSession>> {
        let _ = id;
        Box::pin(async { Err(Error::Conflict(RUNTIME_UNSUPPORTED.into())) })
    }
    /// Append a turn-less system notice to a thread's conversation
    /// (`AgentRuntime::notice`, a `system_notice` item): how a run's result
    /// or a delegation's outcome shows up in the agent's chat WITHOUT costing
    /// an agent turn. The default refuses with [`RUNTIME_UNSUPPORTED`]; the
    /// feed then falls back to a framed follow-up turn where one is wanted.
    fn thread_notice<'a>(&'a self, id: &'a Id, message: &'a str) -> BoxFut<'a, Result<()>> {
        let _ = (id, message);
        Box::pin(async { Err(Error::Conflict(RUNTIME_UNSUPPORTED.into())) })
    }
    /// Persist a notification-center notice and push it live
    /// (`ServerCtx::notifications().create`).
    fn create_notice(&self, notice: otto_state::NewNotice) -> BoxFut<'_, Result<()>>;

    // ---- session hooks -----------------------------------------------------
    /// Paste `prompt` into a live agent TUI and press Enter, verifying the
    /// submit (`otto_sessions::submit::submit_prompt`). `false` = not delivered.
    fn submit_prompt<'a>(&'a self, sid: &'a Id, prompt: &'a str) -> BoxFut<'a, bool>;

    /// The transcript file behind `session` (`routes::transcript`), or `None`
    /// when it is unavailable.
    fn session_transcript<'a>(
        &'a self,
        session: &'a Session,
    ) -> BoxFut<'a, Option<(otto_transcript::Provider, PathBuf)>>;

    // ---- report delivery + notices ----------------------------------------
    /// Deliver a report to `destination` (`report_delivery::deliver_destination`).
    #[allow(clippy::too_many_arguments)]
    fn deliver_destination<'a>(
        &'a self,
        workspace_id: &'a str,
        owner: Option<&'a str>,
        name: &'a str,
        destination: &'a Value,
        summary: &'a str,
        report: &'a str,
    ) -> BoxFut<'a, (bool, Option<String>)>;

    /// Post a failure notice once per streak (`run_notices::notify_failure`).
    fn notify_run_failure(&self, notice: RunFailureNotice) -> BoxFut<'_, ()>;
    /// `run_notices::streak_key`.
    fn run_streak_key(&self, kind: &str, id: &str) -> String;
    /// `run_notices::clear_streak`.
    fn clear_run_streak(&self, key: &str);
    /// `report_delivery::extract_summary`.
    fn extract_summary(&self, report: &str) -> String;
    /// `report_delivery::report_hash`.
    fn report_hash(&self, report: &str) -> String;
    /// `report_delivery::report_hash_matches` (a stored hash may be legacy).
    fn report_hash_matches(&self, stored: &str, report: &str) -> bool;
    /// `report_delivery::augment_report_prompt`: append the "write your
    /// report to FILE" contract.
    fn augment_report_prompt(&self, base: &str, out_path: &str) -> String;
    /// `report_delivery::write_report`.
    fn write_report<'a>(&'a self, abs: &'a Path, report: &'a str) -> BoxFut<'a, Result<()>>;
}

impl AssistantCtx for Arc<dyn AssistantCtx> {
    fn clone_arc(&self) -> Arc<dyn AssistantCtx> {
        Arc::clone(self)
    }
    fn pool(&self) -> &DbPool {
        self.as_ref().pool()
    }
    fn events(&self) -> &broadcast::Sender<Event> {
        self.as_ref().events()
    }
    fn data_dir(&self) -> &Path {
        self.as_ref().data_dir()
    }
    fn manager(&self) -> &Arc<otto_sessions::SessionManager> {
        self.as_ref().manager()
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        self.as_ref().workspaces()
    }
    fn mcp(&self) -> &Arc<otto_mcp::McpService> {
        self.as_ref().mcp()
    }
    fn orchestrator(&self) -> &Arc<otto_orchestrator::Orchestrator> {
        self.as_ref().orchestrator()
    }
    fn context_library(&self) -> &otto_context::Library {
        self.as_ref().context_library()
    }
    fn memory(&self) -> &Arc<otto_memory::MemoryService> {
        self.as_ref().memory()
    }
    fn roles(&self) -> &Arc<dyn otto_core::auth::RoleChecker> {
        self.as_ref().roles()
    }
    fn agent_runtime(&self) -> &otto_agent_protocol::AgentRuntime {
        self.as_ref().agent_runtime()
    }
    fn reopen_thread<'a>(&'a self, id: &'a Id) -> BoxFut<'a, Result<RuntimeSession>> {
        self.as_ref().reopen_thread(id)
    }
    fn thread_notice<'a>(&'a self, id: &'a Id, message: &'a str) -> BoxFut<'a, Result<()>> {
        self.as_ref().thread_notice(id, message)
    }
    fn create_notice(&self, notice: otto_state::NewNotice) -> BoxFut<'_, Result<()>> {
        self.as_ref().create_notice(notice)
    }
    fn submit_prompt<'a>(&'a self, sid: &'a Id, prompt: &'a str) -> BoxFut<'a, bool> {
        self.as_ref().submit_prompt(sid, prompt)
    }
    fn session_transcript<'a>(
        &'a self,
        session: &'a Session,
    ) -> BoxFut<'a, Option<(otto_transcript::Provider, PathBuf)>> {
        self.as_ref().session_transcript(session)
    }
    fn deliver_destination<'a>(
        &'a self,
        workspace_id: &'a str,
        owner: Option<&'a str>,
        name: &'a str,
        destination: &'a Value,
        summary: &'a str,
        report: &'a str,
    ) -> BoxFut<'a, (bool, Option<String>)> {
        self.as_ref()
            .deliver_destination(workspace_id, owner, name, destination, summary, report)
    }
    fn notify_run_failure(&self, notice: RunFailureNotice) -> BoxFut<'_, ()> {
        self.as_ref().notify_run_failure(notice)
    }
    fn run_streak_key(&self, kind: &str, id: &str) -> String {
        self.as_ref().run_streak_key(kind, id)
    }
    fn clear_run_streak(&self, key: &str) {
        self.as_ref().clear_run_streak(key)
    }
    fn extract_summary(&self, report: &str) -> String {
        self.as_ref().extract_summary(report)
    }
    fn report_hash(&self, report: &str) -> String {
        self.as_ref().report_hash(report)
    }
    fn report_hash_matches(&self, stored: &str, report: &str) -> bool {
        self.as_ref().report_hash_matches(stored, report)
    }
    fn augment_report_prompt(&self, base: &str, out_path: &str) -> String {
        self.as_ref().augment_report_prompt(base, out_path)
    }
    fn write_report<'a>(&'a self, abs: &'a Path, report: &'a str) -> BoxFut<'a, Result<()>> {
        self.as_ref().write_report(abs, report)
    }
}
