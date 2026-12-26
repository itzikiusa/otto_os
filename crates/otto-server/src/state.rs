//! Shared server context (axum state).

use std::sync::Arc;

use otto_connections::{ConnectionsService, Spawner};
use otto_core::auth::{RoleChecker, TokenAuthenticator};
use otto_core::domain::{AgentTask, Notice, TrailEvent};
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_dbviewer::DbViewerService;
use otto_improve::ImprovementEngine;
use otto_orchestrator::Orchestrator;
use otto_sessions::SessionManager;
use otto_state::DbPool;
use otto_state::{
    ActivityRepo, AuditRepo, GitStore, IntegrationsRepo, IssuesRepo, NewAuditEntry, NewNotice,
    NewTask, NewTrail, NotificationsRepo, ReviewFindingsRepo, ReviewsRepo, SkillEvalsRepo,
    SkillReviewsRepo, WorkspacesRepo,
};
use tokio::sync::broadcast;

/// Composition-root context cloned into every handler. Implements the ctx
/// traits of the sessions/connections/git routers (see `modules.rs`).
///
/// Boxed in an `Arc` so cloning `ServerCtx` (e.g. `State<ServerCtx>` in every
/// route handler and async state machine) is a single refcount increment
/// instead of cloning 70 fields + generating 70-field drop/unwind glue across
/// every async fn in the crate.
#[derive(Clone)]
pub struct ServerCtx(Arc<ServerCtxInner>);

impl ServerCtx {
    pub(crate) fn new(inner: ServerCtxInner) -> Self {
        Self(Arc::new(inner))
    }
}

