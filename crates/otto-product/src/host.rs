//! What the product runners (`run`, `watcher`) need from the host daemon.
//!
//! [`ProductRunHost`] extends the router's [`ProductCtx`] with the handful of
//! daemon handles the background engines use: the event bus, the workspaces
//! repo, the per-agent Stop registry, and the one PTY primitive — running a
//! provider as a real, openable session with bounded auto-recovery. The PTY
//! mechanics stay in `otto-server` (beside its shared `agent_run` /
//! `review_session` infra); this crate owns the prompts, fan-out, persistence
//! and summarizers built on top of them.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use otto_core::auth::BoxFuture;
use otto_core::domain::{User, Workspace};
use otto_core::event::Event;
use otto_core::{Id, Result};
use otto_improve::ImprovementEngine;
use otto_state::{
    CanvasRepo, DbPool, DiscoveryChatRepo, ProductAttachmentRepo, ProductMockupRepo,
    ProductRefinementRepo, WorkspacesRepo,
};
use tokio::sync::broadcast;

use crate::http::ProductCtx;
use crate::run::{CancelRegistry, LensRunResult, SessionAppearance};

/// Host-application context required by the product runners.
pub trait ProductRunHost: ProductCtx {
    /// The daemon's event bus (`ProductChanged`, `Notice`, `PlanRun`, …).
    fn events(&self) -> &broadcast::Sender<Event>;
    /// Workspaces repo — the startup reaper re-resolves an orphan's workspace.
    fn workspaces(&self) -> &WorkspacesRepo;
    /// Analysis-agent id → cancel flag; a manual Stop trips it via
    /// [`crate::run::signal_cancel`].
    fn agent_cancels(&self) -> &CancelRegistry;
    /// The skill library (lens / writer / tests / plan skill bodies).
    fn context_library(&self) -> &otto_context::Library;

    /// Run `provider` as a live agent session in `cwd` with automatic recovery
    /// (fresh session per attempt, up to [`crate::run::MAX_AGENT_ATTEMPTS`]):
    /// inject `prompt` (which must already tell the agent to write its JSON to
    /// `out_path`) and wait for the result, a timeout, an exit or a stall.
    ///
    /// When `agent_id` is `Some`, the session id is persisted to that analysis
    /// agent row as soon as the session exists, its waiting↔running transitions
    /// are mirrored onto the row, and a cancel flag is registered in
    /// [`Self::agent_cancels`] so a manual Stop ends the run as `stopped`
    /// without another retry. `on_session` (plan flow) sees each new session id
    /// the moment it exists. `model` / `work` go into the session's meta
    /// (`--model` injection, usage attribution).
    #[allow(clippy::too_many_arguments)]
    fn run_agent_with_recovery<'a>(
        &'a self,
        ws: &'a Workspace,
        user_id: &'a Id,
        provider: &'a str,
        model: Option<&'a str>,
        work: Option<serde_json::Value>,
        cwd: &'a str,
        prompt: &'a str,
        out_path: &'a Path,
        timeout: Duration,
        agent_id: Option<&'a Id>,
        appearance: &'a SessionAppearance,
        on_session: Option<&'a (dyn Fn(&Id) + Send + Sync)>,
    ) -> BoxFuture<'a, LensRunResult>;
}

/// Point-of-action budget gate result (the host's usage budgets): `blocked`
/// with an optional human reason.
#[derive(Debug, Clone, Default)]
pub struct BudgetGate {
    pub blocked: bool,
    pub reason: Option<String>,
}

/// Host-application context required by the story studio handlers — the
/// discovery chat, refinement threads, media/annotations and the
/// analysis/rewrite/test/plan launchers (`analysis`, `chat`, `refine`, `media`).
pub trait ProductStudioHost: ProductRunHost {
    /// The daemon data dir (attachment files, scratch working dirs).
    fn data_dir(&self) -> &Path;
    fn attachments(&self) -> &ProductAttachmentRepo;
    fn discovery_chat_repo(&self) -> &DiscoveryChatRepo;
    fn refinement_repo(&self) -> &ProductRefinementRepo;
    fn mockup_repo(&self) -> &ProductMockupRepo;
    fn canvas_repo(&self) -> &CanvasRepo;
    /// The daemon DB pool (global settings: the default provider).
    fn pool(&self) -> &DbPool;
    /// Skill self-improvement (test-case approval feeds it).
    fn improve_engine(&self) -> &Arc<ImprovementEngine>;
    /// Kill a live session (manual Stop of an analysis agent).
    fn kill_session<'a>(&'a self, sid: &'a Id) -> BoxFuture<'a, Result<()>>;

