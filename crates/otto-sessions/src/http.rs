//! Sessions REST router (contract endpoints #17–#22).
//!
//! Handlers read the authenticated user from `Extension<AuthUser>` (inserted
//! by the server's auth middleware) and the context from
//! `State<Arc<dyn SessionsCtx>>`.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::api::{CreateSessionReq, Problem, UpdateSessionReq};
use otto_core::auth::{session_owner_or_admin, AuthContext, AuthUser, RoleChecker};
use otto_core::domain::{Session, User, WorkspaceRole, SCRATCH_WORKSPACE_ID};
use otto_core::workref::WorkRef;
use otto_core::{Error, Id};
use otto_state::WorkspacesRepo;

use crate::manager::SessionManager;
use crate::screen::SessionScreen;

/// Owner-or-admin gate for a single session: first verifies `min_role` on the
/// session's workspace (so a creator removed from a workspace or demoted to
/// `Viewer` cannot bypass workspace membership/role checks), then checks
/// resource access and the canonical [`session_owner_or_admin`] rule (root, the
/// session's creator, or a workspace Admin of the session's workspace).
async fn ensure_session_owner_or_admin(
    ctx: &dyn SessionsCtx,
    user: &User,
    session: &Session,
    min_role: WorkspaceRole,
) -> ApiResult<()> {
    ctx.roles()
        .check(user, &session.workspace_id, min_role)
        .await?;
    ctx.check_resource(user, session).await?;
    if session_owner_or_admin(ctx.roles().as_ref(), user, session).await {
        Ok(())
    } else {
        Err(ApiErr(Error::Forbidden(
            "not the session owner or a workspace admin".into(),
        )))
    }
}

/// Server-side context required by the sessions routes.
pub trait SessionsCtx: Send + Sync + 'static {
    /// Resource-bound sessions reauthorize on reads, control, and reconnect.
    fn check_resource<'a>(
        &'a self,
        _user: &'a User,
        _session: &'a Session,
    ) -> otto_core::auth::BoxFuture<'a, Result<(), Error>> {
        Box::pin(async { Ok(()) })
    }

    /// Keep only the `sessions` [`Self::check_resource`] admits, in order.
    /// The default checks row by row; `otto-server` overrides it to load the
    /// caller once per request and memoise each (resource, op) decision.
    fn check_resources<'a>(
        &'a self,
        user: &'a User,
        sessions: Vec<Session>,
    ) -> otto_core::auth::BoxFuture<'a, Vec<Session>> {
        Box::pin(async move {
            let mut out = Vec::with_capacity(sessions.len());
            for s in sessions {
                if self.check_resource(user, &s).await.is_ok() {
                    out.push(s);
                }
            }
            out
        })
    }

    /// True when this session's terminal is bound to an external resource
    /// (k8s / AWS / a connection). Those re-authorize on a tight cadence — a
    /// revoked grant must drop the socket promptly — while a plain agent/shell
    /// terminal re-checks far less often (the check is a SQLite round-trip, and
    /// it used to sit on the keystroke path). Cheap and synchronous: the
    /// binding is entirely in the session row. Default `false` keeps test
    /// contexts on the relaxed cadence; `otto-server` answers from
    /// `resource_sessions::binding`.
    fn resource_bound(&self, _session: &Session) -> bool {
        false
    }

    fn manager(&self) -> &Arc<SessionManager>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    fn workspaces(&self) -> &WorkspacesRepo;
}

/// Maps `otto_core::Error` to the problem-details response (local newtype
/// because the orphan rule forbids `impl IntoResponse for otto_core::Error`).
pub(crate) struct ApiErr(pub Error);

