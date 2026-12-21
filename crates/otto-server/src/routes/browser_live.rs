//! Remote live browser (daemon-owned Chromium) — REST + the viewer WebSocket.
//! Contract: `docs/contracts/api.md` "Browser — remote live view" and
//! `docs/contracts/ws.md` §1b. The engine itself is `otto_browser::live`;
//! this module is the HTTP/WS surface, the auth around it, and the
//! [`ServerLiveHooks`] that give the runtime the audit log, the event bus and
//! the MCP approvals queue.
//!
//! Auth, three layers:
//! - feature axis (`Feature::Browser`, `policy.rs`): status/list/get = View,
//!   open/close/nav/control/screenshot/selection = Edit, settings/install = Admin;
//! - workspace axis: every by-tab route loads the tab and checks the caller's
//!   role on ITS workspace (viewer to read, editor to act) — the IDOR guard;
//! - session axis: a live session is private to its owner — only the owner,
//!   a workspace Admin, or root may see / attach to / drive it (404 otherwise,
//!   so its existence doesn't leak). Only the owner may capture selected text.
//!
//! The WS route is root-mounted and self-authenticating (like `/ws/events`):
//! bearer via `Sec-WebSocket-Protocol: otto-bearer, <token>` (never `?token=`),
//! share-scoped and MCP-only tokens refused, and the grant re-checked every
//! 5 s off the socket loop.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{broadcast, mpsc};

use otto_browser::live::protocol::MAX_CLIENT_FRAME_BYTES;
use otto_browser::live::session::{validate_nav_url, PageSelection};
use otto_browser::live::{
    ClientMsg, ControlAction, ControllerKind, EmulationConfig, InstallJob, InstallState, LiveAudit,
    LiveError, LiveHooks, LiveRuntime, LiveSession, LiveSessionInfo, LiveSettingsPatch, NavAction,
    OpenParams, OutwardAction, ScreenshotRequest, ServerMsg, ViewerOut, Viewport,
    EPHEMERAL_PROFILE, SETTINGS_KEY,
};
use otto_core::api::Problem;
use otto_core::domain::{Capability, Feature, User, WorkspaceRole};
use otto_core::event::Event;
use otto_core::{Error, Id};
use otto_state::{AuditRepo, BrowserTab, GrantsRepo, NewApproval, NewAuditEntry, SettingsRepo};

use crate::auth::{require_ws_role, CurrentAuthContext, CurrentUser};
use crate::error::ApiError;
use crate::fast_routing::{get, post, put, FastRouter};
use crate::state::ServerCtx;

/// `/api/v1` routes (bearer-authenticated, feature-guarded).
pub fn routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/browser/live/status", get(status))
        .route("/browser/live/settings", put(put_settings))
        .route("/browser/live/install", post(install))
        .route("/workspaces/{wid}/browser/live", get(list_live))
        .route(
            "/workspaces/{wid}/browser/live/recovery",
            get(get_live_recovery).delete(clear_live_recovery),
        )
        .route(
            "/workspaces/{wid}/browser/live/contain",
            post(contain_live_scope),
        )
        .route(
            "/browser/tabs/{id}/live",
            get(get_live).post(open_live).delete(close_live),
        )
        .route("/browser/tabs/{id}/live/recover", post(recover_live))
        .route("/browser/tabs/{id}/live/nav", post(nav_live))
        .route("/browser/tabs/{id}/live/control", post(control_live))
        .route("/browser/tabs/{id}/live/selection", get(selection_live))
        .route("/browser/tabs/{id}/live/screenshot", post(screenshot_live))
        .route("/browser/tabs/{id}/live/emulate", post(emulate_live))
        .into_router()
}

/// Root-mounted viewer WebSocket (self-authenticating).
pub fn ws_router(ctx: ServerCtx) -> Router {
    FastRouter::new()
        .route("/ws/browser/{tab_id}/live", get(live_ws))
        .with_state(ctx)
}

// ---------------------------------------------------------------------------
// Hooks: audit log, event bus, MCP approvals
// ---------------------------------------------------------------------------

/// What the live runtime needs from the daemon. Holds only the pieces it
/// uses (no `ServerCtx`, which owns the runtime — no reference cycle).
pub struct ServerLiveHooks {
    pub pool: otto_state::DbPool,
    pub events: broadcast::Sender<Event>,
    pub mcp: Arc<otto_mcp::McpService>,
}

#[async_trait::async_trait]
impl LiveHooks for ServerLiveHooks {
    async fn audit(&self, e: LiveAudit) {
        let action = e.action;
        if let Err(err) = AuditRepo::new(self.pool.clone())
            .insert(NewAuditEntry {
                user_id: e.user_id,
                action: e.action.to_string(),
                target: Some(e.target),
                detail: Some(e.detail),
                ip: None,
            })
            .await
        {
            tracing::warn!(%action, "audit insert failed (best-effort): {err}");
        }
    }

    async fn tab_exists(&self, tab_id: &str) -> bool {
        otto_state::BrowserTabsRepo::new(self.pool.clone())
            .get(&tab_id.to_string())
            .await
            .is_ok_and(|tab| tab.is_some())
    }