    /// Resolve the provider for a turn: the explicit request, else the
    /// workspace default, else the global default.
    fn resolve_provider<'a>(
        &'a self,
        ws: Option<&'a Workspace>,
        requested: Option<&'a str>,
    ) -> BoxFuture<'a, Result<String>>;

    /// The no-output idle trip for interactive chat turns.
    fn session_stuck_idle(&self) -> Duration;

    /// Run one agent turn as a real, resumable session: resume `existing` or
    /// create a session titled `title` in `cwd` on `provider` (with `meta`),
    /// send `prompt`, and return `(reply_text, session_id)`. Persist the id so
    /// the next turn resumes the SAME session.
    #[allow(clippy::too_many_arguments)]
    fn run_session_turn<'a>(
        &'a self,
        ws: &'a Workspace,
        user: &'a User,
        existing: Option<&'a Id>,
        title: &'a str,
        cwd: &'a str,
        provider: &'a str,
        meta: serde_json::Value,
        prompt: &'a str,
        stuck_after: Duration,
        cancel: otto_core::cancel_signal::CancelSignal,
    ) -> BoxFuture<'a, Result<(String, Id)>>;

    /// The point-of-action usage-budget gate (`provider` empty = any) an
    /// analysis/rewrite/test/plan run must pass.
    fn usage_budget<'a>(
        &'a self,
        workspace_id: &'a str,
        provider: &'a str,
    ) -> BoxFuture<'a, BudgetGate>;
}

impl ProductCtx for Arc<dyn ProductRunHost> {
    fn product(&self) -> &Arc<crate::ProductService> {
        (**self).product()
    }
    fn product_repo(&self) -> &otto_state::ProductRepo {
        (**self).product_repo()
    }
    fn roles(&self) -> &Arc<dyn otto_core::auth::RoleChecker> {
        (**self).roles()
    }
    fn attachments_root(&self) -> Option<std::path::PathBuf> {
        (**self).attachments_root()
    }
    fn mockup_scratch_root(&self) -> Option<std::path::PathBuf> {
        (**self).mockup_scratch_root()
    }
    fn attachment_repo(&self) -> Option<&ProductAttachmentRepo> {
        (**self).attachment_repo()
    }
    fn workspace_root<'a>(
        &'a self,
        ws: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        (**self).workspace_root(ws)
    }
    fn stop_story_agents<'a>(
        &'a self,
        story_id: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        (**self).stop_story_agents(story_id)
    }
}

impl ProductRunHost for Arc<dyn ProductRunHost> {
    fn events(&self) -> &broadcast::Sender<Event> {
        (**self).events()
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        (**self).workspaces()
    }
    fn agent_cancels(&self) -> &CancelRegistry {
        (**self).agent_cancels()
    }
    fn context_library(&self) -> &otto_context::Library {
        (**self).context_library()
    }
    fn run_agent_with_recovery<'a>(
        &'a self,
        ws: &'a Workspace,
        user_id: &'a Id,
        provider: &'a str,
        model: Option<&'a str>,
        work: Option<serde_json::Value>,
        cwd: &'a str,
        prompt: &'a str,
        out_path: &'a Path,
        timeout: Duration,
        agent_id: Option<&'a Id>,
        appearance: &'a SessionAppearance,
        on_session: Option<&'a (dyn Fn(&Id) + Send + Sync)>,
    ) -> BoxFuture<'a, LensRunResult> {
        (**self).run_agent_with_recovery(
            ws, user_id, provider, model, work, cwd, prompt, out_path, timeout, agent_id,
            appearance, on_session,
        )
    }
}