impl From<Error> for ApiErr {
    fn from(e: Error) -> Self {
        ApiErr(e)
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let problem = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(problem)).into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiErr>;

/// REST routes; the server nests this under `/api/v1`.
pub fn api_router(ctx: Arc<dyn SessionsCtx>) -> Router {
    Router::new()
        .route(
            "/workspaces/{id}/sessions",
            get(list_sessions).post(create_session),
        )
        // Cross-workspace live list (tray / all-workspaces sidebar): one query
        // instead of one `/workspaces/{id}/sessions` per workspace.
        .route("/sessions", get(list_all_sessions))
        .route(
            "/sessions/{id}",
            get(get_session).patch(patch_session).delete(delete_session),
        )
        .route("/sessions/{id}/restart", post(restart_session))
        .route("/sessions/{id}/resume", post(resume_session))
        .route("/sessions/{id}/archive", post(archive_session))
        .route("/sessions/{id}/unarchive", post(unarchive_session))
        .route("/sessions/{id}/kill", post(kill_session))
        // Verified process tree inspection + selective PID stop (OT-05.03).
        .route("/sessions/{id}/processes", get(inspect_session_processes))
        .route(
            "/sessions/{id}/stop-processes",
            post(stop_session_processes),
        )
        // Trusted input origin activity trail (OT-05.14).
        .route("/sessions/{id}/input-trail", get(get_session_input_trail))
        // Build-scoped stay-awake holds (OT-05.15).
        .route(
            "/sessions/{id}/stay-awake",
            get(get_session_stay_awake).post(set_session_stay_awake),
        )
        .route(
            "/sessions/{id}/stay-awake/build-exit",
            post(release_session_build_stay_awake),
        )
        // Live terminal screen as plain text (Home "Otto School" monitors).
        .route("/sessions/{id}/screen", get(session_screen))
        // Static segment beats the `{id}` capture in axum's route priority.
        .route("/sessions/bulk", post(bulk_sessions))
        // Distinct prefix so it can't collide with `/sessions/{id}`.
        .route("/app/kill-sessions", post(kill_all_sessions))
        .with_state(ctx)
}

/// A [`Session`] as the list/get endpoints serve it: the domain row plus the
/// manager's TRANSIENT view of it — whether a PTY is live right now and how
/// many `/ws/term` viewers are attached. Serialize-only (never persisted); the
/// UI needs it to say "closing this will kill a running process" truthfully.
struct SessionOut {
    session: Session,
    live: bool,
    viewers: u32,
    /// The live PTY runs in a PTY holder AND session persistence is on: a
    /// daemon restart (deploy) leaves it running. `false` for every other
    /// row — those die with the daemon (deploy.sh's session-loss prompt).
    held: bool,
    prompt_waiting: bool,
}

impl serde::Serialize for SessionOut {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let Session {
            id,
            workspace_id,
            kind,
            provider,
            title,
            status,
            cwd,
            provider_session_id,
            connection_id,
            created_by,
            created_at,
            last_active_at,
            archived,
            meta,
        } = &self.session;
        let mut s = serializer.serialize_struct("SessionOut", 18)?;
        s.serialize_field("id", id)?;
        s.serialize_field("workspace_id", workspace_id)?;
        s.serialize_field("kind", kind)?;
        s.serialize_field("provider", provider)?;
        s.serialize_field("title", title)?;
        s.serialize_field("status", status)?;
        s.serialize_field("cwd", cwd)?;
        s.serialize_field("provider_session_id", provider_session_id)?;
        s.serialize_field("connection_id", connection_id)?;
        s.serialize_field("created_by", created_by)?;
        s.serialize_field("created_at", created_at)?;
        s.serialize_field("last_active_at", last_active_at)?;
        s.serialize_field("archived", archived)?;
        s.serialize_field("meta", meta)?;
        s.serialize_field("live", &self.live)?;
        s.serialize_field("viewers", &self.viewers)?;
        s.serialize_field("held", &self.held)?;
        s.serialize_field("prompt_waiting", &self.prompt_waiting)?;
        s.end()
    }
}

/// Optional filters for `GET /workspaces/{id}/sessions` and `GET /sessions`.
/// All narrowing and all applied in SQL; absent params keep today's full
/// owner-scoped list (except `GET /sessions`, where `archived` defaults to
/// `false`).
#[derive(Default, serde::Deserialize)]
struct ListSessionsQuery {
    /// `true` → only archived rows; `false` → only active rows.
    archived: Option<bool>,
    /// "agent" | "connection".
    kind: Option<String>,
    /// Match `meta.source` exactly; the literal `"none"` matches sessions with
    /// NO source (the user-opened foreground ones).
    source: Option<String>,
    /// Match the session status string ("running", "idle", "exited", …).
    status: Option<String>,
    /// Keep only the newest `limit` matching rows (1–1000; still returned
    /// oldest-first). For paging the archived history.
    limit: Option<u32>,
    /// Paging cursor: only rows created strictly before this RFC 3339 instant
    /// (the `created_at` of the oldest row of the previous page).
    before: Option<String>,
    /// `true` → only sidebar-listable rows: connections + foreground agents
    /// (`Session::is_foreground_agent`); `false` → background agents only.
    foreground: Option<bool>,
    /// Comma list of background sources to keep anyway with
    /// `foreground=true` (e.g. `channel` for the Slack/Telegram groups).
    with_sources: Option<String>,
    /// Comma list of session ids (≤ 64) — fetch-by-id for open tabs.
    ids: Option<String>,
}

/// Hard ceiling on `?limit=`.
const MAX_LIST_LIMIT: u32 = 1000;
/// Hard ceiling on `?ids=` / `?with_sources=` entries.
const MAX_LIST_IDS: usize = 64;

/// Split a comma list, trimming and dropping blanks.
fn comma_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(String::from)
        .collect()
}

impl ListSessionsQuery {
    fn into_filter(self) -> Result<otto_state::SessionListFilter, Error> {
        if let Some(k) = self.kind.as_deref() {
            if !matches!(k, "agent" | "connection") {
                // Unknown kind: the old Rust filter matched nothing.
                return Ok(otto_state::SessionListFilter {
                    limit: Some(0),
                    ..Default::default()
                });
            }
        }
        let before = match self.before {
            Some(b) => Some(
                chrono::DateTime::parse_from_rfc3339(&b)
                    .map_err(|_| Error::Invalid("before must be an RFC 3339 timestamp".into()))?
                    .with_timezone(&chrono::Utc)
                    .to_rfc3339(),
            ),
            None => None,
        };
        let ids = match self.ids.as_deref() {
            Some(raw) => {
                let ids = comma_list(raw);
                if ids.len() > MAX_LIST_IDS {
                    return Err(Error::Invalid(format!(
                        "ids accepts at most {MAX_LIST_IDS} entries"
                    )));
                }
                Some(ids)
            }
            None => None,
        };
        let with_sources = self
            .with_sources
            .as_deref()
            .map(comma_list)
            .unwrap_or_default();
        if with_sources.len() > MAX_LIST_IDS {
            return Err(Error::Invalid("too many with_sources".into()));
        }
        Ok(otto_state::SessionListFilter {
            archived: self.archived,
            kind: self.kind,
            status: self.status,
            source: self.source,
            limit: self.limit.map(|l| l.clamp(1, MAX_LIST_LIMIT)),
            before,
            foreground: self.foreground,
            with_sources,
            ids,
        })
    }
}