impl std::ops::Deref for ServerCtx {
    type Target = ServerCtxInner;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ServerCtx {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

/// Inner storage behind [`ServerCtx`].
#[derive(Clone)]
pub struct ServerCtxInner {
    pub pool: DbPool,
    pub secrets: Arc<dyn SecretStore>,
    /// Where outbound workflow chat goes; a test sets a recording adapter's.
    pub outbound: Arc<dyn otto_channels::improve_notify::OutboundAdapterFactory>,
    pub events: broadcast::Sender<Event>,
    pub authenticator: Arc<dyn TokenAuthenticator>,
    pub roles: Arc<dyn RoleChecker>,
    /// Shared short-TTL auth-lookup cache (login/api tokens only; share +
    /// impersonation tokens are never cached). Wired into `authenticator`; the
    /// grants route uses it as a `GrantsInvalidator` to flush on `set_grants`.
    pub auth_cache: otto_rbac::AuthCache,
    /// Daemon version reported by `/meta` (the ottod CARGO_PKG_VERSION).
    pub version: String,
    /// Loopback base URL of this daemon, e.g. `http://127.0.0.1:7700`. Used by the
    /// outward MCP-server executor to self-call governed capability endpoints with
    /// a short-lived ephemeral token (so each tool reuses its endpoint's RBAC).
    pub base_url: String,
    /// The daemon data directory (library, swarm worktrees/scratch, …).
    pub data_dir: std::path::PathBuf,
    /// Runtime custom-plugin supervisor (spawns/proxies sidecar processes).
    pub plugins: Arc<crate::plugins::PluginManager>,
    // -- module handles (wired by ottod at boot) ---------------------------
    pub manager: Arc<SessionManager>,
    /// Capability-isolated, ephemeral session rooms (never persisted to AuthRepo).
    pub rooms: Arc<crate::rooms::RoomRegistry>,
    pub workspaces: WorkspacesRepo,
    pub connections: Arc<ConnectionsService>,
    /// Native data-access layer for the DB Explorer (browse/query/schema).
    pub db_explorer: Arc<DbViewerService>,
    /// In-memory registry of live DB Assistant sessions (`assist_id → entry`).
    /// Ephemeral by design — discarded on close/restart; backs `db_assist.rs`.
    pub db_assist: crate::db_assist::DbAssistRegistry,
    /// Bounded immutable transcript folds; each daemon/test context owns its cache.
    pub transcript_cache: crate::transcript_cache::TranscriptCache,
    /// Message Brokers (Kafka) viewer engine — cluster CRUD + rdkafka client pool.
    pub brokers: Arc<otto_brokers::BrokersService>,
    /// MCP Control Plane engine — outbound MCP client + governance pipeline
    /// (registry/health/discovery/policy/approval/audit). See `otto-mcp`.
    pub mcp: Arc<otto_mcp::McpService>,
    pub spawner: Arc<dyn Spawner>,
    pub git_store: GitStore,
    pub issues_store: IssuesRepo,
    pub integrations_store: IntegrationsRepo,
    /// Webhook-channel bridge: turns an inbound `POST /webhooks/{ws}` into an
    /// agent session (reuses the channel `Bridge`). Its own instance, separate
    /// from the live Slack/Telegram supervisor. `None` until a root user exists
    /// (onboarding); the inbound handler then returns 503.
    pub channel_bridge: Option<Arc<otto_channels::Bridge>>,
    /// Run ids asked (via a chat `skip` command) to skip their CURRENTLY-running
    /// step. Consume-once: the engine's per-node poll removes the id, aborts the
    /// in-flight node, marks it Skipped, and continues to the next node. Distinct
    /// from cancellation (which stops the whole run).
    pub wf_skip_current: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    pub reviews_store: ReviewsRepo,
    /// Per-review cancellation flags for in-flight PR/local reviews (the Cancel
    /// button). A running review threads its flag into the agent recovery loop;
    /// cancel sets it, kills the live agent sessions and marks the run cancelled.
    pub review_cancels: otto_core::cancel::CancelRegistry,
    /// Per-AGENT cancellation flags for in-flight review agents, keyed
    /// "{review_id}:{index}" (the per-agent Stop button). Each reviewer's
    /// recovery loop watches its own flag; whole-review cancel trips them all.
    pub review_agent_cancels: otto_core::cancel::CancelRegistry,
    /// Persistent review finding identity + lifecycle (A1 verified-review loop).
    pub findings_store: ReviewFindingsRepo,
    /// Audit trail for the findings workflow (one row per triage action).
    pub finding_events_store: otto_state::FindingEventsRepo,
    /// Repo rules generalized from findings (fed into the Context Engine).
    pub repo_rules_store: otto_state::RepoRulesRepo,
    /// Persisted Proof Pack snapshots (review evidence bundles).
    pub proof_packs_store: otto_state::ReviewProofPacksRepo,
    pub skill_evals_store: SkillEvalsRepo,
    /// Eval-lab: per-repo golden tasks + regression cases.
    pub golden_tasks_store: otto_state::GoldenTasksRepo,
    /// Eval-lab: provider × skill × prompt matrices.
    pub eval_matrices_store: otto_state::EvalMatricesRepo,
    /// Per-run cancellation flags for in-flight skill evaluations.
    pub skill_eval_cancels: otto_core::cancel::CancelRegistry,
    /// Skills Lab: multi-agent skill reviews + their cancellation flags.
    pub skill_reviews_store: SkillReviewsRepo,
    pub skill_review_cancels: otto_core::cancel::CancelRegistry,
    pub orchestrator: Arc<Orchestrator>,
    pub improve_engine: Arc<ImprovementEngine>,
    pub context_library: otto_context::Library,
    /// Embedded ClickHouse usage + metrics store (no-op when unavailable).
    pub usage: Arc<otto_usage::UsageEngine>,
    /// Opt-in local application telemetry; absent in minimal test contexts.
    pub telemetry: Option<Arc<otto_telemetry::TelemetryService>>,
    pub product: std::sync::Arc<otto_product::ProductService>,
    pub product_repo: otto_state::ProductRepo,
    /// Story attachments (files/images) repo — backs `otto_product::media`.
    pub attachment_repo: otto_state::ProductAttachmentRepo,
    /// Refinement-thread repo — conversational agent refinement threads per story.
    pub refinement_repo: otto_state::ProductRefinementRepo,
    /// Mockup pinned-annotation repo.
    pub mockup_repo: otto_state::ProductMockupRepo,
    /// Discovery-chat repo — lightweight conversational discovery threads per story.
    pub discovery_chat_repo: otto_state::DiscoveryChatRepo,
    /// Canvas Studio scene repo — visual JSON-node scenes (workspace-scoped).
    pub canvas_repo: otto_state::CanvasRepo,
    /// Per-run cancellation flags for in-flight product analysis agents (manual
    /// Stop). Mirrors `skill_eval_cancels`.
    pub product_agent_cancels: otto_core::cancel::CancelRegistry,
    /// Design arena: in-memory Blender render jobs (`design_blender.rs`). Not
    /// persisted — poll-only, like `vault_docs_runs`.
    pub design_jobs: crate::design_blender::JobRegistry,
    /// Native 3D asset generation providers/jobs + built-in/extensible TTS (`otto-media`).
    pub media: Arc<otto_media::MediaService>,
    /// Memory layer — workspace-scoped keyword (FTS) knowledge store.
    pub memory: std::sync::Arc<otto_memory::MemoryService>,
    /// Vault v3 — the file-backed docs home (markdown vaults, OKF).
    pub vault: std::sync::Arc<otto_vault::VaultEngine>,
    /// Vault docs-agents: in-memory run registry (poll snapshots + cancel
    /// flags). Runs do NOT survive a daemon restart — poll-only by design;
    /// the agent sessions themselves persist as ordinary managed sessions.
    pub vault_docs_runs: crate::vault_docs_agent::RunRegistry,
    /// Vault docs-agents: the resumable refine session per (vault, note),
    /// mirroring canvas_assist's one-session-per-artifact registry.
    pub vault_docs_refine: crate::vault_docs_agent::RefineRegistry,
    // -- Goal Loops --------------------------------------------------------
    pub goal_loops_repo: otto_state::GoalLoopsRepo,
    // -- Scheduled Tasks ---------------------------------------------------
    /// Recurring agent jobs (tasks + run history). The scheduler
    /// (`scheduled_tasks_scheduler`) fires due tasks; the engine
    /// (`scheduled_tasks_engine`) runs + delivers them; the routes read/write them.
    pub scheduled_tasks: otto_state::ScheduledTasksRepo,
    // -- Browser -------------------------------------------------------
    /// In-app reader/annotate tabs (workspace-scoped).
    pub browser_tabs: otto_state::BrowserTabsRepo,
    /// DOM annotations, keyed on URL so they survive the tab that made them.
    pub browser_annotations: otto_state::BrowserAnnotationsRepo,
    /// Keychain-backed site credentials (no password ever stored here — see
    /// `crate::routes::browser`'s Credentials section).
    pub browser_credentials: otto_state::BrowserCredentialsRepo,
    /// Lazily-started page-fetch engine (Lightpanda sidecar autodetect, else
    /// plain-fetch) — see `crate::routes::browser::BrowserEngineHandle`.
    pub browser: std::sync::Arc<crate::routes::browser::BrowserEngineHandle>,
    /// Sign-ins to services behind an access gate (`/signins*`), and the
    /// cookie source of the connections that use one.
    pub signins: std::sync::Arc<otto_signin::Signins>,
    // -- Agent UI control --------------------------------------------------
    /// The Otto documents registered over `/ws/events` (hello / presence) and
    /// the in-flight `otto.ui_*` commands routed to them. In-memory by design:
    /// a daemon restart drops every window registration and pending command.
    pub ui_bridge: Arc<crate::ui_bridge::UiBridge>,
    /// Structured agent runtime (`/runtime-sessions`, otto-agent-protocol).
    pub agent_runtime: otto_agent_protocol::AgentRuntime,
    pub flows: Arc<otto_flows::FlowsService>,
    /// Full multi-language IDE engine (`/ide/*`, `otto-ide`).
    pub ide: Arc<otto_ide::IdeEngine>,
    /// Mobile Simulators & Emulators service (`/simulators/*`, `otto-simulators`).
    pub simulators: Arc<otto_simulators::SimulatorsService>,
    /// Commands on another Mac, both sides (`/remote-work/*`, `otto-remote-work`).
    pub remote_work: Arc<otto_remote_work::RemoteWork>,
    /// The opt-in Cloudflare tunnel for paired phones (`/phone/tunnel*`).
    pub phone_tunnel: Arc<otto_phone::tunnel::Tunnel>,
    /// Local Containers service (`/containers/*`, `otto-containers`).
    pub containers: Arc<otto_containers::ContainersService>,
    /// Parent of every user's Scratches folder (`<home>/<user id>`, see
    /// `routes::scratches`): `$OTTO_SCRATCHES_HOME`, else `~/Otto/Scratches`.
    pub scratches_home: std::path::PathBuf,
}

impl ServerCtx {
    /// Notification service bound to this context's DB pool and event bus.
    ///
    /// Wave-2 producers (the credential monitor, session-event hooks, …) call
    /// `ctx.notifications().create(..)` to persist a notice *and* push it live
    /// over `Event::Notification`.
    pub fn notifications(&self) -> NotificationService {
        NotificationService {
            repo: NotificationsRepo::new(self.pool.clone()),
            events: self.events.clone(),
        }
    }

    /// Agent-activity service (live trail + task tracker) bound to this
    /// context's DB pool and event bus. Persists an entry and pushes the
    /// matching live event in one call.
    pub fn activity(&self) -> ActivityService {
        ActivityService {
            repo: ActivityRepo::new(self.pool.clone()),
            events: self.events.clone(),
        }
    }

    /// Append a security-audit entry, BEST-EFFORT: a failure is logged and
    /// swallowed so it can never fail the request being audited. Call it at
    /// sensitive sites (login, token mint/revoke, settings & network-listener
    /// changes, confirmed DB writes); the Trust & Safety Center reads the
    /// resulting ledger via `GET /audit-log`. The audit table is append-only —
    /// [`AuditRepo`] exposes no update/delete.
    pub async fn audit(&self, entry: NewAuditEntry) {
        let action = entry.action.clone();
        if let Err(e) = AuditRepo::new(self.pool.clone()).insert(entry).await {
            tracing::warn!(%action, "audit insert failed (best-effort): {e}");
        }
    }
}

/// Persists agent-activity rows and broadcasts the matching live event. Cheap
/// to construct (clones a pool handle + broadcast sender); created on demand via
/// [`ServerCtx::activity`].
#[derive(Clone)]
pub struct ActivityService {
    repo: ActivityRepo,
    events: broadcast::Sender<Event>,
}

impl ActivityService {
    /// Append a trail entry and broadcast `Event::TrailAppended`.
    pub async fn append_trail(&self, new: NewTrail) -> otto_core::Result<TrailEvent> {
        let workspace_id = new.workspace_id.clone();
        let session_id = new.session_id.clone();
        let event = self.repo.append_trail(new).await?;
        let _ = self.events.send(Event::TrailAppended {
            workspace_id,
            session_id,
            event: event.clone(),
        });
        Ok(event)
    }

    /// Replace a session's task list and broadcast `Event::TasksUpdated`.
    pub async fn put_tasks(
        &self,
        session_id: &otto_core::Id,
        workspace_id: &otto_core::Id,
        tasks: &[NewTask],
    ) -> otto_core::Result<Vec<AgentTask>> {
        let tasks = self
            .repo
            .replace_tasks(session_id, workspace_id, tasks)
            .await?;
        let _ = self.events.send(Event::TasksUpdated {
            workspace_id: workspace_id.clone(),
            session_id: session_id.clone(),
            tasks: tasks.clone(),
        });
        Ok(tasks)
    }

    /// Direct repo access (list operations).
    pub fn repo(&self) -> &ActivityRepo {
        &self.repo
    }
}

/// Persists a notice and broadcasts it on the event bus in one call. Cheap to
/// construct (clones a pool handle + a broadcast sender), so it is created
/// on demand via [`ServerCtx::notifications`].
#[derive(Clone)]
pub struct NotificationService {
    repo: NotificationsRepo,
    events: broadcast::Sender<Event>,
}

impl NotificationService {
    /// Build a service from a DB pool + event bus directly. Lets producers that
    /// exist *before* the full [`ServerCtx`] is assembled (e.g. the session
    /// output scanner attached to the `SessionManager`) emit notices.
    pub fn new(pool: impl Into<DbPool>, events: broadcast::Sender<Event>) -> Self {
        let pool: DbPool = pool.into();
        Self {
            repo: NotificationsRepo::new(pool),
            events,
        }
    }

    /// Create (de-duping on `source_key`) and broadcast `Event::Notification`.
    /// Returns the persisted notice. A broadcast with no live subscribers is
    /// not an error.
    pub async fn create(&self, new: NewNotice) -> otto_core::Result<Notice> {
        // The notice owner drives per-user WS delivery (None = global notice).
        let user_id = new.user_id.clone();
        let notice = self.repo.create(new).await?;
        let _ = self.events.send(Event::Notification {
            notice: notice.clone(),
            user_id,
        });
        Ok(notice)
    }

    /// Direct access to the underlying repository (list/read/dismiss/settings).
    pub fn repo(&self) -> &NotificationsRepo {
        &self.repo
    }
}