impl ProductCtx for Arc<dyn ProductStudioHost> {
    fn product(&self) -> &Arc<crate::ProductService> {
        (**self).product()
    }
    fn product_repo(&self) -> &otto_state::ProductRepo {
        (**self).product_repo()
    }
    fn roles(&self) -> &Arc<dyn otto_core::auth::RoleChecker> {
        (**self).roles()
    }
    fn attachments_root(&self) -> Option<std::path::PathBuf> {
        (**self).attachments_root()
    }
    fn mockup_scratch_root(&self) -> Option<std::path::PathBuf> {
        (**self).mockup_scratch_root()
    }
    fn attachment_repo(&self) -> Option<&ProductAttachmentRepo> {
        (**self).attachment_repo()
    }
    fn workspace_root<'a>(
        &'a self,
        ws: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        (**self).workspace_root(ws)
    }
    fn stop_story_agents<'a>(
        &'a self,
        story_id: &'a Id,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        (**self).stop_story_agents(story_id)
    }
}

impl ProductRunHost for Arc<dyn ProductStudioHost> {
    fn events(&self) -> &broadcast::Sender<Event> {
        (**self).events()
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        (**self).workspaces()
    }
    fn agent_cancels(&self) -> &CancelRegistry {
        (**self).agent_cancels()
    }
    fn context_library(&self) -> &otto_context::Library {
        (**self).context_library()
    }
    fn run_agent_with_recovery<'a>(
        &'a self,
        ws: &'a Workspace,
        user_id: &'a Id,
        provider: &'a str,
        model: Option<&'a str>,
        work: Option<serde_json::Value>,
        cwd: &'a str,
        prompt: &'a str,
        out_path: &'a Path,
        timeout: Duration,
        agent_id: Option<&'a Id>,
        appearance: &'a SessionAppearance,
        on_session: Option<&'a (dyn Fn(&Id) + Send + Sync)>,
    ) -> BoxFuture<'a, LensRunResult> {
        (**self).run_agent_with_recovery(
            ws, user_id, provider, model, work, cwd, prompt, out_path, timeout, agent_id,
            appearance, on_session,
        )
    }
}

impl ProductStudioHost for Arc<dyn ProductStudioHost> {
    fn data_dir(&self) -> &Path {
        (**self).data_dir()
    }
    fn attachments(&self) -> &ProductAttachmentRepo {
        (**self).attachments()
    }
    fn discovery_chat_repo(&self) -> &DiscoveryChatRepo {
        (**self).discovery_chat_repo()
    }
    fn refinement_repo(&self) -> &ProductRefinementRepo {
        (**self).refinement_repo()
    }
    fn mockup_repo(&self) -> &ProductMockupRepo {
        (**self).mockup_repo()
    }
    fn canvas_repo(&self) -> &CanvasRepo {
        (**self).canvas_repo()
    }
    fn pool(&self) -> &DbPool {
        (**self).pool()
    }
    fn improve_engine(&self) -> &Arc<ImprovementEngine> {
        (**self).improve_engine()
    }
    fn kill_session<'a>(&'a self, sid: &'a Id) -> BoxFuture<'a, Result<()>> {
        (**self).kill_session(sid)
    }
    fn resolve_provider<'a>(
        &'a self,
        ws: Option<&'a Workspace>,
        requested: Option<&'a str>,
    ) -> BoxFuture<'a, Result<String>> {
        (**self).resolve_provider(ws, requested)
    }
    fn session_stuck_idle(&self) -> Duration {
        (**self).session_stuck_idle()
    }
    fn run_session_turn<'a>(
        &'a self,
        ws: &'a Workspace,
        user: &'a User,
        existing: Option<&'a Id>,
        title: &'a str,
        cwd: &'a str,
        provider: &'a str,
        meta: serde_json::Value,
        prompt: &'a str,
        stuck_after: Duration,
        cancel: otto_core::cancel_signal::CancelSignal,
    ) -> BoxFuture<'a, Result<(String, Id)>> {
        (**self).run_session_turn(
            ws,
            user,
            existing,
            title,
            cwd,
            provider,
            meta,
            prompt,
            stuck_after,
            cancel,
        )
    }
    fn usage_budget<'a>(
        &'a self,
        workspace_id: &'a str,
        provider: &'a str,
    ) -> BoxFuture<'a, BudgetGate> {
        (**self).usage_budget(workspace_id, provider)
    }
}