/// POST /app/kill-sessions — terminate every live PTY. Called by the desktop
/// app on quit so no agent processes are left running.
///
/// Root-only (#L8): any authenticated non-root caller receives 403. The
/// endpoint is still "Exempt" in the policy table (no workspace context) but
/// the handler enforces the root requirement directly.
async fn kill_all_sessions(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<serde_json::Value>> {
    if !user.is_root {
        return Err(ApiErr(Error::Forbidden(
            "only root may kill all sessions".into(),
        )));
    }
    let n = ctx.manager().shutdown_all().await;
    Ok(Json(serde_json::json!({ "killed": n })))
}

/// #17 GET /workspaces/{id}/sessions — viewer, owner-scoped.
///
/// Membership (Viewer+) is still required to list a workspace at all. Within it,
/// a non-admin caller sees only **their own** sessions (#L1); root and workspace
/// **Admins** keep the full cross-user list (the sanctioned team/admin view).
async fn list_sessions(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Query(q): Query<ListSessionsQuery>,
) -> ApiResult<Json<Vec<SessionOut>>> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Viewer)
        .await?;
    // Root or workspace-Admin → full list; otherwise scope to the caller's own.
    let admin = user.is_root
        || ctx
            .roles()
            .check(&user, &ws_id, WorkspaceRole::Admin)
            .await
            .is_ok();
    let scope = otto_state::SessionScope {
        workspace_id: ws_id,
        owner: (!admin).then(|| user.id.clone()),
    };
    let filter = q.into_filter()?;
    let sessions = ctx.manager().list_filtered(&[scope], &filter).await?;
    Ok(Json(visible_out(ctx.as_ref(), &user, sessions).await))
}

/// GET /sessions — the caller's sessions across EVERY workspace they belong to
/// (plus the scratch workspace) in ONE query, with the same filters and the
/// same per-workspace owner scoping as #17 (root / workspace Admin → every
/// row; otherwise only the caller's own). `archived` defaults to `false`: this
/// is the tray / all-workspaces-sidebar feed, which used to fan #17 out once
/// per workspace (16 concurrent full-history reads every 20 s, starving the
/// 8-connection SQLite pool and the webview's 6 sockets).
async fn list_all_sessions(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(mut q): Query<ListSessionsQuery>,
) -> ApiResult<Json<Vec<SessionOut>>> {
    // A fetch-by-id (`ids=`) wants the rows whatever their archived state
    // (an open tab may show an archived transcript).
    if q.ids.is_none() {
        q.archived = Some(q.archived.unwrap_or(false));
    }
    let scopes: Vec<otto_state::SessionScope> = if user.is_root {
        ctx.workspaces()
            .list_all()
            .await?
            .into_iter()
            .map(|w| otto_state::SessionScope {
                workspace_id: w.id,
                owner: None,
            })
            .collect()
    } else {
        let mut scopes: Vec<otto_state::SessionScope> = ctx
            .workspaces()
            .list_for_user(&user.id)
            .await?
            .into_iter()
            .filter(|(w, _)| w.id != SCRATCH_WORKSPACE_ID)
            .map(|(w, role)| otto_state::SessionScope {
                workspace_id: w.id,
                owner: (role != WorkspaceRole::Admin).then(|| user.id.clone()),
            })
            .collect();
        // Everyone is an implicit Editor (never Admin) on scratch, so it is
        // owner-scoped — the same answer #17 gives for `/workspaces/scratch/sessions`.
        scopes.push(otto_state::SessionScope {
            workspace_id: SCRATCH_WORKSPACE_ID.to_string(),
            owner: Some(user.id.clone()),
        });
        scopes
    };
    let filter = q.into_filter()?;
    let sessions = ctx.manager().list_filtered(&scopes, &filter).await?;
    Ok(Json(visible_out(ctx.as_ref(), &user, sessions).await))
}

/// Drop rows whose bound resource the caller may no longer reach, and attach
/// the live PTY state with a single `live` map lookup per session.
async fn visible_out(
    ctx: &dyn SessionsCtx,
    user: &User,
    sessions: Vec<Session>,
) -> Vec<SessionOut> {
    // One batched check: the caller is loaded once per request and each
    // (resource, op) is authorized once, not once per row (F9).
    let sessions = ctx.check_resources(user, sessions).await;
    let mgr = ctx.manager();
    let mut states = Vec::with_capacity(sessions.len());
    let mut any_holder = false;
    for session in sessions {
        let (live, in_holder) = mgr.live_and_holder(&session.id);
        any_holder |= in_holder;
        states.push((session, live, in_holder));
    }
    let persistence = any_holder && mgr.persistence_enabled().await;
    states
        .into_iter()
        .map(|(session, live, in_holder)| {
            let viewers = mgr.attached_count(&session.id) as u32;
            SessionOut {
                prompt_waiting: live && mgr.prompt_waiting(&session.id),
                session,
                live,
                viewers,
                held: persistence && in_holder,
            }
        })
        .collect()
}

