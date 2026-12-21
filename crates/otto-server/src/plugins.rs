//! Runtime (out-of-process) custom plugins: supervisor + reverse-proxy + scoped
//! host-API + iframe asset server + management.
//!
//! A plugin is an external program (any language) under the plugins home with an
//! `otto-plugin.json` manifest. When **enabled**, Otto spawns it on a loopback
//! port and reverse-proxies `/api/v1/plugins/<slug>/*` to it (behind the auth +
//! RBAC feature-guard). The sidecar calls back into the token-authenticated host
//! API (`/api/v1/plugin-host/*`) for capabilities (repos, Jira creds, agents). Its
//! iframe UI is served from `/plugins/<slug>/ui/*`.
//!
//! Trust model: plugins are user-installed local processes with a scoped token to
//! the host API. Install is an admin action; plugins are disabled by default;
//! disable/remove kills the process. See docs/plugins/AUTHORING.md.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::{FromRequest, Path as AxPath, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use otto_core::auth::AuthUser;
use otto_core::domain::Capability;
use otto_core::Error;
use otto_plugins::manager::{
    evict_plugin_cache, load_manifest, plugin_allows_capability_live, resolve_plugin_asset,
    valid_slug, InstallOutcome, InstallReq, PluginAdminRow, PluginLogsResp, PluginNav,
    PLUGIN_UI_CSP,
};
pub use otto_plugins::manager::{
    PluginLogLine, PluginManager, PluginManifestFile, PluginRuntimeSnapshot,
};
use otto_plugins::transport::{
    execute_brokered_jira_request, split_plugin_path, validate_brokered_jira_path,
};
use otto_state::PluginRecord;

use crate::auth::{require_root, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::fast_routing::{any, delete, get, post, FastRouter};
use crate::state::ServerCtx;

// ===========================================================================
// Routers
// ===========================================================================

/// API routes (mounted under `/api/v1`, behind auth + feature-guard):
/// public list, the slug-gated reverse proxy, and the admin management surface.
pub fn api_routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/plugins", get(list_enabled))
        .route("/plugins/{slug}/restart", post(restart_plugin))
        .route("/plugins/{slug}/logs", get(plugin_logs))
        .route(
            "/plugins/{slug}/iframe-token",
            post(mint_iframe_token).get(mint_iframe_token),
        )
        .route("/plugins/{slug}", any(proxy))
        .route("/plugins/{slug}/{*rest}", any(proxy))
        .route("/plugin-admin", get(admin_list))
        .route("/plugin-admin/preview", post(install::<true>))
        .route("/plugin-admin/install", post(install::<false>))
        .route("/plugin-admin/{slug}/enable", post(enable))
        .route("/plugin-admin/{slug}/disable", post(disable))
        .route("/plugin-admin/{slug}/revoke", post(revoke_plugin_access))
        .route("/plugin-admin/{slug}", delete(remove))
        .into_router()
}

/// Scoped host API (merged into the PUBLIC routes — sidecar-token auth, NOT user
/// auth). Each handler validates the `OTTO_PLUGIN_TOKEN` bearer.
pub fn host_routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/plugin-host/repos", get(host_repos))
        .route("/plugin-host/jira/accounts", get(host_jira_accounts))
        .route("/plugin-host/jira/proxy", post(host_jira_proxy))
        .route("/plugin-host/jira/credentials", get(host_jira_credentials))
        .route("/plugin-host/agents/run", post(host_agents_run))
        // Read-only PRs as the root user (otto_git::serve_pr_read / PR_READ_PATHS).
        .route("/plugin-host/repos/{id}/prs", get(host_prs))
        .route("/plugin-host/repos/{id}/prs/{number}", get(host_prs))
        .route(
            "/plugin-host/repos/{id}/prs/{number}/commits",
            get(host_prs),
        )
        .route("/plugin-host/repos/{id}/prs/{number}/diff", get(host_prs))
        .into_router()
}