    fn session_changed(&self, info: &LiveSessionInfo) {
        let _ = self.events.send(Event::BrowserLiveSessionUpdated {
            workspace_id: info.workspace_id.clone(),
            tab_id: info.tab_id.clone(),
            owner_id: info.owner_id.clone(),
            state: info.state.as_str().to_string(),
        });
    }

    fn install_progress(&self, job: &InstallJob) {
        let _ = self.events.send(Event::BrowserEngineInstallUpdated {
            build: job.build.as_str().to_string(),
            version: job.version.clone(),
            state: job.state.as_str().to_string(),
            received_bytes: job.received_bytes,
            total_bytes: job.total_bytes,
            error: job.error.clone(),
        });
    }

    async fn request_approval(&self, a: &OutwardAction) -> Result<String, String> {
        use std::fmt::Write as _;
        let mut detail = String::with_capacity(192);
        let _ = write!(
            detail,
            "An agent driving the remote browser wants to {} → {} (from {}",
            a.method, a.target_host, a.page_origin,
        );
        if !a.page_title.is_empty() {
            let cut = a
                .page_title
                .char_indices()
                .nth(120)
                .map_or(a.page_title.len(), |(i, _)| i);
            let _ = write!(detail, ", page \"{}\"", &a.page_title[..cut]);
        }
        detail.push_str("). Approving lets this one request go through.");
        if let Some(p) = &a.screenshot_path {
            let _ = write!(detail, "\nScreenshot before the action: {p}");
        }
        // Host/origin/method only — never a path, query or form body.
        let args = json!({
            "tab_id": a.tab_id,
            "method": a.method,
            "target_host": a.target_host,
            "page_origin": a.page_origin,
            "screenshot_path": a.screenshot_path,
        });
        let expires = chrono::Utc::now()
            + chrono::Duration::seconds(
                otto_browser::live::session::OUTWARD_APPROVAL_TIMEOUT.as_secs() as i64,
            );
        self.mcp
            .approvals()
            .create(NewApproval {
                workspace_id: Some(a.workspace_id.clone()),
                kind: "browser_action".into(),
                server_id: None,
                server_name: Some("otto".into()),
                tool: Some("otto.browser_live".into()),
                title: a.title(),
                detail: Some(detail),
                args_redacted_json: args.to_string(),
                args_hash: None,
                risk_label: Some("outward".into()),
                requested_by: Some(a.owner_id.clone()),
                requested_by_kind: Some("agent".into()),
                requested_by_session_id: None,
                expires_at: Some(expires.to_rfc3339()),
            })
            .await
            .map(|appr| appr.id)
            .map_err(|e| e.to_string())
    }