/// #18 POST /workspaces/{id}/sessions — editor
async fn create_session(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<otto_core::auth::AuthContext>>,
    Path(ws_id): Path<Id>,
    Json(mut req): Json<CreateSessionReq>,
) -> ApiResult<Json<Session>> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;

    // Stamp a minimal WorkRef into the session meta so every manually-created
    // session carries at least `origin = "manual"` for usage attribution (B1).
    // Runners that create sessions programmatically (review, product, swarm …)
    // overwrite `meta["work"]` with a richer ref; this is the plain-create path
    // fallback. We merge into the existing meta object so any caller-supplied
    // fields are preserved.
    {
        let meta = req
            .meta
            .get_or_insert_with(|| serde_json::Value::Object(Default::default()));
        if let serde_json::Value::Object(m) = meta {
            // Only stamp if the caller hasn't already supplied a work ref.
            if !m.contains_key("work") {
                let work_ref = WorkRef {
                    origin: Some("manual".to_string()),
                    ..Default::default()
                };
                if let Ok(v) = serde_json::to_value(&work_ref) {
                    m.insert("work".to_string(), v);
                }
            }
            // The creating agent, from the credential (never the body), as
            // `POST …/sessions/open` stamps it: an agent may then message and
            // stop the session it made here too (sweep 2026-10-11 L2).
            match auth.as_ref().and_then(|Extension(a)| agent_session_of(a)) {
                Some(creator) => {
                    m.insert(
                        DELEGATED_BY_META.to_string(),
                        serde_json::Value::String(creator.to_string()),
                    );
                }
                None => {
                    m.remove(DELEGATED_BY_META);
                }
            }
        }
    }

    let ws = ctx.workspaces().get(&ws_id).await?;
    // S11-302: an agent session's own credential (its API token or its MCP
    // credential) may only start sessions inside the workspace, its own
    // folder or a worktree of the same repo. A person's token is unaffected.
    if let Some(Extension(auth)) = &auth {
        if let Some(caller) = auth
            .managed_session_id
            .as_ref()
            .or(auth.mcp_session_id.as_ref())
        {
            ctx.manager()
                .check_agent_cwd(&ws, caller, req.cwd.as_deref())
                .await?;
        }
    }
    let session = ctx.manager().create(&ws, &user.id, req, None).await?;
    Ok(Json(session))
}

/// #19 GET /sessions/{id} — owner-or-admin.
async fn get_session(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<SessionOut>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Viewer).await?;
    let mgr = ctx.manager();
    let (live, in_holder) = mgr.live_and_holder(&session.id);
    let held = in_holder && mgr.persistence_enabled().await;
    let viewers = mgr.attached_count(&session.id) as u32;
    Ok(Json(SessionOut {
        prompt_waiting: live && mgr.prompt_waiting(&session.id),
        session,
        live,
        viewers,
        held,
    }))
}

/// GET /sessions/{id}/screen — the CURRENT terminal screen as plain text
/// ([`crate::screen`]). Same gate as the transcript reads: ws viewer +
/// owner-or-admin. Not live → `live: false` (never spawns or resumes).
async fn session_screen(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<SessionScreen>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Viewer).await?;
    let Some(handle) = ctx.manager().live_handle(&id) else {
        return Ok(Json(SessionScreen::offline()));
    };
    // The emulator mutex is shared with the PTY reader: read it off the
    // async workers so a busy reader never stalls one.
    let screen = tokio::task::spawn_blocking(move || SessionScreen::capture(&handle))
        .await
        .map_err(|e| ApiErr(Error::Internal(format!("screen read: {e}"))))?;
    Ok(Json(screen))
}

/// `session.meta` keys a PATCH may never change (an unchanged round-trip is
/// accepted and dropped): the agent-UI-control grant, the device stamp, the
/// delegation stamp, and the nested-agent capture (`nested_*`) — on resume
/// Otto TYPES `cd <nested_cwd> && <provider> --resume <sid>` into the shell's
/// PTY, so a token that could rewrite those values would type commands into a
/// sibling (unsandboxed) shell.
///
/// The confinement keys are create-only for the same reason (S1-303): the
/// session's own token could otherwise lift `read_only`, opt into the
/// project's `.claude` hooks (`project_settings`), re-enable subagents, drop
/// its personal-agent policy binding, or swap the provider account whose home
/// the sandbox re-opens — and the next respawn would run with the widened set.
pub const SERVER_OWNED_META: &[&str] = &[
    "ui_control",
    "client_id",
    DELEGATED_BY_META,
    "nested_provider",
    "nested_cwd",
    "nested_pid",
    "read_only",
    "project_settings",
    "allow_subagents",
    "personal_agent",
    "account_id",
];

/// `session.meta` key holding the MCP profile ids a session runs under (the
/// union of those profiles' tools; see `otto_mcp::profiles`). Absent/empty ⇒
/// the default profile. A person may change it (applies on the next agent
/// restart); the session's own agent credential may not.
pub const MCP_PROFILES_META: &str = "mcp_profiles";

/// Validate a PATCH of [`MCP_PROFILES_META`]: `null` (back to the default) or
/// up to 16 non-empty profile ids, never set by the session's own agent.
fn check_mcp_profiles_patch(agent: bool, v: &serde_json::Value) -> Result<(), Error> {
    if agent {
        return Err(Error::Forbidden(
            "an agent session cannot change its own MCP profile — a person picks it in Otto".into(),
        ));
    }
    let id_ok = |x: &serde_json::Value| {
        x.as_str()
            .is_some_and(|s| !s.trim().is_empty() && !s.contains(','))
    };
    if v.is_null()
        || v.as_array()
            .is_some_and(|a| a.len() <= 16 && a.iter().all(id_ok))
    {
        return Ok(());
    }
    Err(Error::Invalid(
        "mcp_profiles must be null or a list of up to 16 profile ids".into(),
    ))
}

/// Meta key naming the agent session that opened this one as a worker
/// (`POST /workspaces/{id}/sessions/open`). The server stamps it from the
/// caller's credential; it decides whether that agent's own token may
/// message this session, so a PATCH must never set or change it.
pub const DELEGATED_BY_META: &str = "delegated_by";