/// Root-mounted iframe asset server + isolated plugin-scoped proxy:
/// - `/plugins/{slug}/ui/{*path}` (public static assets)
/// - `/plugins/{slug}/api[/{*rest}]` (authenticated ONLY by a short-lived,
///   slug-bound `otto_pf_*` iframe token — never a master Otto bearer token).
pub fn asset_router(ctx: ServerCtx) -> Router {
    FastRouter::new()
        .route("/plugins/{slug}/ui", get(asset))
        // The iframe loads `…/ui/` (trailing slash, so relative asset URLs
        // resolve under it). `{*path}` does not match an empty tail in axum,
        // so without this explicit route the request would fall through to
        // the SPA fallback and the iframe would render Otto itself.
        .route("/plugins/{slug}/ui/", get(asset))
        .route("/plugins/{slug}/ui/{*path}", get(asset))
        .route("/plugins/{slug}/api", any(iframe_scoped_proxy))
        .route("/plugins/{slug}/api/{*rest}", any(iframe_scoped_proxy))
        .with_state(ctx)
}

// ===========================================================================
// Handlers — public list + reverse proxy
// ===========================================================================

/// `GET /api/v1/plugins` — enabled plugins (slug/name/icon) for the UI sidebar.
/// Any authed user; the UI filters by `canPlugin`. (Exempt in policy.)
async fn list_enabled(State(ctx): State<ServerCtx>) -> ApiResult<Json<Vec<PluginNav>>> {
    ctx.plugins
        .enabled_plugins()
        .await
        .map(Json)
        .map_err(ApiError)
}

/// Reverse-proxy `/api/v1/plugins/{slug}/*` to the sidecar. The auth +
/// feature-guard already authorized this (slug-keyed). Forwards method, query,
/// body, content-type, the caller identity (X-Otto-User) and the plugin's
/// own token (X-Otto-Plugin-Token: sidecars refuse requests without it).
async fn proxy(State(ctx): State<ServerCtx>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let Some((slug, rest)) = split_plugin_path(&path) else {
        return (StatusCode::BAD_REQUEST, "bad plugin path").into_response();
    };

    let user = req
        .extensions()
        .get::<AuthUser>()
        .map(|u| (u.0.id.clone(), u.0.display_name.clone()));
    ctx.plugins.forward_request(&slug, &rest, req, user).await
}

#[derive(Serialize)]
struct IframeTokenResp {
    token: String,
    slug: String,
    api_base: String,
    scope: &'static str,
    expires_at: String,
}

