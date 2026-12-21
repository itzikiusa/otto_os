//! [`AutomationCtx`] — everything the scheduled-task and goal-loop engines need
//! from the daemon, and nothing more.
//!
//! The engines used to take otto-server's god-struct `ServerCtx`; they now take
//! `&dyn AutomationCtx` (type-erased so the engines compile once inside this
//! crate instead of monomorphizing inside otto-server), which otto-server
//! implements for `ServerCtx` as thin glue (`otto_server::automation_ctx`). Two
//! kinds of members:
//!
//! - **narrow handles** — the pool, event bus, session manager and the repos the
//!   engines read/write directly;
//! - **server services** — things still owned by otto-server (the shared
//!   agent-run runner, managed role turns, proof packs, skill composition, the
//!   workflow engine, run notices, provider resolution), exposed as methods so
//!   this crate never depends on otto-server.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use otto_core::domain::Workspace;
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_core::workflows::{NodeRunState, RunScope, Workflow};
use otto_core::{Id, Result};
use otto_sessions::SessionManager;
use otto_state::{DbPool, ScheduledTasksRepo, WorkspacesRepo};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::agent::{RunOutcome, WatchStatus};

/// Boxed `Send` future returned by async [`AutomationCtx`] methods.
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Type-erased attempt callback for [`AutomationCtx::run_with_recovery`].
pub type AttemptFn<'a> = Box<dyn FnMut(u32) -> BoxFut<'a, RunOutcome> + Send + 'a>;

/// Type-erased status callback for [`AutomationCtx::watch_for_result`].
pub type WatchStatusFn<'a> = Box<dyn FnMut(WatchStatus) -> BoxFut<'a, ()> + Send + 'a>;

/// Erase a `Send` future into [`BoxFut`].
#[inline]
pub fn box_fut<'a, T>(fut: impl Future<Output = T> + Send + 'a) -> BoxFut<'a, T> {
    Box::pin(fut)
}

/// The daemon surface the automation engines run against. Cheap to clone via
/// [`Self::clone_arc`] (the engines clone it into spawned controllers / run
/// tasks).
pub trait AutomationCtx: Send + Sync + 'static {
    /// Clone this context behind an `Arc<dyn AutomationCtx>` for spawned tasks.
    fn clone_arc(&self) -> Arc<dyn AutomationCtx>;

    // ---- narrow handles ---------------------------------------------------

    fn pool(&self) -> &DbPool;
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    fn events(&self) -> &broadcast::Sender<Event>;
    /// The daemon data dir (`<data_dir>/scheduled`, `<data_dir>/goal-loops`).
    fn data_dir(&self) -> &Path;
    fn manager(&self) -> &Arc<SessionManager>;
    fn workspaces(&self) -> &WorkspacesRepo;
    /// The headless runner (owner-less scheduled tasks).
    fn orchestrator(&self) -> &Arc<otto_orchestrator::Orchestrator>;
    fn scheduled_tasks(&self) -> &ScheduledTasksRepo;
    /// Check immediately before each new scheduled agent attempt.
    fn admit_unattended(&self) -> BoxFut<'_, Result<()>>;
    fn admit_scheduled<'a>(
        &'a self,
        workspace_id: &'a str,
        provider: &'a str,
    ) -> BoxFut<'a, Result<()>>;
    fn security_scan_tick(&self) -> BoxFut<'_, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    // ---- provider resolution ----------------------------------------------

    /// The provider for a workspace-scoped run: `requested`, else the
    /// workspace / daemon default.
    fn resolve_provider<'a>(
        &'a self,
        ws: Option<&'a Workspace>,
        requested: Option<&'a str>,
    ) -> BoxFut<'a, Result<String>>;

    /// [`Self::resolve_provider`] by workspace id.
    fn resolve_provider_for_ws<'a>(
        &'a self,
        ws_id: &'a Id,
        requested: Option<&'a str>,
    ) -> BoxFut<'a, Result<String>>;

    // ---- the shared agent-run runner --------------------------------------

    /// Run `attempt` up to `max_attempts` times with auto-recovery (kill the
    /// failed session, back off `backoff[min(i, last)]`); `cancel` short-circuits
    /// with `Stopped`. Returns the first success, or the last failure.
    fn run_with_recovery<'a>(
        &'a self,
        max_attempts: u32,
        backoff: &'a [Duration],
        cancel: Option<&'a Arc<AtomicBool>>,
        attempt: AttemptFn<'a>,
    ) -> BoxFut<'a, RunOutcome>;

    /// Watch a freshly-spawned, already-prompted session for its result (the
    /// out-file, or for claude an accepted transcript turn); classifies exit /
    /// stuck / timeout. `on_status` fires on each Waiting/Resumed transition.
    #[allow(clippy::too_many_arguments)]
    fn watch_for_result<'a>(
        &'a self,
        sid: &'a Id,
        provider: &'a str,
        provider_session_id: Option<&'a str>,
        cwd: &'a str,
        out_path: &'a Path,
        timeout: Duration,
        waiting_idle: Duration,
        stuck_idle: Duration,
        transcript_ok: Option<fn(&str) -> bool>,
        result_ok: Option<fn(&str) -> bool>,
        on_status: WatchStatusFn<'a>,
    ) -> BoxFut<'a, RunOutcome>;

    // ---- other server services --------------------------------------------

    /// Compose a skill (resolved from the context library, inlined) with a
    /// wrapped task prompt.
    fn compose_skill_prompt(&self, skill: &str, wrapped: &str) -> String;

    /// Hand a workflow run (already admitted via
    /// `WorkflowsRepo::admit_run_if_idle`) to the workflow engine.
    #[allow(clippy::too_many_arguments)]
    fn spawn_workflow_run(
        &self,
        ws: Workspace,
        workflow: Workflow,
        run_id: Id,
        input: Value,
        scope: RunScope,
        prior_nodes: Option<Vec<NodeRunState>>,
    );

    /// Notification-center streak for an unattended entity (`kind`, `id`):
    /// `failure = Some((title, body))` posts once per failure streak (clicking
    /// opens `route`); `None` ends the streak.
    #[allow(clippy::too_many_arguments)]
    fn run_notice<'a>(
        &'a self,
        kind: &'a str,
        id: &'a str,
        failure: Option<(String, String)>,
        route: String,
        workspace_id: Option<String>,
        user_id: Option<String>,
    ) -> BoxFut<'a, ()>;
}