/// The agent session an Otto-minted credential is bound to: an author
/// session's API token (`managed_session_id`) or a session's internal MCP
/// credential (`mcp_session_id`). `None` for a person's own login/PAT token.
pub fn agent_session_of(auth: &AuthContext) -> Option<&Id> {
    auth.managed_session_id
        .as_ref()
        .or(auth.mcp_session_id.as_ref())
}

/// Confinement of an agent session's OWN credential (S11-02 / S1-11 / S1-303):
/// it may drive or control only its own session, plus — when
/// `allow_delegated` — the workers it opened through
/// `POST /workspaces/{id}/sessions/open` (stamped [`DELEGATED_BY_META`]).
/// `/ws/term` and `/input` use the strict form; `/message`, broadcast/relay
/// and the lifecycle routes (PATCH, restart, kill, archive, …) the delegated
/// one. A person's credential (`own == None`) is unaffected.
pub fn agent_input_rule(
    own: Option<&Id>,
    target_id: &Id,
    target_meta: &serde_json::Value,
    allow_delegated: bool,
) -> Result<(), Error> {
    let Some(own) = own else {
        return Ok(());
    };
    if own == target_id {
        return Ok(());
    }
    let delegated = target_meta
        .get(DELEGATED_BY_META)
        .and_then(serde_json::Value::as_str)
        == Some(own.as_str());
    if allow_delegated && delegated {
        return Ok(());
    }
    Err(Error::Forbidden(
        "an agent session's credential may only act on its own session or a worker it opened"
            .into(),
    ))
}

/// Agent-to-agent MESSAGING (`/message`, broadcast, relay, a plan's
/// broadcast/command step): [`agent_input_rule`]'s delegated form, plus any
/// sibling **agent** session — agents coordinate with each other. A message
/// is a conversation turn (paste + Enter, recorded agent-originated on the
/// target's trail), never raw keystrokes, and the target is checked here to
/// be an agent CLI so a plain shell (`kind=agent, provider=shell` — an
/// unsandboxed PTY, even with a nested agent in it) or a connection sibling
/// stays out of reach. The caller's own owner-or-admin + resource checks still apply,
/// and a read-only agent cannot reach these write routes at all (feature
/// guard). `/input`, `/ws/term` and the lifecycle routes keep the strict rule.
pub fn agent_message_rule(own: Option<&Id>, target: &Session) -> Result<(), Error> {
    if own.is_some()
        && target.kind == otto_core::domain::SessionKind::Agent
        && target.provider != "shell"
    {
        return Ok(());
    }
    agent_input_rule(own, &target.id, &target.meta, true)
}

/// [`agent_input_rule`] (delegated form) for the per-session lifecycle routes.
/// The auth middleware always inserts the [`AuthContext`]; a router mounted
/// without it (unit harnesses) is treated as a person, like before.
fn ensure_agent_may_control(auth: Option<&AuthContext>, session: &Session) -> ApiResult<()> {
    let own = auth.and_then(agent_session_of);
    agent_input_rule(own, &session.id, &session.meta, true).map_err(ApiErr)
}

/// `session.meta` keys that bind a session to its swarm/project/task/run. The
/// swarm ingest endpoints (`otto-post`, `otto-mockup`…) act on these ids with
/// the session's token, so a PATCH may never repoint them at another
/// workspace's swarm or project (S4-03). An unchanged round-trip is accepted
/// and dropped, like the resource bindings.
pub const SWARM_BINDING_META: &[&str] = &[
    "swarm_id",
    "agent_id",
    "project_id",
    "task_id",
    "run_id",
    "swarm_run_id",
];

/// #20 PATCH /sessions/{id} — owner-or-admin
async fn patch_session(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
    Json(mut req): Json<UpdateSessionReq>,
) -> ApiResult<Json<Session>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Editor).await?;
    ensure_agent_may_control(auth.as_ref().map(|a| &a.0), &session)?;
    if let Some(meta) = &req.meta {
        // These fields bind a terminal to its originating protected resource.
        // Ordinary metadata edits must not detach or replace that binding.
        if ["k8s", "aws", "connection_id", "source", "resource_node"]
            .iter()
            .chain(SWARM_BINDING_META)
            .any(|key| meta.get(*key).is_some() && meta.get(*key) != session.meta.get(*key))
        {
            return Err(ApiErr(Error::Forbidden(
                "resource session bindings cannot be edited".into(),
            )));
        }
        if let Some(v) = meta
            .get(MCP_PROFILES_META)
            .filter(|v| Some(*v) != session.meta.get(MCP_PROFILES_META))
        {
            let agent = auth.as_ref().and_then(|a| agent_session_of(&a.0)).is_some();
            check_mcp_profiles_patch(agent, v).map_err(ApiErr)?;
        }
        // Agent UI control: the grant is server-owned (only `POST
        // /sessions/{id}/ui-control`, human credentials, writes it) and the
        // device stamp decides WHICH window an agent may drive — the agent
        // holds this session's token and could otherwise grant itself
        // control or point itself at another device.
        if SERVER_OWNED_META
            .iter()
            .any(|key| meta.get(*key).is_some() && meta.get(*key) != session.meta.get(*key))
        {
            return Err(ApiErr(Error::Forbidden(
                "ui_control / client_id / delegated_by / nested_* and the confinement keys \
                 (read_only, project_settings, allow_subagents, personal_agent, account_id) \
                 are server-owned (ui_control: use POST /sessions/{id}/ui-control)"
                    .into(),
            )));
        }
    }
    // The manager replaces nested objects via two writes. Do not pass even
    // unchanged binding objects through that path, which could detach them
    // transiently while a concurrent input request authorizes the session.
    if let Some(object) = req.meta.as_mut().and_then(serde_json::Value::as_object_mut) {
        for key in ["k8s", "aws", "connection_id", "source", "resource_node"]
            .iter()
            .chain(SERVER_OWNED_META)
            .chain(SWARM_BINDING_META)
        {
            object.remove(*key);
        }
    }
    let session = match req.title {
        Some(title) => ctx.manager().update_title(&id, &title).await?,
        None => session,
    };
    let session = match req.meta {
        Some(m) => ctx.manager().update_meta(&id, m).await?,
        None => session,
    };
    Ok(Json(session))
}