    async fn await_approval(&self, approval_id: &str, timeout: Duration) -> Option<bool> {
        let deadline = tokio::time::Instant::now() + timeout;
        let id: Id = approval_id.to_string();
        let mut events = self.events.subscribe();
        loop {
            if let Ok(a) = self.mcp.approvals().get(&id).await {
                match a.status.as_str() {
                    "approved" => {
                        // Single use: this approval covered exactly one request.
                        let _ = self.mcp.approvals().consume(&id).await;
                        return Some(true);
                    }
                    "denied" | "expired" | "cancelled" | "consumed" => return Some(false),
                    _ => {}
                }
            }
            loop {
                match tokio::time::timeout_at(deadline, events.recv()).await {
                    Ok(Ok(Event::McpApprovalChanged { approval_id, .. }))
                        if approval_id.as_ref().is_none_or(|changed| *changed == id) =>
                    {
                        break
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => break,
                    Ok(Ok(_)) => {}
                    _ => return None,
                }
            }
        }
    }
}

/// The daemon's live runtime (created on first use with the stored settings).
pub async fn runtime(ctx: &ServerCtx) -> Arc<LiveRuntime> {
    ctx.browser
        .live(|| async {
            let stored = SettingsRepo::new(ctx.pool.clone())
                .get(SETTINGS_KEY)
                .await
                .ok()
                .flatten();
            let hooks: Arc<dyn LiveHooks> = Arc::new(ServerLiveHooks {
                pool: ctx.pool.clone(),
                events: ctx.events.clone(),
                mcp: ctx.mcp.clone(),
            });
            (
                otto_browser::live::LiveSettings::from_stored(stored.as_ref()),
                hooks,
            )
        })
        .await
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

fn problem(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(Problem {
            code: code.to_string(),
            message: message.into(),
        }),
    )
        .into_response()
}

/// `LiveError` → HTTP (codes per the contract).
pub fn live_err(e: LiveError) -> Response {
    let msg = e.to_string();
    match e {
        LiveError::Unsupported => problem(StatusCode::BAD_REQUEST, "unsupported_platform", msg),
        LiveError::NotInstalled => problem(StatusCode::CONFLICT, "engine_not_installed", msg),
        LiveError::Invalid(_) => problem(StatusCode::BAD_REQUEST, "invalid", msg),
        LiveError::NotFound => problem(StatusCode::NOT_FOUND, "not_found", msg),
        LiveError::Conflict(_) => problem(StatusCode::CONFLICT, "conflict", msg),
        LiveError::TooMany(_) => problem(StatusCode::TOO_MANY_REQUESTS, "too_many_sessions", msg),
        LiveError::Engine(_) => problem(StatusCode::BAD_GATEWAY, "engine_unavailable", msg),
        LiveError::Blocked(_) => problem(StatusCode::BAD_REQUEST, "blocked", msg),
        LiveError::AgentPaused => problem(StatusCode::CONFLICT, "agent_paused", msg),
        LiveError::Timeout(_) => problem(StatusCode::BAD_GATEWAY, "timeout", msg),
    }
}

fn api(e: ApiError) -> Response {
    e.into_response()
}

fn not_found() -> Response {
    live_err(LiveError::NotFound)
}

// ---------------------------------------------------------------------------
// Access helpers
// ---------------------------------------------------------------------------

/// Owner, workspace Admin, or root.
pub async fn can_see(ctx: &ServerCtx, user: &User, owner_id: &str, workspace_id: &Id) -> bool {
    user.is_root
        || user.id == owner_id
        || ctx
            .roles
            .check(user, workspace_id, WorkspaceRole::Admin)
            .await
            .is_ok()
}

// The Err side is an early-return axum `Response` (the handler returns it as
// is); boxing it would only add an allocation on the error path.
#[allow(clippy::result_large_err)]
async fn load_tab(ctx: &ServerCtx, id: &Id) -> Result<BrowserTab, Response> {
    ctx.browser_tabs
        .get(id)
        .await
        .map_err(|e| api(ApiError(e)))?
        .ok_or_else(|| api(ApiError(Error::NotFound(format!("browser tab {id}")))))
}

/// The tab's session when it exists and `user` may see it.
// The Err side is an early-return axum `Response` (the handler returns it as
// is); boxing it would only add an allocation on the error path.
#[allow(clippy::result_large_err)]
async fn visible_session(
    ctx: &ServerCtx,
    user: &User,
    tab_id: &Id,
) -> Result<Arc<LiveSession>, Response> {
    let Some(rt) = ctx.browser.live_if_started() else {
        return Err(not_found());
    };
    let Some(s) = rt.session(tab_id) else {
        return Err(not_found());
    };
    if (s.headed() && !local_browser_peer())
        || !can_see(ctx, user, &s.owner_id, &s.workspace_id).await
    {
        return Err(not_found());
    }
    Ok(s)
}

fn local_browser_peer() -> bool {
    otto_core::auth::request_peer()
        .is_some_and(|peer| peer.kind == otto_core::peer::PeerKind::Local)
}

// ---------------------------------------------------------------------------
// Engine: status / settings / install
// ---------------------------------------------------------------------------

/// `GET /browser/live/status`
async fn status(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
) -> Response {
    let rt = runtime(&ctx).await;
    let mut status = rt.status().await;
    status.install_allowed = status.download_supported
        && crate::ui_bridge::is_human(&auth)
        && auth.device_id.is_none()
        && GrantsRepo::new(ctx.pool.clone())
            .capability_of(&auth.effective_user, Feature::Browser)
            .await
            .is_ok_and(|cap| cap >= Capability::Admin);
    Json(status).into_response()
}

/// `PUT /browser/live/settings` — partial `BrowserLiveSettings`.
async fn put_settings(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(patch): Json<LiveSettingsPatch>,
) -> Response {
    let rt = runtime(&ctx).await;
    let update = rt.lock_settings_update().await;
    let next = match rt.settings().patched(&patch) {
        Ok(s) => s,
        Err(m) => return problem(StatusCode::BAD_REQUEST, "invalid", m),
    };
    let value = serde_json::to_value(&next).unwrap_or_default();
    if let Err(e) = SettingsRepo::new(ctx.pool.clone())
        .put(SETTINGS_KEY, &value)
        .await
    {
        return api(ApiError(e));
    }
    rt.set_settings(next.clone());
    drop(update);
    ctx.audit(NewAuditEntry {
        user_id: Some(user.id.clone()),
        action: "browser.live.settings".into(),
        target: None,
        detail: Some(value),
        ip: None,
    })
    .await;
    Json(next).into_response()
}

#[derive(Deserialize, Default)]
struct InstallReq {
    #[serde(default)]
    build: Option<otto_browser::live::ChromeBuild>,
}

/// `POST /browser/live/install` — `{build?}`; the only way anything is
/// ever downloaded.
async fn install(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    body: Bytes,
) -> Response {
    let req: InstallReq = if body.iter().all(u8::is_ascii_whitespace) {
        InstallReq::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => return problem(StatusCode::BAD_REQUEST, "invalid", format!("bad body: {e}")),
        }
    };
    let rt = runtime(&ctx).await;
    let build = req.build.unwrap_or(rt.settings().build);
    match rt.start_install(build) {
        Ok(job) => {
            let already = job.state == InstallState::Installed;
            if !already {
                ctx.audit(NewAuditEntry {
                    user_id: Some(user.id.clone()),
                    action: "browser.engine.install".into(),
                    target: Some(build.as_str().to_string()),
                    detail: Some(json!({"version": job.version})),
                    ip: None,
                })
                .await;
            }
            let code = if already {
                StatusCode::OK
            } else {
                StatusCode::ACCEPTED
            };
            (code, Json(job)).into_response()
        }
        Err(e) => live_err(e),
    }
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

/// `GET /workspaces/{wid}/browser/live`
async fn list_live(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> Response {
    if let Err(e) = require_ws_role(&ctx, &user, &wid, WorkspaceRole::Viewer).await {
        return api(e);
    }
    let Some(rt) = ctx.browser.live_if_started() else {
        return Json(Vec::<LiveSessionInfo>::new()).into_response();
    };
    let sessions = rt.sessions_in(&wid);
    let mut out = Vec::with_capacity(sessions.len());
    for s in sessions {
        if can_see(&ctx, &user, &s.owner_id, &s.workspace_id).await {
            out.push(s.info());
        }
    }
    Json(out).into_response()
}

/// `GET /browser/tabs/{id}/live`
async fn get_live(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> Response {
    let tab = match load_tab(&ctx, &id).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    if let Err(e) = require_ws_role(&ctx, &user, &tab.workspace_id, WorkspaceRole::Viewer).await {
        return api(e);
    }
    match visible_session(&ctx, &user, &id).await {
        Ok(s) => Json(s.info()).into_response(),
        Err(r) => r,
    }
}

#[derive(Deserialize, Default)]
struct CreateLiveReq {
    #[serde(default)]
    engine: Option<String>,
    #[serde(default)]
    viewport: Option<Viewport>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

/// `POST /browser/tabs/{id}/live`
async fn open_live(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    body: Bytes,
) -> Response {
    let local_window =
        local_browser_peer() && auth.device_id.is_none() && crate::ui_bridge::is_human(&auth);
    let user = auth.effective_user;
    let req: CreateLiveReq = if body.iter().all(u8::is_ascii_whitespace) {
        CreateLiveReq::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => return problem(StatusCode::BAD_REQUEST, "invalid", format!("bad body: {e}")),
        }
    };
    match req.engine.as_deref() {
        None | Some("remote") => {}
        Some("native") => {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid",
                "a native (desktop webview) tab needs no daemon session",
            )
        }
        Some(other) => {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid",
                format!("unknown engine {other:?} (expected \"remote\")"),
            )
        }
    }
    let tab = match load_tab(&ctx, &id).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    if let Err(e) = require_ws_role(&ctx, &user, &tab.workspace_id, WorkspaceRole::Editor).await {
        return api(e);
    }
    let rt = runtime(&ctx).await;
    let reattach = rt
        .session(&tab.id)
        .is_some_and(|s| s.is_live() && s.owner_id == user.id);
    let candidate = req
        .url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .or_else(|| (!reattach && tab.url != "about:blank").then_some(tab.url.as_str()));
    let url = match candidate {
        Some(u) => match validate_nav_url(u, rt.settings().allow_local).await {
            Ok(u) => Some(u),
            Err(e) => return live_err(e),
        },
        None => None,
    };
    let params = OpenParams {
        tab_id: tab.id.clone(),
        workspace_id: tab.workspace_id.clone(),
        owner_id: user.id.clone(),
        profile: req.profile.unwrap_or_else(|| EPHEMERAL_PROFILE.to_string()),
        viewport: req.viewport.unwrap_or_default(),
        url,
    };
    let session = match rt.open_with_local_window(params, local_window).await {
        Ok((s, _created)) => s,
        Err(e) => return live_err(e),
    };
    if tab.mode != "live" {
        if let Err(e) = ctx.browser_tabs.set_mode(&tab.id, "live").await {
            tracing::warn!("browser live: could not flip tab {} to live: {e}", tab.id);
        } else if let Ok(Some(updated)) = ctx.browser_tabs.get(&tab.id).await {
            super::browser::publish_tab_updated(&ctx, &updated);
        }
    }
    Json(session.info()).into_response()
}

/// `DELETE /browser/tabs/{id}/live`
async fn close_live(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> Response {
    let tab = match load_tab(&ctx, &id).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    if let Err(e) = require_ws_role(&ctx, &user, &tab.workspace_id, WorkspaceRole::Editor).await {
        return api(e);
    }
    let Some(rt) = ctx.browser.live_if_started() else {
        return StatusCode::NO_CONTENT.into_response();
    };
    if let Some(s) = rt.session(&id) {
        if !can_see(&ctx, &user, &s.owner_id, &s.workspace_id).await {
            return not_found();
        }
        rt.close(&id, "closed").await;
    }
    StatusCode::NO_CONTENT.into_response()
}

/// `GET /workspaces/{wid}/browser/live/recovery` — crash-recovery plan strictly
/// scoped to `(wid, user.id)`, enriched with each tab's saved annotation IDs
/// (OT-23.03). Never auto-resubmits pending POST/mutating forms.
async fn get_live_recovery(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> Response {
    if let Err(e) = require_ws_role(&ctx, &user, &wid, WorkspaceRole::Viewer).await {
        return api(e);
    }
    let rt = runtime(&ctx).await;
    let mut plan = rt.recovery_plan(&wid, &user.id);
    if !plan.tabs.is_empty() {
        if let Ok(annotations) = ctx.browser_annotations.list(&wid).await {
            plan.include_annotations(&annotations);
        }
    }
    Json(plan).into_response()
}

/// `DELETE /workspaces/{wid}/browser/live/recovery` — dismiss pending crash
/// recovery snapshots for `(wid, user.id)`.
async fn clear_live_recovery(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> Response {
    if let Err(e) = require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await {
        return api(e);
    }
    let rt = runtime(&ctx).await;
    rt.recovery().clear_scope(&wid, &user.id);
    StatusCode::NO_CONTENT.into_response()
}

/// `POST /workspaces/{wid}/browser/live/contain` — tear down all live sessions
/// and processes scoped strictly to `(wid, user.id)` and drop identity-scoped
/// reader snapshots so switching workspaces/identities leaves zero residual
/// authenticated state (OT-23.02).
async fn contain_live_scope(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> Response {
    if let Err(e) = require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await {
        return api(e);
    }
    ctx.browser.invalidate_identity(&wid, &user.id);
    let closed_sessions = match ctx.browser.live_if_started() {
        Some(rt) => rt.clear_scope(&wid, &user.id).await,
        None => 0,
    };
    Json(json!({ "closed_sessions": closed_sessions })).into_response()
}

#[derive(Deserialize, Default)]
struct RecoverLiveReq {
    #[serde(default)]
    viewport: Option<Viewport>,
    #[serde(default)]
    profile: Option<String>,
}

/// `POST /browser/tabs/{id}/live/recover` — safely recover a crashed live tab
/// to its last safe `GET` URL while preserving marks and refusing to resubmit
/// any pending `POST`/mutating form (OT-23.03).
async fn recover_live(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    body: Bytes,
) -> Response {
    let local_window =
        local_browser_peer() && auth.device_id.is_none() && crate::ui_bridge::is_human(&auth);
    let user = auth.effective_user;
    let req: RecoverLiveReq = if body.iter().all(u8::is_ascii_whitespace) {
        RecoverLiveReq::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => return problem(StatusCode::BAD_REQUEST, "invalid", format!("bad body: {e}")),
        }
    };
    let tab = match load_tab(&ctx, &id).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    if let Err(e) = require_ws_role(&ctx, &user, &tab.workspace_id, WorkspaceRole::Editor).await {
        return api(e);
    }
    let rt = runtime(&ctx).await;
    let profile = req.profile.unwrap_or_else(|| EPHEMERAL_PROFILE.to_string());
    let viewport = req.viewport.unwrap_or_default();
    match rt
        .recover_tab(
            &tab.id,
            &tab.workspace_id,
            &user.id,
            profile,
            viewport,
            local_window,
        )
        .await
    {
        Ok((session, mut recovery)) => {
            if let Ok(annotations) = ctx.browser_annotations.list(&tab.workspace_id).await {
                recovery.include_annotations(&tab.id, &annotations);
            }
            Json(json!({
                "session": session.info(),
                "recovery": recovery,
            }))
            .into_response()
        }
        Err(e) => live_err(e),
    }
}

#[derive(Deserialize)]
struct NavReq {
    action: NavAction,
    #[serde(default)]
    url: Option<String>,
}

// The Err side is an early-return axum `Response` (the handler returns it as
// is); boxing it would only add an allocation on the error path.
#[allow(clippy::result_large_err)]
async fn editable_session(
    ctx: &ServerCtx,
    user: &User,
    id: &Id,
) -> Result<Arc<LiveSession>, Response> {
    let tab = load_tab(ctx, id).await?;
    require_ws_role(ctx, user, &tab.workspace_id, WorkspaceRole::Editor)
        .await
        .map_err(api)?;
    let s = visible_session(ctx, user, id).await?;
    if !s.is_live() || s.workspace_id != tab.workspace_id {
        return Err(not_found());
    }
    Ok(s)
}

#[allow(clippy::result_large_err)]
fn check_human_driver(controller: ControllerKind) -> Result<(), Response> {
    if controller == ControllerKind::Agent {
        return Err(problem(
            StatusCode::CONFLICT,
            "not_driver",
            "the agent is driving this tab — take over first",
        ));
    }
    Ok(())
}

/// `POST /browser/tabs/{id}/live/nav`
async fn nav_live(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<NavReq>,
) -> Response {
    let s = match editable_session(&ctx, &user, &id).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    // A person's REST navigation follows the same lock as their WS input.
    if let Err(r) = check_human_driver(s.controller()) {
        return r;
    }
    if let Err(e) = s.navigate(req.action, req.url).await {
        return live_err(e);
    }
    Json(s.info()).into_response()
}

#[derive(Deserialize)]
struct ControlReq {
    action: ControlAction,
}

/// `POST /browser/tabs/{id}/live/control`
async fn control_live(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<ControlReq>,
) -> Response {
    let s = match editable_session(&ctx, &user, &id).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    s.control(&user.id, req.action);
    Json(s.info()).into_response()
}

/// `GET /browser/tabs/{id}/live/selection` — capture the owner's selection
/// from the same session that passed the workspace and headed-window checks.
/// Admin visibility alone does not grant access to another person's selection.
async fn selection_live(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> Response {
    let result = match editable_session(&ctx, &user, &id).await {
        Ok(s) if s.owner_id == user.id => s.page_selection().await,
        Ok(_) => Err(LiveError::NotFound),
        Err(r) => return r,
    };
    selection_response(result)
}

fn selection_response(result: Result<PageSelection, LiveError>) -> Response {
    let response = match result {
        Ok(sel) if sel.text.trim().is_empty() => StatusCode::NO_CONTENT.into_response(),
        Ok(sel) => Json(sel).into_response(),
        Err(LiveError::NotFound) => not_found(),
        // CDP diagnostics may contain private page content.
        Err(_) => problem(
            StatusCode::BAD_GATEWAY,
            "engine_unavailable",
            "could not read the live selection",
        ),
    };
    ([(axum::http::header::CACHE_CONTROL, "no-store")], response).into_response()
}

/// `POST /browser/tabs/{id}/live/screenshot` — the image bytes.
async fn screenshot_live(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    body: Bytes,
) -> Response {
    let req: ScreenshotRequest = if body.iter().all(u8::is_ascii_whitespace) {
        ScreenshotRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => return problem(StatusCode::BAD_REQUEST, "invalid", format!("bad body: {e}")),
        }
    };
    let s = match editable_session(&ctx, &user, &id).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    match s.screenshot(&req).await {
        Ok(shot) => {
            let mut resp = (
                StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, shot.mime)],
                shot.bytes,
            )
                .into_response();
            if let Ok(v) = HeaderValue::from_str(&shot.url) {
                resp.headers_mut().insert("x-otto-page-url", v);
            }
            resp.headers_mut().insert(
                axum::http::header::CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            );
            resp
        }
        Err(e) => live_err(e),
    }
}

#[derive(Deserialize, Default)]
struct EmulateReq {
    #[serde(default)]
    viewport: Option<Viewport>,
    #[serde(default)]
    emulation: EmulationConfig,
}

/// `POST /browser/tabs/{id}/live/emulate` — apply device emulation & optional viewport.
async fn emulate_live(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<EmulateReq>,
) -> Response {
    let s = match editable_session(&ctx, &user, &id).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    if let Err(r) = check_human_driver(s.controller()) {
        return r;
    }
    match s.apply_emulation(req.viewport, req.emulation).await {
        Ok(info) => Json(info).into_response(),
        Err(e) => live_err(e),
    }
}

// ---------------------------------------------------------------------------
// Viewer WebSocket
// ---------------------------------------------------------------------------

/// What a viewer may do, decided at the upgrade and re-checked every 5 s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerGrant {
    /// Not allowed at all (→ refuse / close).
    Denied,
    Watch,
    Drive,
}

/// Pure grant rule: visibility (owner/admin/root) + Browser ≥ View to watch;
/// ws editor + Browser ≥ Edit to drive. Share-scoped / MCP-only tokens never.
pub fn viewer_grant(
    token_restricted: bool,
    visible: bool,
    capability: Capability,
    ws_editor: bool,
) -> ViewerGrant {
    if token_restricted || !visible || capability < Capability::View {
        return ViewerGrant::Denied;
    }
    if capability >= Capability::Edit && ws_editor {
        ViewerGrant::Drive
    } else {
        ViewerGrant::Watch
    }
}

async fn grant_for(
    ctx: &ServerCtx,
    token: &str,
    session: &LiveSession,
) -> (ViewerGrant, Option<User>) {
    let Ok(auth) = ctx.authenticator.authenticate(token).await else {
        return (ViewerGrant::Denied, None);
    };
    let restricted = auth.is_scoped() || auth.mcp_only;
    let user = auth.effective_user;
    let visible = ctx
        .roles
        .check(&user, &session.workspace_id, WorkspaceRole::Viewer)
        .await
        .is_ok()
        && can_see(ctx, &user, &session.owner_id, &session.workspace_id).await;
    let capability = GrantsRepo::new(ctx.pool.clone())
        .capability_of(&user, Feature::Browser)
        .await
        .unwrap_or(Capability::None);
    let ws_editor = ctx
        .roles
        .check(&user, &session.workspace_id, WorkspaceRole::Editor)
        .await
        .is_ok();
    (
        viewer_grant(restricted, visible, capability, ws_editor),
        Some(user),
    )
}

/// `GET /ws/browser/{tab_id}/live`
async fn live_ws(
    ws: WebSocketUpgrade,
    Path(tab_id): Path<String>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    State(ctx): State<ServerCtx>,
) -> Response {
    if let Some(origin) = headers.get(axum::http::header::ORIGIN) {
        let host = crate::host_guard::request_host_raw(&headers, &uri)
            .ok()
            .flatten();
        let allowed = origin.to_str().is_ok_and(|origin| {
            let same_authority = origin.split_once("://").is_some_and(|(scheme, authority)| {
                matches!(scheme, "http" | "https")
                    && host.is_some_and(|h| h.eq_ignore_ascii_case(authority))
            });
            same_authority
                || crate::is_allowed_origin_for(
                    origin,
                    host.map(crate::host_guard::host_cow).as_deref(),
                )
        });
        if !allowed {
            return problem(
                StatusCode::FORBIDDEN,
                "origin_denied",
                "Untrusted browser origin",
            );
        }
    }
    // Bearer only via the `otto-bearer` subprotocol; no `?token=` (S11-312).
    let Some(token) = crate::ws_events::token_from_subprotocol(&headers) else {
        return ApiError(Error::Unauthorized).into_response();
    };
    let Ok(auth) = ctx.authenticator.authenticate(&token).await else {
        return ApiError(Error::Unauthorized).into_response();
    };
    if auth.is_scoped() || auth.mcp_only {
        return ApiError(Error::Forbidden(
            "share-scoped and MCP-only tokens cannot open the live browser".into(),
        ))
        .into_response();
    }
    // A read-only agent session never drives a live tab.
    if let Err(e) = crate::feature_guard::root_route_gate(
        crate::feature_guard::RootRoute::BrowserLive,
        &auth,
        Some(&ctx.pool),
    )
    .await
    {
        return ApiError(e).into_response();
    }
    let Some(rt) = ctx.browser.live_if_started() else {
        return not_found();
    };
    let Some(session) = rt.session(&tab_id).filter(|s| s.is_live()) else {
        return not_found();
    };
    if session.headed() && (!local_browser_peer() || auth.device_id.is_some()) {
        return not_found();
    }
    let (grant, user) = grant_for(&ctx, &token, &session).await;
    let Some(user) = user else {
        return ApiError(Error::Unauthorized).into_response();
    };
    if grant == ViewerGrant::Denied {
        return not_found();
    }
    let upgrade = ws
        .max_message_size(MAX_CLIENT_FRAME_BYTES)
        .max_frame_size(MAX_CLIENT_FRAME_BYTES);
    let go = move |socket: WebSocket| serve_viewer(socket, ctx, token, user, session, grant);
    upgrade
        .protocols([crate::ws_events::BEARER_SUBPROTOCOL])
        .on_upgrade(go)
}

enum Recheck {
    Revoked,
    Grant(ViewerGrant),
}

const VIEWER_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

async fn serve_viewer(
    socket: WebSocket,
    ctx: ServerCtx,
    token: String,
    user: User,
    session: Arc<LiveSession>,
    grant: ViewerGrant,
) {
    let (mut sink, mut stream) = socket.split();
    let mut handle = match session.attach(&user.id, grant == ViewerGrant::Drive) {
        Ok(h) => h,
        Err(e) => {
            let _ = tokio::time::timeout(
                VIEWER_WRITE_TIMEOUT,
                sink.send(Message::Text(
                    ServerMsg::error("engine_unavailable", e.to_string())
                        .to_json()
                        .into(),
                )),
            )
            .await;
            return;
        }
    };

    // Input runs in order on its own task: a slow CDP input call (a page
    // stuck in a dialog) never stalls the outbound frame stream.
    let (in_tx, mut in_rx) = mpsc::channel::<(ClientMsg, tokio::sync::OwnedSemaphorePermit)>(16);
    let input_session = session.clone();
    let viewer_id = handle.id;
    let input_task = tokio::spawn(async move {
        while let Some((m, _admitted)) = in_rx.recv().await {
            input_session.handle_client(viewer_id, m).await;
        }
    });

    // Grant re-check every 5 s, off the socket loop.
    let (re_tx, mut re_rx) = mpsc::channel::<Recheck>(4);
    let re_ctx = ctx.clone();
    let re_session = session.clone();
    let re_token = token.clone();
    let recheck_task = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        tick.tick().await;
        loop {
            tick.tick().await;
            let (g, _) = grant_for(&re_ctx, &re_token, &re_session).await;
            let msg = if g == ViewerGrant::Denied {
                Recheck::Revoked
            } else {
                Recheck::Grant(g)
            };
            let stop = matches!(msg, Recheck::Revoked);
            if re_tx.send(msg).await.is_err() || stop {
                return;
            }
        }
    });

    let mut ping = tokio::time::interval(Duration::from_secs(30));
    ping.tick().await;
    let mut last_pong = tokio::time::Instant::now();
    let mut current = grant;
    let mut revoked = false;
    loop {
        let outgoing = tokio::select! {
            out = handle.recv() => match out {
                Some(ViewerOut::Text(t)) => Message::Text(t.into()),
                Some(ViewerOut::Frame(f)) => Message::Binary(f.as_ref().clone()),
                None => break,
            },
            incoming = stream.next() => match incoming {
                Some(Ok(Message::Text(t))) => match ClientMsg::parse(t.as_str()) {
                    Ok(m) if !m.is_drive() => { handle.handle(m).await; continue; }
                    Ok(m) => {
                        let motion = m.is_motion();
                        if let Some(permit) = handle.reserve_input(t.len()) {
                            if motion {
                                if in_tx.capacity() > 4 { let _ = in_tx.try_send((m, permit)); }
                                continue;
                            }
                            if matches!(tokio::time::timeout(Duration::from_millis(250), in_tx.send((m, permit))).await, Ok(Ok(()))) { continue; }
                        }
                        if motion { continue; }
                        Message::Text(ServerMsg::error("input_busy", "The browser input queue is busy. Try again.").to_json().into())
                    }
                    Err(e) => Message::Text(ServerMsg::error("bad_frame", e).to_json().into()),
                },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(Message::Pong(_))) => { last_pong = tokio::time::Instant::now(); continue; }
                Some(Ok(_)) => continue,
            },
            re = re_rx.recv() => match re {
                Some(Recheck::Revoked) | None => { revoked = true; break; }
                Some(Recheck::Grant(g)) => {
                    // A live socket's right only ever narrows (a regained
                    // Edit needs a reconnect), like the terminal stream.
                    if g == ViewerGrant::Watch && current == ViewerGrant::Drive {
                        current = g;
                        handle.set_can_drive(false);
                    }
                    continue;
                }
            },
            _ = ping.tick() => {
                if last_pong.elapsed() >= Duration::from_secs(60) || handle.stalled(Duration::from_secs(30)) {
                    break;
                }
                Message::Ping(Bytes::new())
            }
        };
        if !matches!(
            tokio::time::timeout(VIEWER_WRITE_TIMEOUT, sink.send(outgoing)).await,
            Ok(Ok(()))
        ) {
            break;
        }
    }
    input_task.abort();
    recheck_task.abort();
    drop(handle); // detaches the viewer (releases a human's control)
    if revoked {
        let _ = tokio::time::timeout(
            VIEWER_WRITE_TIMEOUT,
            sink.send(Message::Text(
                ServerMsg::Closed { reason: "revoked" }.to_json().into(),
            )),
        )
        .await;
    }
    let _ = tokio::time::timeout(VIEWER_WRITE_TIMEOUT, sink.send(Message::Close(None))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_grants() {
        use Capability::*;
        // Restricted tokens never, whatever else holds.
        assert_eq!(viewer_grant(true, true, Admin, true), ViewerGrant::Denied);
        // Not the owner / ws admin / root → invisible.
        assert_eq!(viewer_grant(false, false, Admin, true), ViewerGrant::Denied);
        // No Browser grant at all.
        assert_eq!(viewer_grant(false, true, None, true), ViewerGrant::Denied);
        // View grant, or not a ws editor → watch only.
        assert_eq!(viewer_grant(false, true, View, true), ViewerGrant::Watch);
        assert_eq!(viewer_grant(false, true, Edit, false), ViewerGrant::Watch);
        // Edit + editor → drive.
        assert_eq!(viewer_grant(false, true, Edit, true), ViewerGrant::Drive);
        assert_eq!(viewer_grant(false, true, Admin, true), ViewerGrant::Drive);
    }

    #[test]
    fn live_errors_map_to_contract_codes() {
        let s = |e| live_err(e).status();
        assert_eq!(s(LiveError::NotInstalled), StatusCode::CONFLICT);
        assert_eq!(s(LiveError::TooMany(6)), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(s(LiveError::NotFound), StatusCode::NOT_FOUND);
        assert_eq!(s(LiveError::Blocked("h".into())), StatusCode::BAD_REQUEST);
        assert_eq!(s(LiveError::Engine("x".into())), StatusCode::BAD_GATEWAY);
        assert_eq!(s(LiveError::Unsupported), StatusCode::BAD_REQUEST);
        assert_eq!(s(LiveError::AgentPaused), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn live_selection_is_uncached_and_empty_or_failed_reads_do_not_expose_the_page() {
        use http_body_util::BodyExt;
        let mut sel = PageSelection {
            url: "https://example.org/guide#step".into(),
            title: "Guide".into(),
            text: "selected passage".into(),
        };
        let resp = selection_response(Ok(sel.clone()));
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["cache-control"], "no-store");
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            value,
            json!({"text":"selected passage","title":"Guide","url":"https://example.org/guide#step"})
        );

        sel.text = "  ".into();
        let resp = selection_response(Ok(sel));
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        assert_eq!(resp.headers()["cache-control"], "no-store");
        assert!(resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .is_empty());

        let resp = selection_response(Err(LiveError::Engine("private document".into())));
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert!(!String::from_utf8_lossy(&body).contains("private document"));
    }

    #[tokio::test]
    async fn human_driver_check_rejects_agent_controller_with_409_not_driver() {
        use http_body_util::BodyExt;
        assert!(check_human_driver(ControllerKind::None).is_ok());
        assert!(check_human_driver(ControllerKind::Human).is_ok());
        let resp = check_human_driver(ControllerKind::Agent).unwrap_err();
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["code"], "not_driver");
    }
}