/// `POST|GET /api/v1/plugins/{slug}/iframe-token` — mint a short-lived,
/// single-plugin iframe token (`otto_pf_*`) so the plugin UI never receives
/// the user's master Otto bearer token (OT-24.27).
async fn mint_iframe_token(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<IframeTokenResp>> {
    if !valid_slug(&slug) {
        return Err(ApiError(Error::Invalid("invalid plugin slug".into())));
    }
    let rec = ctx
        .plugins
        .repo()
        .get(&slug)
        .await
        .map_err(ApiError)?
        .ok_or_else(|| ApiError(Error::NotFound(format!("plugin {slug}"))))?;
    if !rec.enabled {
        return Err(ApiError(Error::Forbidden(format!(
            "plugin '{slug}' is disabled"
        ))));
    }
    let can_edit = if user.is_root {
        true
    } else {
        let cap = otto_state::GrantsRepo::new(ctx.pool.clone())
            .capability_of_plugin(&user, &slug)
            .await
            .map_err(ApiError)?;
        if cap < Capability::View {
            return Err(ApiError(Error::Forbidden(format!(
                "requires plugin {slug}:view"
            ))));
        }
        cap >= Capability::Edit
    };
    let (token, expires_at) = ctx.plugins.mint_iframe_token(&slug, &user, can_edit);
    Ok(Json(IframeTokenResp {
        token,
        api_base: format!("/plugins/{slug}/api"),
        slug,
        scope: if can_edit { "edit" } else { "view" },
        expires_at: expires_at.to_rfc3339(),
    }))
}

/// Split `/plugins/<slug>/api[/<rest>]` for the isolated iframe proxy.
fn split_iframe_api_path(path: &str) -> Option<(String, String)> {
    let after = path.strip_prefix("/plugins/")?;
    let mut it = after.splitn(3, '/');
    let slug = it.next()?;
    let segment = it.next()?;
    if slug.is_empty() || !valid_slug(slug) || segment != "api" {
        return None;
    }
    let rest = it.next().unwrap_or("").to_string();
    Some((slug.to_string(), rest))
}

/// Root-mounted isolated iframe proxy (`/plugins/{slug}/api[/{*rest}]`).
/// Accepts ONLY short-lived `otto_pf_*` tokens minted for THIS `slug`,
/// rejects master bearer tokens and cross-plugin tokens, enforces read-only
/// scope for view-only users, and stops serving the instant the plugin is
/// disabled, stopped, or revoked (OT-24.27).
async fn iframe_scoped_proxy(State(ctx): State<ServerCtx>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let Some((slug, rest)) = split_iframe_api_path(&path) else {
        return (StatusCode::BAD_REQUEST, "bad plugin api path").into_response();
    };
    let token = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .unwrap_or("");
    let is_write = !matches!(
        req.method(),
        &axum::http::Method::GET | &axum::http::Method::HEAD | &axum::http::Method::OPTIONS
    );
    let session = match ctx.plugins.verify_iframe_token(&slug, token, is_write) {
        Ok(s) => s,
        Err(StatusCode::FORBIDDEN) => {
            return (
                StatusCode::FORBIDDEN,
                "plugin iframe token is read-only (view scope)",
            )
                .into_response()
        }
        Err(_) => {
            return (
                StatusCode::UNAUTHORIZED,
                "invalid or expired plugin iframe token",
            )
                .into_response()
        }
    };
    // Confirm the plugin is still enabled and running (live revocation).
    match ctx.plugins.repo().get(&slug).await {
        Ok(Some(rec)) if rec.enabled => {}
        _ => return (StatusCode::UNAUTHORIZED, "plugin is disabled").into_response(),
    }

    ctx.plugins
        .forward_request(
            &slug,
            &rest,
            req,
            Some((session.user_id, session.user_display_name)),
        )
        .await
}

// ===========================================================================
// Handlers — management (root only)
// ===========================================================================

/// `GET /api/v1/plugin-admin` — full installed-plugin list (admin).
async fn admin_list(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<PluginAdminRow>>> {
    require_root(&user)?;
    let rows = ctx.plugins.repo().list().await.map_err(ApiError)?;
    Ok(Json(
        rows.into_iter()
            .map(|record| PluginAdminRow::from_record(&ctx.plugins, record))
            .collect(),
    ))
}

#[derive(Deserialize)]
struct PluginLogsQuery {
    #[serde(default)]
    limit: Option<usize>,
}

/// `POST /api/v1/plugins/{slug}/restart` — stop & respawn an enabled plugin helper.
async fn restart_plugin(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<PluginAdminRow>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let management = ctx.plugins.manage().await;
    let rec = management.restart(&slug).await.map_err(ApiError)?;
    audit(&ctx, Some(&user), "plugin.restarted", &slug, None).await;
    Ok(Json(PluginAdminRow::from_record(&ctx.plugins, rec)))
}

/// `GET /api/v1/plugins/{slug}/logs?limit=200` — recent stdout/stderr ring buffer.
async fn plugin_logs(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    Query(q): Query<PluginLogsQuery>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<PluginLogsResp>> {
    require_root(&user)?;

    ctx.plugins
        .plugin_logs(slug, q.limit)
        .await
        .map(Json)
        .map_err(ApiError)
}

/// `POST /api/v1/plugin-admin/install` — install from a local path or git URL.
/// Copies/clones into the plugins home, reads the manifest, registers it (disabled).
async fn install<const PREVIEW: bool>(
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(req): Json<InstallReq>,
) -> ApiResult<Json<serde_json::Value>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let management = ctx.plugins.manage().await;

    match management
        .install::<PREVIEW>(&req)
        .await
        .map_err(ApiError)?
    {
        InstallOutcome::Preview(preview) => Ok(Json(preview)),
        InstallOutcome::Installed(rec) => {
            let detail = Some(serde_json::json!({ "source": req.source.trim() }));
            audit(&ctx, Some(&user), "plugin.installed", &rec.slug, detail).await;
            Ok(Json(serde_json::json!(rec)))
        }
    }
}

/// `POST /api/v1/plugin-admin/{slug}/enable` — enable + spawn.
async fn enable(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<PluginRecord>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let management = ctx.plugins.manage().await;
    let enabled = management.enable(&slug).await.map_err(ApiError)?;
    audit(&ctx, Some(&user), "plugin.enabled", &slug, None).await;
    Ok(Json(enabled))
}

/// `POST /api/v1/plugin-admin/{slug}/disable` — disable + stop.
async fn disable(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let management = ctx.plugins.manage().await;
    management.disable(&slug).await.map_err(ApiError)?;
    audit(&ctx, Some(&user), "plugin.disabled", &slug, None).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct RevokePluginReq {
    /// Specific capabilities to revoke live (or `["*"]` for all). When omitted,
    /// defaults to `["*"]` (revoke all capabilities).
    #[serde(default)]
    capabilities: Option<Vec<String>>,
    /// Also revoke every active iframe session token for this plugin (default: true).
    #[serde(default = "default_true")]
    revoke_iframe_sessions: bool,
}

fn default_true() -> bool {
    true
}

/// `POST /api/v1/plugin-admin/{slug}/revoke` — live capability and/or iframe
/// session revocation taking effect immediately without restarting the sidecar
/// (OT-24.27).
async fn revoke_plugin_access(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    body: Option<Json<RevokePluginReq>>,
) -> ApiResult<Json<serde_json::Value>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let _rec = ctx
        .plugins
        .repo()
        .get(&slug)
        .await
        .map_err(ApiError)?
        .ok_or_else(|| ApiError(Error::NotFound(format!("plugin {slug}"))))?;
    let req = body.map(|b| b.0).unwrap_or(RevokePluginReq {
        capabilities: None,
        revoke_iframe_sessions: true,
    });
    let caps = req.capabilities.unwrap_or_else(|| vec!["*".to_string()]);
    ctx.plugins.revoke_capabilities(&slug, caps.clone());
    evict_plugin_cache(&slug);
    let revoked_sessions = if req.revoke_iframe_sessions {
        ctx.plugins.revoke_iframe_tokens(&slug)
    } else {
        0
    };
    audit(
        &ctx,
        Some(&user),
        "plugin.access_revoked",
        &slug,
        Some(serde_json::json!({
            "capabilities": caps,
            "revoked_iframe_sessions": revoked_sessions,
        })),
    )
    .await;
    Ok(Json(serde_json::json!({
        "slug": slug,
        "revoked_capabilities": caps,
        "revoked_iframe_sessions": revoked_sessions,
    })))
}

/// `DELETE /api/v1/plugin-admin/{slug}` — stop + unregister (files are kept).
async fn remove(
    State(ctx): State<ServerCtx>,
    AxPath(slug): AxPath<String>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let management = ctx.plugins.manage().await;
    management.remove(&slug).await.map_err(ApiError)?;
    audit(&ctx, Some(&user), "plugin.removed", &slug, None).await;
    Ok(StatusCode::NO_CONTENT)
}

/// One plugin audit row (`user` is None for a sidecar's own host-API call).
async fn audit(
    ctx: &ServerCtx,
    user: Option<&otto_core::domain::User>,
    action: &str,
    slug: &str,
    detail: Option<serde_json::Value>,
) {
    let (user_id, target) = (user.map(|u| u.id.clone()), Some(slug.to_string()));
    let (action, ip) = (action.to_string(), None);
    let entry = otto_state::NewAuditEntry {
        user_id,
        action,
        target,
        detail,
        ip,
    };
    ctx.audit(entry).await;
}

// ===========================================================================
// Handlers — iframe assets (public static)
// ===========================================================================

#[derive(Deserialize)]
struct AssetPath {
    slug: String,
    #[serde(default)]
    path: String,
}

async fn asset(
    State(ctx): State<ServerCtx>,
    AxPath(p): AxPath<AssetPath>,
    headers: HeaderMap,
) -> Response {
    let rec = match ctx.plugins.repo().get(&p.slug).await {
        Ok(Some(r)) if r.enabled && r.ui_dir.is_some() => r,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let rel = if p.path.is_empty() {
        "index.html".to_owned()
    } else {
        p.path
    };
    let resolved = tokio::task::spawn_blocking(move || -> Result<(PathBuf, String), StatusCode> {
        let (c_target, meta) = resolve_plugin_asset(&rec, &rel)?;
        Ok((c_target, otto_sessions::host_util::file_etag(&meta)))
    })
    .await;
    let (c_target, etag) = match resolved {
        Ok(Ok(pair)) => pair,
        Ok(Err(status)) => return status.into_response(),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    if otto_sessions::host_util::etag_matches(&headers, &etag) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header("etag", &etag)
            .header("cache-control", "no-cache")
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::NOT_MODIFIED.into_response());
    }
    match tokio::fs::read(&c_target).await {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", mime_for(&c_target))
            .header("etag", &etag)
            .header("cache-control", "no-cache")
            .header("content-security-policy", PLUGIN_UI_CSP)
            .header("x-content-type-options", "nosniff")
            .header("referrer-policy", "no-referrer")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn mime_for(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

// ===========================================================================
// Handlers — scoped host API (sidecar-token auth)
// ===========================================================================

/// Authenticate a sidecar by its `Authorization: Bearer <OTTO_PLUGIN_TOKEN>`.
///
/// The error is BOXED because an `axum::Response` is ~128 bytes: returning one
/// by value would make every `Result` this produces that wide, on the success
/// path too (`clippy::result_large_err`). Callers unbox with `return *r`.
async fn auth_plugin(ctx: &ServerCtx, headers: &HeaderMap) -> Result<PluginRecord, Box<Response>> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if token.is_empty() {
        return Err(Box::new(
            (StatusCode::UNAUTHORIZED, "missing plugin token").into_response(),
        ));
    }
    // Prefer live ephemeral in-memory tokens minted per spawn.
    if let Some(slug) = ctx.plugins.slug_for_running_token(token) {
        return match ctx.plugins.repo().get(&slug).await {
            Ok(Some(rec)) if rec.enabled => Ok(rec),
            Ok(_) => Err(Box::new(
                (StatusCode::UNAUTHORIZED, "invalid plugin token").into_response(),
            )),
            Err(e) => {
                tracing::error!(plugin = %slug, "plugin auth lookup failed: {e}");
                Err(Box::new(
                    (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response(),
                ))
            }
        };
    }
    match ctx.plugins.repo().find_enabled_by_token(token).await {
        Ok(Some(rec)) => Ok(rec),
        Ok(None) => Err(Box::new(
            (StatusCode::UNAUTHORIZED, "invalid plugin token").into_response(),
        )),
        Err(e) => {
            tracing::error!("plugin token lookup failed: {e}");
            Err(Box::new(
                (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response(),
            ))
        }
    }
}

async fn require_capability(
    ctx: &ServerCtx,
    rec: &PluginRecord,
    capability: &str,
) -> Result<(), Box<Response>> {
    if plugin_allows_capability_live(&ctx.plugins, rec, capability) {
        return Ok(());
    }
    let revoked = ctx.plugins.is_capability_revoked(&rec.slug, capability);
    audit(
        ctx,
        None,
        "plugin.capability_denied",
        &rec.slug,
        Some(serde_json::json!({ "capability": capability, "revoked": revoked })),
    )
    .await;
    let msg = if revoked {
        format!(
            "capability '{capability}' for plugin '{}' has been revoked",
            rec.slug
        )
    } else {
        format!(
            "plugin '{}' does not declare capability '{capability}'",
            rec.slug
        )
    };
    Err(Box::new((StatusCode::FORBIDDEN, msg).into_response()))
}

#[derive(Serialize)]
struct HostRepo {
    id: String,
    name: String,
    path: String,
    remote_url: Option<String>,
}

async fn host_repos(State(ctx): State<ServerCtx>, headers: HeaderMap) -> Response {
    let rec = match auth_plugin(&ctx, &headers).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Err(r) = require_capability(&ctx, &rec, "repos:read").await {
        return *r;
    }
    match ctx.git_store.list_all_repos().await {
        Ok(repos) => Json(
            repos
                .into_iter()
                .map(|r| HostRepo {
                    id: r.id.to_string(),
                    name: r.name,
                    path: r.path,
                    remote_url: r.remote_url,
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => {
            tracing::error!(plugin = %rec.slug, "plugin host_repos failed: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response()
        }
    }
}

/// `GET /plugin-host/repos/{id}/prs…` (see `host_routes`).
async fn host_prs(State(ctx): State<ServerCtx>, req: Request) -> Response {
    let rec = match auth_plugin(&ctx, req.headers()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Err(r) = require_capability(&ctx, &rec, "repos:prs:read").await {
        return *r;
    }
    let root = otto_state::UsersRepo::new(ctx.pool.clone())
        .active_root()
        .await;
    otto_git::serve_pr_read(std::sync::Arc::new(ctx), root, "/plugin-host", req).await
}

#[derive(Serialize)]
struct HostJiraAccount {
    id: String,
    label: String,
    base_url: String,
    email: String,
}

async fn host_jira_accounts(State(ctx): State<ServerCtx>, headers: HeaderMap) -> Response {
    let rec = match auth_plugin(&ctx, &headers).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Err(r) = require_capability(&ctx, &rec, "jira:accounts:read").await {
        return *r;
    }
    match ctx.issues_store.list_all_accounts().await {
        // Jira accounts only — Linear accounts are excluded.
        Ok(accts) => Json(
            accts
                .into_iter()
                .filter(|a| a.provider == otto_core::domain::IssueProviderKind::Jira)
                .map(|a| HostJiraAccount {
                    id: a.id.to_string(),
                    label: a.label,
                    base_url: a.base_url,
                    email: a.email,
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => {
            tracing::error!(plugin = %rec.slug, "plugin host_jira_accounts failed: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response()
        }
    }
}

#[derive(Deserialize)]
struct JiraProxyReq {
    account: String,
    #[serde(default = "default_jira_method")]
    method: String,
    /// Relative Jira REST API path (must start with `/rest/`).
    path: String,
    #[serde(default)]
    query: HashMap<String, String>,
    #[serde(default)]
    body: Option<serde_json::Value>,
}

fn default_jira_method() -> String {
    "GET".into()
}

/// `POST /api/v1/plugin-host/jira/proxy` — brokered Jira REST proxy (OT-24.27).
/// Otto attaches the Jira account's Basic Auth header server-side, enforces
/// `jira:proxy:read` (GET only) vs `jira:proxy:write` (mutating), blocks
/// redirects/SSRF, and never hands the Jira API token to the plugin.
async fn host_jira_proxy(State(ctx): State<ServerCtx>, request: Request) -> Response {
    // Authenticate before extracting JSON, including empty and malformed requests.
    let rec = match auth_plugin(&ctx, request.headers()).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let Json(req) = match Json::<JiraProxyReq>::from_request(request, &ctx).await {
        Ok(body) => body,
        Err(rejection) => return rejection.into_response(),
    };
    let method = req.method.trim().to_ascii_uppercase();
    let required_cap = if method == "GET" {
        "jira:proxy:read"
    } else {
        "jira:proxy:write"
    };
    if let Err(r) = require_capability(&ctx, &rec, required_cap).await {
        return *r;
    }
    if let Err(msg) = validate_brokered_jira_path(&req.path) {
        return (StatusCode::BAD_REQUEST, msg).into_response();
    }
    let account = match ctx
        .issues_store
        .get_account(&otto_core::Id::from(req.account.as_str()))
        .await
    {
        Ok(a) => a,
        Err(_) => return (StatusCode::NOT_FOUND, "account not found").into_response(),
    };
    if account.provider != otto_core::domain::IssueProviderKind::Jira {
        return (StatusCode::NOT_FOUND, "not a Jira account").into_response();
    }
    let token = match otto_core::secrets::get_async(&ctx.secrets, &account.token_ref).await {
        Ok(Some(t)) => t,
        Ok(None) => return (StatusCode::NOT_FOUND, "token missing").into_response(),
        Err(e) => {
            tracing::error!(plugin = %rec.slug, account = %account.id, "plugin jira proxy secret read failed: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response();
        }
    };
    match execute_brokered_jira_request(
        &account.base_url,
        &account.email,
        &token,
        &method,
        &req.path,
        &req.query,
        req.body.as_ref(),
    )
    .await
    {
        Ok((status, content_type, body)) => {
            audit(
                &ctx,
                None,
                "plugin.jira_proxy",
                &rec.slug,
                Some(serde_json::json!({
                    "account_id": account.id,
                    "method": method,
                    "path": req.path,
                    "status": status,
                })),
            )
            .await;
            Json(serde_json::json!({
                "status": status,
                "content_type": content_type,
                "body": body,
            }))
            .into_response()
        }
        Err((status, msg)) => (status, msg).into_response(),
    }
}

#[derive(Deserialize)]
struct AccountQuery {
    account: String,
}

#[derive(Serialize)]
struct HostJiraCreds {
    base_url: String,
    email: String,
    token: String,
}

/// Returns the Jira credentials (incl. token) for an account. The plugin is
/// trusted user-installed code; the token never leaves the loopback host API,
/// and every access is recorded in the audit log.
async fn host_jira_credentials(
    State(ctx): State<ServerCtx>,
    headers: HeaderMap,
    Query(q): Query<AccountQuery>,
) -> Response {
    let rec = match auth_plugin(&ctx, &headers).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Err(r) = require_capability(&ctx, &rec, "jira:credentials").await {
        return *r;
    }
    let account = match ctx
        .issues_store
        .get_account(&otto_core::Id::from(q.account.as_str()))
        .await
    {
        Ok(a) => a,
        Err(_) => return (StatusCode::NOT_FOUND, "account not found").into_response(),
    };
    if account.provider != otto_core::domain::IssueProviderKind::Jira {
        return (StatusCode::NOT_FOUND, "not a Jira account").into_response();
    }
    let token = match otto_core::secrets::get_async(&ctx.secrets, &account.token_ref).await {
        Ok(Some(t)) => t,
        Ok(None) => return (StatusCode::NOT_FOUND, "token missing").into_response(),
        Err(e) => {
            tracing::error!(plugin = %rec.slug, account = %account.id, "plugin jira secret read failed: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response();
        }
    };
    audit(
        &ctx,
        None,
        "plugin.jira_credentials_read",
        &rec.slug,
        Some(serde_json::json!({ "account_id": account.id })),
    )
    .await;
    Json(HostJiraCreds {
        base_url: account.base_url,
        email: account.email,
        token,
    })
    .into_response()
}

#[derive(Deserialize)]
struct AgentRunReq {
    prompt: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    model: Option<String>,
    /// Agent CLI to run the prompt on: "claude" (default) uses the
    /// orchestrator's PTY driver; "codex" runs a headless `codex exec`. Lets
    /// plugins fan work out across every provider the user subscribes to.
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Serialize)]
struct AgentRunResp {
    text: String,
}

async fn host_agents_run(
    State(ctx): State<ServerCtx>,
    headers: HeaderMap,
    Json(req): Json<AgentRunReq>,
) -> Response {
    let rec = match auth_plugin(&ctx, &headers).await {
        Ok(rec) => rec,
        Err(r) => return *r,
    };
    if let Err(r) = require_capability(&ctx, &rec, "agents:run").await {
        return *r;
    }
    // The prompt carries text the plugin collected (Jira, git…): untrusted,
    // tool-less turn unless the manifest opts into `agent_tools` (then only
    // in the plugin's data dir or a registered repo). See otto-orchestrator.
    let tools = load_manifest(Path::new(&rec.source)).is_ok_and(|m| m.agent_tools);
    let repos = if tools {
        ctx.git_store.list_all_repos().await.unwrap_or_default()
    } else {
        Vec::new()
    };
    let repos: Vec<String> = repos.into_iter().map(|r| r.path).collect();
    let data_dir = ctx.plugins.plugin_data_dir(&rec.slug);
    let scope = match otto_orchestrator::plugin_agent::plugin_agent_scope(
        tools,
        req.cwd.as_deref(),
        &data_dir,
        &repos,
        std::env::current_dir().ok().as_deref(),
    ) {
        Ok(scope) => scope,
        Err(e) => return (StatusCode::BAD_REQUEST, e).into_response(),
    };
    // No workspace context here (plugins are host-scoped), so resolve the default
    // agent through the global `default_provider` setting, else "claude".
    let provider = ctx
        .resolve_provider_or_fallback(None, req.provider.as_deref(), "plugins.host_agents_run")
        .await;
    let cwd = scope.cwd().map(|d| d.to_string_lossy().to_string());
    let detail = serde_json::json!({ "provider": provider, "agent_tools": tools, "cwd": cwd, "prompt_chars": req.prompt.len() });
    audit(&ctx, None, "plugin.agent_run", &rec.slug, Some(detail)).await;
    let run =
        ctx.orchestrator
            .run_plugin_agent(&provider, &req.prompt, req.model.as_deref(), &scope);
    match run.await {
        Ok(text) => Json(AgentRunResp { text }).into_response(),
        Err(e) => ApiError(e).into_response(),
    }
}

pub(crate) use otto_core::paths::copy_dir;