/// #21 DELETE /sessions/{id} — owner-or-admin; kills PTY + removes row
async fn delete_session(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Editor).await?;
    ensure_agent_may_control(auth.as_ref().map(|a| &a.0), &session)?;
    ctx.manager().remove(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /sessions/{id}/resume — open-if-live, with no destructive fallback.
async fn resume_session(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Session>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Editor).await?;
    ensure_agent_may_control(auth.as_ref().map(|a| &a.0), &session)?;
    if session.archived {
        return Err(Error::Conflict("session is archived — unarchive it first".into()).into());
    }
    ctx.manager().ensure_live(&id).await?;
    if !ctx.manager().is_live(&id) {
        return Err(Error::Conflict(
            "session cannot be resumed — no supported resumable process is available".into(),
        )
        .into());
    }
    Ok(Json(ctx.manager().get(&id).await?))
}

/// #22 POST /sessions/{id}/restart — owner-or-admin
async fn restart_session(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Session>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Editor).await?;
    ensure_agent_may_control(auth.as_ref().map(|a| &a.0), &session)?;
    Ok(Json(ctx.manager().restart(&id, None).await?))
}

/// POST /sessions/{id}/archive — owner-or-admin; kills PTY, keeps row + history
async fn archive_session(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Session>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Editor).await?;
    ensure_agent_may_control(auth.as_ref().map(|a| &a.0), &session)?;
    Ok(Json(ctx.manager().archive(&id).await?))
}

/// POST /sessions/{id}/unarchive — owner-or-admin
async fn unarchive_session(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Session>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Editor).await?;
    ensure_agent_may_control(auth.as_ref().map(|a| &a.0), &session)?;
    Ok(Json(ctx.manager().unarchive(&id).await?))
}

/// POST /sessions/{id}/kill — owner-or-admin; kills the PTY but KEEPS the row
/// un-archived ("stop the process, leave it in my list"). The session stays
/// resumable/reopenable exactly like an idle-suspended one. Previously the
/// only kill-but-keep path was the admin terminate route.
async fn kill_session(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Session>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Editor).await?;
    ensure_agent_may_control(auth.as_ref().map(|a| &a.0), &session)?;
    ctx.manager().kill_session(&id).await?;
    Ok(Json(ctx.manager().get(&id).await?))
}

#[derive(serde::Serialize)]
struct InspectProcessesResp {
    target: crate::process_tree::SessionTreeTarget,
    snapshots: Vec<crate::process_tree::ProcessSnapshot>,
    plan: crate::process_tree::SessionStopPlan,
}

/// GET /sessions/{id}/processes — live OS process tree with verified ownership (OT-05.03).
async fn inspect_session_processes(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<InspectProcessesResp>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Viewer).await?;
    let (target, snapshots, plan) = ctx.manager().inspect_process_tree(&id).await?;
    Ok(Json(InspectProcessesResp {
        target,
        snapshots,
        plan,
    }))
}

#[derive(serde::Deserialize)]
struct StopProcessesReq {
    selected_pids: Vec<u32>,
}

/// POST /sessions/{id}/stop-processes — revalidate ownership and signal only
/// explicitly selected verified-owned PIDs (OT-05.03).
async fn stop_session_processes(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
    Json(req): Json<StopProcessesReq>,
) -> ApiResult<Json<crate::process_tree::SelectiveStopReport>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Editor).await?;
    ensure_agent_may_control(auth.as_ref().map(|a| &a.0), &session)?;
    let report = ctx
        .manager()
        .stop_selected_processes(&id, &req.selected_pids)
        .await?;
    Ok(Json(report))
}

#[derive(serde::Serialize)]
struct InputTrailResp {
    entries: Vec<crate::session_p5::InputTrailEntry>,
}

/// GET /sessions/{id}/input-trail — redacted input origin trail (OT-05.14).
async fn get_session_input_trail(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<InputTrailResp>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Viewer).await?;
    Ok(Json(InputTrailResp {
        entries: ctx.manager().input_trail_entries(&id),
    }))
}

#[derive(serde::Serialize)]
struct StayAwakeResp {
    scope: crate::session_p5::StayAwakeScope,
    keeps_awake: bool,
}

#[derive(serde::Deserialize)]
struct SetStayAwakeReq {
    mode: String,
    #[serde(default)]
    build_id: Option<String>,
    #[serde(default)]
    command: Option<String>,
}

/// GET /sessions/{id}/stay-awake — current build-scoped stay-awake state (OT-05.15).
async fn get_session_stay_awake(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<StayAwakeResp>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Viewer).await?;
    let scope = ctx.manager().stay_awake_scope(&id);
    let keeps_awake = ctx.manager().has_build_stay_awake(&id);
    Ok(Json(StayAwakeResp { scope, keeps_awake }))
}

/// POST /sessions/{id}/stay-awake — arm or clear a build-scoped stay-awake hold (OT-05.15).
async fn set_session_stay_awake(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
    Json(req): Json<SetStayAwakeReq>,
) -> ApiResult<Json<StayAwakeResp>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Editor).await?;
    ensure_agent_may_control(auth.as_ref().map(|a| &a.0), &session)?;
    let scope = match req.mode.as_str() {
        "until_build_exits" => {
            let build_id = req
                .build_id
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("build-{}", uuid::Uuid::new_v4()));
            let command = req
                .command
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Current build".to_string());
            ctx.manager()
                .arm_stay_awake_until_build_exits(&id, build_id, command)
        }
        "off" => {
            ctx.manager().clear_stay_awake(&id);
            crate::session_p5::StayAwakeScope::Off
        }
        other => {
            return Err(ApiErr(Error::Invalid(format!(
                "unsupported stay-awake mode: {other}"
            ))));
        }
    };
    let keeps_awake = ctx.manager().has_build_stay_awake(&id);
    Ok(Json(StayAwakeResp { scope, keeps_awake }))
}

#[derive(serde::Deserialize)]
struct BuildExitReq {
    #[serde(default)]
    build_id: Option<String>,
    #[serde(default)]
    exit_code: i32,
}

#[derive(serde::Serialize)]
struct BuildExitResp {
    released: bool,
    scope: crate::session_p5::StayAwakeScope,
    keeps_awake: bool,
}

/// POST /sessions/{id}/stay-awake/build-exit — release build-scoped hold on exit (OT-05.15).
async fn release_session_build_stay_awake(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
    Json(req): Json<BuildExitReq>,
) -> ApiResult<Json<BuildExitResp>> {
    let session = ctx.manager().get(&id).await?;
    ensure_session_owner_or_admin(ctx.as_ref(), &user, &session, WorkspaceRole::Editor).await?;
    ensure_agent_may_control(auth.as_ref().map(|a| &a.0), &session)?;
    let released =
        ctx.manager()
            .release_stay_awake_on_build_exit(&id, req.build_id.as_deref(), req.exit_code);
    let scope = ctx.manager().stay_awake_scope(&id);
    let keeps_awake = ctx.manager().has_build_stay_awake(&id);
    Ok(Json(BuildExitResp {
        released,
        scope,
        keeps_awake,
    }))
}

/// Body for `POST /sessions/bulk`.
#[derive(serde::Deserialize)]
struct BulkSessionsReq {
    /// "archive" | "delete" | "kill".
    action: String,
    ids: Vec<Id>,
}

/// Per-id outcome of a bulk action.
#[derive(serde::Serialize)]
struct BulkSessionResult {
    id: Id,
    ok: bool,
    /// Set when `ok` is false: "forbidden", "not found", or the error message.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// POST /sessions/bulk — owner-scoped bulk archive/delete/kill. Non-owned ids
/// are SKIPPED (reported `ok:false, error:"forbidden"`) rather than failing
/// the whole batch, so "clean up my exited sessions" degrades gracefully for
/// non-admins. Capped to keep one request from tying up the manager.
async fn bulk_sessions(
    State(ctx): State<Arc<dyn SessionsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<BulkSessionsReq>,
) -> ApiResult<Json<Vec<BulkSessionResult>>> {
    const BULK_CAP: usize = 200;
    if !matches!(req.action.as_str(), "archive" | "delete" | "kill") {
        return Err(ApiErr(Error::Invalid(
            "action must be one of: archive, delete, kill".into(),
        )));
    }
    if req.ids.len() > BULK_CAP {
        return Err(ApiErr(Error::Invalid(format!(
            "at most {BULK_CAP} ids per bulk request"
        ))));
    }
    // `len()` is already rejected above BULK_CAP; the `min` keeps the bound
    // visible at the allocation itself.
    let mut out = Vec::with_capacity(req.ids.len().min(BULK_CAP));
    for id in req.ids {
        let outcome = async {
            let session = ctx.manager().get(&id).await?;
            ctx.roles()
                .check(&user, &session.workspace_id, WorkspaceRole::Editor)
                .await?;
            ctx.check_resource(&user, &session).await?;
            if !session_owner_or_admin(ctx.roles().as_ref(), &user, &session).await {
                return Err(Error::Forbidden("forbidden".into()));
            }
            agent_input_rule(
                auth.as_ref().and_then(|a| agent_session_of(&a.0)),
                &session.id,
                &session.meta,
                true,
            )?;
            match req.action.as_str() {
                "archive" => ctx.manager().archive(&id).await.map(|_| ()),
                "delete" => ctx.manager().remove(&id).await,
                _ => ctx.manager().kill_session(&id).await,
            }
        }
        .await;
        out.push(match outcome {
            Ok(()) => BulkSessionResult {
                id,
                ok: true,
                error: None,
            },
            Err(e) => {
                if matches!(e, Error::Internal(_)) {
                    tracing::error!(session_id = %id, "bulk session action failed: {e}");
                }
                BulkSessionResult {
                    id,
                    ok: false,
                    error: Some(e.public_message()),
                }
            }
        });
    }
    Ok(Json(out))
}

#[cfg(test)]
mod list_query_tests {
    use super::*;

    #[test]
    fn foreground_ids_and_sources_parse_into_the_filter() {
        let q = ListSessionsQuery {
            archived: Some(false),
            foreground: Some(true),
            with_sources: Some("channel, swarm,,".into()),
            ids: Some("a,b , c".into()),
            ..Default::default()
        };
        let f = q.into_filter().unwrap();
        assert_eq!(f.foreground, Some(true));
        assert_eq!(f.with_sources, vec!["channel", "swarm"]);
        assert_eq!(f.ids, Some(vec!["a".into(), "b".into(), "c".into()]));
        let empty = ListSessionsQuery {
            ids: Some(String::new()),
            ..Default::default()
        }
        .into_filter()
        .unwrap();
        assert_eq!(empty.ids, Some(vec![]), "ids= present but empty → no rows");
    }

    #[test]
    fn more_than_64_ids_is_rejected() {
        let ids = (0..65)
            .map(|i| format!("s{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let q = ListSessionsQuery {
            ids: Some(ids),
            ..Default::default()
        };
        assert!(matches!(q.into_filter(), Err(Error::Invalid(_))));
    }

    #[test]
    fn mcp_profiles_patch_is_a_person_s_call_and_well_formed() {
        use serde_json::json as j;
        assert!(check_mcp_profiles_patch(false, &j!(["database", "issues"])).is_ok());
        assert!(check_mcp_profiles_patch(false, &j!(null)).is_ok());
        // The session's own agent can't re-shape (or widen) its tool set.
        assert!(matches!(
            check_mcp_profiles_patch(true, &j!(["full"])),
            Err(Error::Forbidden(_))
        ));
        for bad in [
            j!("database"),
            j!([""]),
            j!(["a,b"]),
            j!([1]),
            j!(vec!["x"; 17]),
        ] {
            assert!(
                matches!(
                    check_mcp_profiles_patch(false, &bad),
                    Err(Error::Invalid(_))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn bulk_error_scrubs_internal_detail_and_strips_public_sentinel() {
        let secret = Error::Internal("/private/keychain/secret".into());
        assert!(!secret.public_message().contains("/private/keychain"));
        let public = Error::internal_public("safe message");
        assert_eq!(public.public_message(), "safe message");
        assert!(!public.public_message().contains('\0'));
    }

    #[tokio::test]
    async fn creator_removed_or_demoted_to_viewer_is_blocked_by_workspace_role_check() {
        use chrono::Utc;
        use otto_core::auth::BoxFuture;
        use otto_core::domain::{SessionKind, SessionStatus};

        struct FixedRole(Option<WorkspaceRole>);
        impl RoleChecker for FixedRole {
            fn check<'a>(
                &'a self,
                _user: &'a User,
                _ws: &'a Id,
                min_role: WorkspaceRole,
            ) -> BoxFuture<'a, otto_core::Result<()>> {
                let allowed = match (self.0, min_role) {
                    (None, _) => false,
                    (Some(WorkspaceRole::Viewer), WorkspaceRole::Viewer) => true,
                    (Some(WorkspaceRole::Viewer), _) => false,
                    (Some(WorkspaceRole::Editor), WorkspaceRole::Admin) => false,
                    (Some(WorkspaceRole::Editor), _) => true,
                    (Some(WorkspaceRole::Admin), _) => true,
                };
                Box::pin(async move {
                    if allowed {
                        Ok(())
                    } else {
                        Err(Error::Forbidden("workspace role".into()))
                    }
                })
            }
        }

        struct StubCtx {
            mgr: Arc<SessionManager>,
            roles: Arc<dyn RoleChecker>,
            workspaces: WorkspacesRepo,
        }
        impl SessionsCtx for StubCtx {
            fn manager(&self) -> &Arc<SessionManager> {
                &self.mgr
            }
            fn roles(&self) -> &Arc<dyn RoleChecker> {
                &self.roles
            }
            fn workspaces(&self) -> &WorkspacesRepo {
                &self.workspaces
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let (events, _rx) = tokio::sync::broadcast::channel(16);
        let mgr = Arc::new(SessionManager::new(
            otto_state::SessionsRepo::new(pool.clone()),
            events,
            crate::providers::ProviderRegistry::new(None),
        ));
        let user = User {
            id: "u1".into(),
            username: "alice".into(),
            display_name: "Alice".into(),
            is_root: false,
            disabled: false,
            created_at: Utc::now(),
        };
        let session = Session {
            id: "s1".into(),
            workspace_id: "ws1".into(),
            kind: SessionKind::Agent,
            provider: "claude".into(),
            title: "t".into(),
            status: SessionStatus::Exited,
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: "u1".into(),
            created_at: Utc::now(),
            last_active_at: Utc::now(),
            archived: false,
            meta: serde_json::json!({}),
        };

        // Removed creator (no workspace role) is rejected even for Viewer reads.
        let removed_ctx = StubCtx {
            mgr: mgr.clone(),
            roles: Arc::new(FixedRole(None)),
            workspaces: WorkspacesRepo::new(pool.clone()),
        };
        let err =
            ensure_session_owner_or_admin(&removed_ctx, &user, &session, WorkspaceRole::Viewer)
                .await
                .unwrap_err();
        assert_eq!(err.into_response().status(), StatusCode::FORBIDDEN);

        // Creator demoted to Viewer keeps read-only Viewer access, rejected on Editor mutations.
        let viewer_ctx = StubCtx {
            mgr,
            roles: Arc::new(FixedRole(Some(WorkspaceRole::Viewer))),
            workspaces: WorkspacesRepo::new(pool),
        };
        assert!(
            ensure_session_owner_or_admin(&viewer_ctx, &user, &session, WorkspaceRole::Viewer)
                .await
                .is_ok()
        );
        let err =
            ensure_session_owner_or_admin(&viewer_ctx, &user, &session, WorkspaceRole::Editor)
                .await
                .unwrap_err();
        assert_eq!(err.into_response().status(), StatusCode::FORBIDDEN);
    }
}
