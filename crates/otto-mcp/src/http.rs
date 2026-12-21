//! MCP Control Plane REST router. Nested under `/api/v1` by `otto-server`, which
//! supplies state via [`McpCtx`]. Feature-axis RBAC (`Feature::Mcp`) is enforced
//! centrally by `otto-server`'s policy guard; these handlers additionally enforce
//! **per-workspace** authorization on flat by-id routes (IDOR, design §14 F13) and
//! the **stdio-server = Admin** rule (RCE-as-daemon, §14 F10).

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{User, WorkspaceRole};
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id};
use otto_state::{DbPool, McpServerDetail, NewAllowlistEntry, NewPolicy, NewServerRow};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::service::{InvokeCtx, InvokeOutcome, McpService};
use crate::types::*;

#[path = "http_p5.rs"]
mod p5;

/// Server-side context required by the control-plane routes.
pub trait McpCtx: Send + Sync + 'static {
    fn mcp(&self) -> &Arc<McpService>;
    fn mcp_pool(&self) -> &DbPool;
    fn mcp_secrets(&self) -> &Arc<dyn SecretStore>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
}

impl McpCtx for Arc<dyn McpCtx> {
    fn mcp(&self) -> &Arc<McpService> {
        (**self).mcp()
    }
    fn mcp_pool(&self) -> &DbPool {
        (**self).mcp_pool()
    }
    fn mcp_secrets(&self) -> &Arc<dyn SecretStore> {
        (**self).mcp_secrets()
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        (**self).roles()
    }
}

/// Local problem mapper (orphan rule: can't impl `IntoResponse` for `Error`).
#[derive(Debug)]
pub struct ApiErr(pub Error);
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
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!("mcp internal error: {}", self.0);
        }
        (
            status,
            Json(Problem {
                code: self.0.code().to_string(),
                message: self.0.public_message(),
            }),
        )
            .into_response()
    }
}
type ApiResult<T> = std::result::Result<T, ApiErr>;

// ---- authz helpers --------------------------------------------------------

async fn require_ws(
    ctx: &dyn McpCtx,
    user: &User,
    ws: &Id,
    min: WorkspaceRole,
) -> Result<(), ApiErr> {
    ctx.roles().check(user, ws, min).await.map_err(ApiErr)
}

/// Feature availability, workspace membership and resource authority intersect.
/// Loads the live resource policy once and reuses it across both the `discover`
/// and target `operation` checks, returning `(policy, access)` so callers like
/// `get_server` / `list_tools` / `require_resource_in` never re-query the policy.
async fn require_resource_loaded(
    ctx: &dyn McpCtx,
    user: &User,
    server: &McpServerDetail,
    operation: &str,
    child: Option<&str>,
    legacy: WorkspaceRole,
) -> Result<
    (
        otto_core::access::AccessPolicy,
        crate::service::CallerAccess,
    ),
    ApiErr,
> {
    let policy = otto_state::ResourceAccessRepo::new(ctx.mcp_pool().clone())
        .get_live_policy(otto_core::access::ResourceKind::McpServer, &server.id)
        .await?;
    let min = if policy.mode == otto_core::access::AccessMode::Legacy {
        legacy
    } else {
        WorkspaceRole::Viewer
    };
    require_reach(ctx, user, server, operation, min).await?;
    let mut access = crate::service::CallerAccess::default();
    if operation == "discover" {
        let allowed = ctx
            .mcp()
            .resource_allowed_with(&mut access, &policy, server, user, &[("discover", child)])
            .await?[0];
        if !allowed {
            return Err(ApiErr(Error::NotFound("MCP server".into())));
        }
    } else {
        let verdicts = ctx
            .mcp()
            .resource_allowed_with(
                &mut access,
                &policy,
                server,
                user,
                &[("discover", child), (operation, child)],
            )
            .await?;
        if !verdicts[0] {
            return Err(ApiErr(Error::NotFound("MCP server".into())));
        }
        if !verdicts[1] {
            return Err(ApiErr(Error::Forbidden(
                "MCP resource operation denied".into(),
            )));
        }
    }
    Ok((policy, access))
}

async fn require_resource(
    ctx: &dyn McpCtx,
    user: &User,
    server: &McpServerDetail,
    operation: &str,
    child: Option<&str>,
    legacy: WorkspaceRole,
) -> Result<(), ApiErr> {
    require_resource_loaded(ctx, user, server, operation, child, legacy)
        .await
        .map(|_| ())
}

/// `min` role in a workspace that reaches `server`. Its settings
/// (`configure`) stay with its home workspace; using it is open to a member
/// of any workspace it is shared with (`otto_state::mcp_scope`: never
/// Scratch or an archived workspace).
async fn require_reach(
    ctx: &dyn McpCtx,
    user: &User,
    server: &McpServerDetail,
    operation: &str,
    min: WorkspaceRole,
) -> Result<(), ApiErr> {
    let home = require_ws(ctx, user, &server.workspace_id, min).await;
    if home.is_ok() || operation == "configure" || !server.is_shared() {
        return home;
    }
    for ws in ctx
        .mcp()
        .registry()
        .reach_workspaces(&server.id, &user.id)
        .await?
    {
        if require_ws(ctx, user, &ws, min).await.is_ok() {
            return Ok(());
        }
    }
    home
}

/// [`require_resource`] for a call made FROM workspace `ws` (its allowlist,
/// policies and audit apply): the server must be available there and the
/// caller hold the same role there.
async fn require_resource_in(
    ctx: &dyn McpCtx,
    user: &User,
    server: &McpServerDetail,
    ws: &Id,
    operation: &str,
    child: Option<&str>,
    legacy: WorkspaceRole,
) -> Result<(), ApiErr> {
    let (policy, _access) =
        require_resource_loaded(ctx, user, server, operation, child, legacy).await?;
    if *ws != server.workspace_id && !ctx.mcp().registry().is_available(&server.id, ws).await? {
        return Err(ApiErr(Error::Forbidden(
            "this MCP server is not available in that workspace".into(),
        )));
    }
    let min = if policy.mode == otto_core::access::AccessMode::Legacy {
        legacy
    } else {
        WorkspaceRole::Viewer
    };
    require_ws(ctx, user, ws, min).await
}

/// Redact sensitive server fields unless the caller can configure the server
/// under an already-loaded live policy, sharing the caller-level inputs across
/// the servers of one request.
async fn public_server_with(
    ctx: &dyn McpCtx,
    user: &User,
    mut server: McpServerDetail,
    policy: &otto_core::access::AccessPolicy,
    access: &mut crate::service::CallerAccess,
) -> Result<McpServerDetail, ApiErr> {
    // A member of a workspace the server was only shared with sees that it
    // exists and its tools, never its configuration (`require_reach`).
    let configurer = ctx
        .mcp()
        .member_of(access, user, &server.workspace_id)
        .await?
        && ctx
            .mcp()
            .resource_allowed_with(access, policy, &server, user, &[("configure", None)])
            .await?[0];
    if !configurer {
        server.shared_workspace_ids.clear();
        server.command.clear();
        server.args.clear();
        server.env.clear();
        server.url = None;
        server.headers.clear();
        server.secret_env_keys.clear();
        server.secret_header_keys.clear();
        server.has_secret = false;
        server.health_error = None;
        server.tools_count = ctx
            .mcp()
            .visible_tools_with(access, policy, &server, user)
            .await?
            .len() as i64;
    }
    Ok(server)
}

/// Per-request memo for [`visible_record_memo`]: a 200-row audit / approval /
/// stats page touches a handful of distinct servers and (server, tool) pairs,
/// so each server is loaded (row + live policy) once and each pair evaluated
/// once — not ~5–8 statements per ROW as before.
#[derive(Default)]
struct VisibilityMemo {
    /// `None` = the server (or its live policy) is gone ⇒ its rows are hidden.
    servers: std::collections::HashMap<
        String,
        Option<(otto_state::McpServerDetail, otto_core::access::AccessPolicy)>,
    >,
    verdicts: std::collections::HashMap<(String, Option<String>), bool>,
    /// The caller's capability / groups / workspace membership, read at most
    /// once per request under an Enforced policy (not per distinct pair).
    access: crate::service::CallerAccess,
}

/// Whether the caller may see a governance row tied to `server_id` / `tool`
/// (`discover` on the server / tool; a row with no server is visible).
/// Memoized per request through `memo`.
async fn visible_record_memo(
    ctx: &dyn McpCtx,
    user: &User,
    memo: &mut VisibilityMemo,
    server_id: Option<&String>,
    tool: Option<&str>,
) -> Result<bool, ApiErr> {
    let Some(id) = server_id else {
        return Ok(true);
    };
    let key = (id.clone(), tool.map(str::to_string));
    if let Some(v) = memo.verdicts.get(&key) {
        return Ok(*v);
    }
    if !memo.servers.contains_key(id) {
        let loaded = match ctx.mcp().registry().get(id).await {
            Ok(server) => match otto_state::ResourceAccessRepo::new(ctx.mcp_pool().clone())
                .get_live_policy(otto_core::access::ResourceKind::McpServer, id)
                .await
            {
                Ok(policy) => Some((server, policy)),
                Err(Error::NotFound(_)) => None,
                Err(e) => return Err(e.into()),
            },
            Err(Error::NotFound(_)) => None,
            Err(e) => return Err(e.into()),
        };
        memo.servers.insert(id.clone(), loaded);
    }
    let verdict = match memo.servers.get(id).and_then(Option::as_ref) {
        None => false,
        Some((server, policy)) => {
            ctx.mcp()
                .resource_allowed_with(
                    &mut memo.access,
                    policy,
                    server,
                    user,
                    &[("discover", tool)],
                )
                .await?[0]
        }
    };
    memo.verdicts.insert(key, verdict);
    Ok(verdict)
}

/// The workspaces a caller may see governance data for. `None` = all (root).
async fn accessible_ws(ctx: &dyn McpCtx, user: &User) -> Result<Option<Vec<String>>, ApiErr> {
    if user.is_root {
        return Ok(None);
    }
    let rows = sqlx::query_scalar::<_, String>(
        "SELECT workspace_id FROM workspace_members WHERE user_id = ?",
    )
    .bind(&user.id)
    .fetch_all(ctx.mcp_pool())
    .await
    .map_err(|e| ApiErr(Error::Internal(format!("accessible ws: {e}"))))?;
    Ok(Some(rows))
}

// ===========================================================================
// Router
// ===========================================================================

pub fn api_router(ctx: Arc<dyn McpCtx>) -> Router {
    Router::new()
        // registry (workspace-scoped collection)
        .route(
            "/workspaces/{wid}/mcp/servers",
            get(list_servers).post(create_server),
        )
        .route(
            "/mcp/servers/{id}",
            get(get_server).patch(update_server).delete(delete_server),
        )
        .route("/mcp/servers/{id}/health", post(health_server))
        .route("/mcp/servers/{id}/discover", post(discover_server))
        .route(
            "/mcp/servers/{id}/oauth",
            get(oauth_status).delete(oauth_sign_out),
        )
        .route("/mcp/servers/{id}/oauth/start", post(oauth_start))
        .route("/mcp/servers/{id}/tools", get(list_tools))
        .route(
            "/mcp/servers/{id}/capability-diffs",
            get(list_capability_diffs),
        )
        .route("/mcp/servers/{id}/tools/{name}/invoke", post(invoke_tool))
        .route("/mcp/tools/{tool_id}", patch(patch_tool))
        .route(
            "/mcp/tools/{tool_id}/capability-diff",
            get(get_tool_capability_diff),
        )
        // post-upgrade per-client verification (OT-24.01)
        .route("/mcp/clients/verification", get(list_client_verifications))
        .route("/mcp/clients/verify-all", post(verify_all_clients))
        .route("/mcp/clients/{id}/verify", post(verify_client))
        // allowlists
        .route(
            "/workspaces/{wid}/mcp/allowlist",
            get(get_allowlist).put(set_allowlist),
        )
        // policy-as-code
        .route("/mcp/policies", get(list_policies).post(create_policy))
        .route(
            "/mcp/policies/{id}",
            patch(update_policy).delete(delete_policy),
        )
        .route("/mcp/policies/export", get(export_policies))
        .route("/mcp/policies/import", post(import_policies))
        .route("/mcp/policies/evaluate", post(evaluate_policy))
        // approvals
        .route("/mcp/approvals", get(list_approvals))
        .route("/mcp/approvals/count", get(count_approvals))
        .route("/mcp/approvals/{id}/decide", post(decide_approval))
        // audit + stats
        .route("/mcp/audit", get(list_audit))
        .route("/mcp/stats", get(stats))
        .merge(p5::router())
        .merge(crate::profiles::routes::router())
        .with_state(ctx)
}

// ===========================================================================
// Registry handlers
// ===========================================================================

async fn batch_live_mcp_policies(
    pool: &DbPool,
    server_ids: &[Id],
) -> Result<std::collections::HashMap<Id, otto_core::access::AccessPolicy>, Error> {
    use otto_core::access::{AccessPolicy, ResourceKind};
    use sqlx::Row;

    let mut out = std::collections::HashMap::with_capacity(server_ids.len());
    if server_ids.is_empty() {
        return Ok(out);
    }
    for chunk in server_ids.chunks(500) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT m.id AS resource_id, p.revision AS revision, v.policy_json AS policy_json \
               FROM mcp_servers m \
               LEFT JOIN resource_access_policies p \
                 ON p.resource_kind = ",
        );
        qb.push_bind(ResourceKind::McpServer.as_str());
        qb.push(
            " AND p.resource_id = m.id \
               LEFT JOIN resource_access_policy_versions v \
                 ON v.resource_kind = p.resource_kind \
                AND v.resource_id = p.resource_id \
                AND v.revision = p.revision \
              WHERE m.id IN (",
        );
        {
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(id);
            }
        }
        qb.push(")");
        let rows = qb
            .build()
            .fetch_all(pool)
            .await
            .map_err(|e| Error::Internal(format!("batch live mcp policies: {e}")))?;
        for row in rows {
            let id: Id = row.get("resource_id");
            let revision: Option<i64> = row.get("revision");
            let json: Option<String> = row.get("policy_json");
            let policy = match (revision, json) {
                (None, _) => AccessPolicy::legacy(ResourceKind::McpServer, id.clone()),
                (Some(_), Some(json)) => serde_json::from_str(&json).map_err(|error| {
                    Error::Internal(format!("decode live resource access policy: {error}"))
                })?,
                (Some(revision), None) => {
                    return Err(Error::Internal(format!(
                        "live resource access policy version: revision {revision} missing"
                    )));
                }
            };
            out.insert(id, policy);
        }
    }
    Ok(out)
}

async fn list_servers(
    Path(wid): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<McpServerDetail>>> {
    require_ws(&ctx, &user, &wid, WorkspaceRole::Viewer).await?;
    let servers = ctx.mcp().registry().list_for_ws(&wid).await?;
    let server_ids: Vec<Id> = servers.iter().map(|s| s.id.clone()).collect();
    let policies = batch_live_mcp_policies(ctx.mcp_pool(), &server_ids).await?;
    let mut visible = Vec::with_capacity(servers.len());
    // Single batched live-policy read for all servers in the workspace; caller
    // capability / groups / membership cached in `access` across the list.
    let mut access = crate::service::CallerAccess::default();
    for server in servers {
        let Some(policy) = policies.get(&server.id) else {
            // Deleted between the list and this read: hidden, as before.
            continue;
        };
        if ctx
            .mcp()
            .resource_allowed_with(&mut access, policy, &server, &user, &[("discover", None)])
            .await?[0]
        {
            visible.push(public_server_with(&ctx, &user, server, policy, &mut access).await?);
        }
    }
    Ok(Json(visible))
}

async fn create_server(
    Path(wid): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<CreateServerReq>,
) -> ApiResult<Json<McpServerDetail>> {
    require_ws(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let transport = req.transport.clone();
    if !matches!(transport.as_str(), "stdio" | "http" | "sse") {
        return Err(ApiErr(Error::Invalid(
            "transport must be 'stdio', 'http' or 'sse'".into(),
        )));
    }
    // Root authority as exercised by this request: withheld from an agent
    // credential's write (S11-301 — the command is spawned unsandboxed).
    if !otto_core::auth::root_authority(&user) {
        return Err(ApiErr(Error::Forbidden(
            "only the owner can attach MCP credentials or commands".into(),
        )));
    }
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiErr(Error::Invalid(
            "server name must not be empty".into(),
        )));
    }
    if transport == "stdio" && req.command.trim().is_empty() {
        return Err(ApiErr(Error::Invalid(
            "stdio server requires a command".into(),
        )));
    }
    if transport != "stdio" && req.url.as_deref().unwrap_or("").trim().is_empty() {
        return Err(ApiErr(Error::Invalid(format!(
            "{transport} server requires a url"
        ))));
    }
    if let Some(msg) = crate::service::env_key_error(req.env.keys().chain(req.secret_env.keys())) {
        return Err(ApiErr(Error::Invalid(msg)));
    }
    let secret_env_keys: Vec<String> = req.secret_env.keys().cloned().collect();
    let secret_header_keys: Vec<String> = req.secret_headers.keys().cloned().collect();
    let server = ctx
        .mcp()
        .registry()
        .create(NewServerRow {
            workspace_id: wid,
            name: name.to_string(),
            transport,
            command: req.command.trim().to_string(),
            args: req.args,
            env: req.env,
            url: req.url,
            description: req.description,
            headers: req.headers,
            secret_ref: None,
            secret_env_keys: secret_env_keys.clone(),
            secret_header_keys: secret_header_keys.clone(),
            injection_risk: req.injection_risk,
            default_tool_access: req.default_tool_access,
            enabled: req.enabled,
            created_by: user.id.clone(),
        })
        .await
        .map_err(ApiErr)?;
    // Where else it is available (the owner check above covers sharing):
    // a bad workspace id leaves no half-created server behind.
    if req.all_workspaces || !req.shared_workspace_ids.is_empty() {
        let scoped = ctx
            .mcp()
            .registry()
            .set_scope(&server.id, req.all_workspaces, &req.shared_workspace_ids)
            .await;
        if let Err(e) = scoped {
            let _ = ctx.mcp().registry().delete(&server.id).await;
            return Err(ApiErr(e));
        }
    }
    // Persist secret values to the keychain (never to the row).
    if !req.secret_env.is_empty() || !req.secret_headers.is_empty() {
        let blob = json!({ "env": req.secret_env, "headers": req.secret_headers }).to_string();
        let sref = McpService::secret_ref(&server.id);
        otto_core::secrets::put_async(ctx.mcp_secrets(), &sref, &blob)
            .await
            .map_err(ApiErr)?;
        ctx.mcp()
            .registry()
            .set_secret_meta(
                &server.id,
                Some(&sref),
                &secret_env_keys,
                &secret_header_keys,
            )
            .await
            .map_err(ApiErr)?;
    }
    let operations: Vec<String> =
        otto_core::access::operations_for(otto_core::access::ResourceKind::McpServer)
            .iter()
            .map(|s| s.to_string())
            .collect();
    otto_state::ResourceAccessRepo::new(ctx.mcp_pool().clone())
        .initialize_owner_policy(
            otto_core::access::ResourceKind::McpServer,
            &server.id,
            &user.id,
            &operations,
            &[],
            &otto_core::access::AccessActor {
                real_user_id: user.id.clone(),
                effective_user_id: None,
            },
        )
        .await?;
    ctx.mcp().invalidate_alias_cache();
    ctx.mcp().config_revisions().record_config_change(
        "server_env_or_command",
        format!("Registered MCP server '{name}'"),
    );
    let _ = ctx
        .mcp()
        .mark_external_clients_needing_update(&format!("Registered MCP server '{name}'"))
        .await;
    ctx.mcp()
        .registry()
        .get(&server.id)
        .await
        .map(Json)
        .map_err(ApiErr)
}

async fn get_server(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    let (policy, mut access) = require_resource_loaded(
        &ctx,
        &user,
        &server,
        "discover",
        None,
        WorkspaceRole::Viewer,
    )
    .await?;
    let tools = ctx
        .mcp()
        .visible_tools_with(&mut access, &policy, &server, &user)
        .await
        .map_err(ApiErr)?;
    let isolation = ctx.mcp().server_isolation_status(&server.id);
    Ok(Json(json!({
        "server": public_server_with(&ctx, &user, server, &policy, &mut access).await?,
        "tools": tools,
        "isolation": isolation,
    })))
}

async fn update_server(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<UpdateServerReq>,
) -> ApiResult<Json<McpServerDetail>> {
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    require_resource(
        &ctx,
        &user,
        &server,
        "configure",
        None,
        WorkspaceRole::Editor,
    )
    .await?;
    if !otto_core::auth::root_authority(&user)
        && (req.command.as_ref().is_some_and(|v| v != &server.command)
            || req.args.as_ref().is_some_and(|v| v != &server.args)
            || req.env.as_ref().is_some_and(|v| v != &server.env)
            || req
                .url
                .as_ref()
                .is_some_and(|v| Some(v) != server.url.as_ref())
            || req.headers.as_ref().is_some_and(|v| v != &server.headers)
            || req.secret_env.is_some()
            || req.secret_headers.is_some())
    {
        return Err(ApiErr(Error::Forbidden(
            "only the owner can change MCP credentials or commands".into(),
        )));
    }
    // Native ⇄ governed: one row, one mode (`service_run_mode.rs`). Owner
    // only: either way the server's command runs on this Mac.
    let runs = req.runs.filter(|m| *m != crate::RunMode::of(&server));
    if runs.is_some() && !otto_core::auth::root_authority(&user) {
        return Err(ApiErr(Error::Forbidden(
            "only the owner can change how an MCP server runs".into(),
        )));
    }
    // Sharing hands the use of the server's credentials to other workspaces'
    // members: owner only, like the credentials themselves. "All" clears the
    // chosen workspaces.
    let all = req.all_workspaces.unwrap_or(server.all_workspaces);
    let mut shared = req
        .shared_workspace_ids
        .clone()
        .unwrap_or_else(|| server.shared_workspace_ids.clone());
    shared.retain(|w| !all && *w != server.workspace_id);
    shared.sort();
    shared.dedup();
    let rescope = all != server.all_workspaces || shared != server.shared_workspace_ids;
    if rescope && !otto_core::auth::root_authority(&user) {
        return Err(ApiErr(Error::Forbidden(
            "only the owner can change where an MCP server is available".into(),
        )));
    }
    // Only a governed server is shared (`otto_state::mcp_scope`).
    let governed = runs.map_or(server.managed, |m| m == crate::RunMode::Governed);
    if rescope && (all || !shared.is_empty()) && !governed {
        return Err(ApiErr(Error::Invalid(
            "a server that runs directly stays in its home workspace: run it through Otto first to share it".into(),
        )));
    }
    if rescope {
        ctx.mcp().registry().check_scope(&shared).await?;
    }
    // Only the maps this save supplies are checked: a stored key is never a
    // reason to refuse an unrelated edit. Everything is validated before the
    // first write.
    let supplied_env = req.env.iter().chain(req.secret_env.iter());
    if let Some(msg) = crate::service::env_key_error(supplied_env.flat_map(|m| m.keys())) {
        return Err(ApiErr(Error::Invalid(msg)));
    }
    if let Some(mode) = runs {
        let actor = otto_core::access::AccessActor {
            real_user_id: user.id.clone(),
            effective_user_id: None,
        };
        ctx.mcp().set_run_mode(&id, mode, &actor).await?;
    }
    // Each supplied map replaces that map; omitted maps retain their secrets.
    // Replacing both maps is also the recovery path for a missing/corrupt blob.
    // The per-server secret lock spans the read of the stored blob through
    // `set_secret_meta`: the workspace MCP-servers route writes the `env` half
    // of the same blob under it (CA-5-03).
    if req.secret_env.is_some() || req.secret_headers.is_some() {
        let _secrets_guard = ctx.mcp().lock_secrets(&id).await;
        // Re-read the row under the lock: `resolve_secrets` follows its
        // secret ref, which a concurrent writer may just have set.
        let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
        let (old_env, old_headers) = if req.secret_env.is_none() || req.secret_headers.is_none() {
            ctx.mcp().resolve_secrets(&server).await?
        } else {
            Default::default()
        };
        let env = req.secret_env.clone().unwrap_or(old_env);
        let headers = req.secret_headers.clone().unwrap_or(old_headers);
        let blob = json!({ "env": env, "headers": headers }).to_string();
        let sref = McpService::secret_ref(&id);
        otto_core::secrets::put_async(ctx.mcp_secrets(), &sref, &blob)
            .await
            .map_err(ApiErr)?;
        let ek: Vec<String> = env.keys().cloned().collect();
        let hk: Vec<String> = headers.keys().cloned().collect();
        ctx.mcp()
            .registry()
            .set_secret_meta(&id, Some(&sref), &ek, &hk)
            .await
            .map_err(ApiErr)?;
    }
    // Any edit (config, secrets, enabled) retires the pooled session.
    ctx.mcp().evict_client(&id);
    let updated = ctx
        .mcp()
        .registry()
        .update(
            &id,
            req.name.as_deref(),
            req.description.as_deref(),
            req.command.as_deref(),
            req.args.as_deref(),
            req.env.as_ref(),
            req.url.as_deref(),
            req.headers.as_ref(),
            req.injection_risk.as_deref(),
            req.default_tool_access.as_deref(),
            req.enabled,
        )
        .await
        .map_err(ApiErr)?;
    ctx.mcp().invalidate_alias_cache();
    let change_key = if req.runs.is_some() {
        "server_run_mode"
    } else {
        "server_env_or_command"
    };
    let change_summary = format!("Updated MCP server '{}'", updated.name);
    ctx.mcp()
        .config_revisions()
        .record_config_change(change_key, change_summary.clone());
    if req.runs.is_some() || req.command.is_some() || req.url.is_some() || req.args.is_some() {
        let _ = ctx
            .mcp()
            .mark_external_clients_needing_update(&change_summary)
            .await;
    }
    // After the fields (a name clash refuses both); the scope is validated.
    if rescope {
        return Ok(Json(
            ctx.mcp().registry().set_scope(&id, all, &shared).await?,
        ));
    }
    Ok(Json(updated))
}

async fn delete_server(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<StatusCode> {
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    require_resource(
        &ctx,
        &user,
        &server,
        "configure",
        None,
        WorkspaceRole::Editor,
    )
    .await?;
    // Best-effort secret cleanup (credentials and OAuth tokens).
    ctx.mcp().forget_server_secrets(&id).await;
    ctx.mcp().evict_client(&id);
    ctx.mcp().registry().delete(&id).await.map_err(ApiErr)?;
    ctx.mcp().invalidate_alias_cache();
    ctx.mcp().config_revisions().record_config_change(
        "server_env_or_command",
        format!("Removed MCP server '{}'", server.name),
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn health_server(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<McpServerDetail>> {
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    require_resource(
        &ctx,
        &user,
        &server,
        "configure",
        None,
        WorkspaceRole::Editor,
    )
    .await?;
    ctx.mcp().health_check(&id).await.map(Json).map_err(ApiErr)
}

/// Signing a server in (or out) is a person's own act at Otto on the Mac:
/// never an agent's or MCP credential, a share link, or a paired phone (the
/// browser opens where the person clicked, and the loopback redirect only
/// reaches this Mac).
fn require_person_at_the_mac(
    auth: &Option<Extension<otto_core::auth::AuthContext>>,
) -> Result<(), ApiErr> {
    let delegated = auth.as_ref().is_some_and(|a| {
        a.0.managed_session_id.is_some()
            || a.0.mcp_session_id.is_some()
            || a.0.mcp_only
            || a.0.mcp_scope.is_some()
            || a.0.is_scoped()
            || a.0.device_id.is_some()
    });
    if delegated || !otto_core::auth::request_is_person() {
        return Err(ApiErr(Error::Forbidden(
            "only a person in Otto on the Mac can sign a server in or out".into(),
        )));
    }
    Ok(())
}

#[derive(Deserialize, Default)]
struct OAuthStartReq {
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    client_secret: Option<String>,
}

/// `POST /mcp/servers/{id}/oauth/start` → the authorization URL to open in
/// the browser and its host (the UI confirms both first).
async fn oauth_start(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<otto_core::auth::AuthContext>>,
    body: Option<Json<OAuthStartReq>>,
) -> ApiResult<Json<Value>> {
    require_person_at_the_mac(&auth)?;
    // The browser's answer comes back to this Mac's loopback only.
    if otto_core::auth::request_peer().is_some_and(|p| p.kind != otto_core::peer::PeerKind::Local) {
        return Err(ApiErr(Error::Forbidden(
            "Sign in on the Mac: the sign-in answers on this Mac's loopback only".into(),
        )));
    }
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    require_resource(
        &ctx,
        &user,
        &server,
        "configure",
        None,
        WorkspaceRole::Editor,
    )
    .await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let manual = req
        .client_id
        .filter(|c| !c.trim().is_empty())
        .map(|c| (c, req.client_secret));
    let server_host = server
        .url
        .as_deref()
        .and_then(|u| reqwest::Url::parse(u).ok())
        .and_then(|u| u.host_str().map(str::to_string));
    let (url, host) = ctx
        .mcp()
        .oauth_start(&server, manual)
        .await
        .map_err(ApiErr)?;
    Ok(Json(
        json!({ "authorization_url": url, "authorization_host": host, "server": server.name, "server_host": server_host }),
    ))
}

async fn oauth_status(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<crate::service::oauth_state::OAuthStatus>> {
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    require_resource(
        &ctx,
        &user,
        &server,
        "discover",
        None,
        WorkspaceRole::Viewer,
    )
    .await?;
    let mut status = ctx.mcp().oauth_status(&id).await;
    // Like `public_server_with`: only a configurer sees where and why.
    let configurer = require_ws(&ctx, &user, &server.workspace_id, WorkspaceRole::Viewer)
        .await
        .is_ok()
        && ctx
            .mcp()
            .resource_allowed(&server, &user, "configure", None)
            .await?;
    if !configurer {
        status.auth_host = None;
        status.error = None;
    }
    Ok(Json(status))
}

async fn oauth_sign_out(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<otto_core::auth::AuthContext>>,
) -> ApiResult<StatusCode> {
    require_person_at_the_mac(&auth)?;
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    require_resource(
        &ctx,
        &user,
        &server,
        "configure",
        None,
        WorkspaceRole::Editor,
    )
    .await?;
    ctx.mcp().oauth_sign_out(&id).await.map_err(ApiErr)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn discover_server(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<otto_state::McpTool>>> {
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    require_resource(
        &ctx,
        &user,
        &server,
        "configure",
        None,
        WorkspaceRole::Editor,
    )
    .await?;
    ctx.mcp().discover(&id).await.map(Json).map_err(ApiErr)
}

async fn list_tools(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<otto_state::McpTool>>> {
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    let (policy, mut access) = require_resource_loaded(
        &ctx,
        &user,
        &server,
        "discover",
        None,
        WorkspaceRole::Viewer,
    )
    .await?;
    ctx.mcp()
        .visible_tools_with(&mut access, &policy, &server, &user)
        .await
        .map(Json)
        .map_err(ApiErr)
}

async fn patch_tool(
    Path(tool_id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<PatchToolReq>,
) -> ApiResult<Json<otto_state::McpTool>> {
    let tool = ctx.mcp().tools().get(&tool_id).await.map_err(ApiErr)?;
    let server = ctx
        .mcp()
        .registry()
        .get(&tool.server_id)
        .await
        .map_err(ApiErr)?;
    let has_pending_cap_diff = ctx
        .mcp()
        .capability_diff_for_tool(&server.id, &tool.name)
        .await
        .ok()
        .flatten()
        .is_some();
    let is_capability_approval = req.acknowledge == Some(true)
        && (has_pending_cap_diff
            || tool.changed_since_review
            || req.expected_capability_hash.is_some());
    // Capability expansion approval requires administrator authority (OT-24.02).
    let min_role = if is_capability_approval {
        WorkspaceRole::Admin
    } else {
        WorkspaceRole::Editor
    };
    require_resource(
        &ctx,
        &user,
        &server,
        "configure",
        Some(&tool.name),
        min_role,
    )
    .await?;
    if is_capability_approval {
        // Administrator authority is required in BOTH Legacy and Enforced modes (OT-24.02).
        require_ws(&ctx, &user, &server.workspace_id, WorkspaceRole::Admin).await?;
    }
    if req.acknowledge == Some(true) {
        // Validate hash binding and update reviewed capability baseline BEFORE
        // acknowledging the DB row so a stale approval leaves NEITHER baseline
        // mutated (OT-24.02).
        ctx.mcp()
            .acknowledge_tool_capability_checked(&tool, req.expected_capability_hash.as_deref())
            .await
            .map_err(ApiErr)?;
    }
    let patched = ctx
        .mcp()
        .tools()
        .patch(
            &tool_id,
            req.enabled,
            req.require_approval,
            req.risk_label.as_deref(),
            req.injection_risk.as_deref(),
        )
        .await
        .map_err(ApiErr)?;
    if req.enabled.is_some() || req.require_approval.is_some() {
        ctx.mcp().config_revisions().record_config_change(
            "tool_enabled",
            format!("Updated tool '{}' on '{}'", tool.name, server.name),
        );
    }
    if req.acknowledge != Some(true) {
        return Ok(Json(patched));
    }
    let acked = ctx
        .mcp()
        .tools()
        .acknowledge(&tool_id)
        .await
        .map_err(ApiErr)?;
    Ok(Json(acked))
}

async fn list_capability_diffs(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    require_resource(
        &ctx,
        &user,
        &server,
        "discover",
        None,
        WorkspaceRole::Viewer,
    )
    .await?;
    let diffs = ctx
        .mcp()
        .capability_diffs_for_server(&id)
        .await
        .map_err(ApiErr)?;
    Ok(Json(json!({
        "server_id": id,
        "pending_count": diffs.len(),
        "diffs": diffs,
    })))
}

async fn get_tool_capability_diff(
    Path(tool_id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let tool = ctx.mcp().tools().get(&tool_id).await.map_err(ApiErr)?;
    let server = ctx
        .mcp()
        .registry()
        .get(&tool.server_id)
        .await
        .map_err(ApiErr)?;
    require_resource(
        &ctx,
        &user,
        &server,
        "discover",
        Some(&tool.name),
        WorkspaceRole::Viewer,
    )
    .await?;
    ctx.mcp()
        .capability_review_detail(&tool)
        .await
        .map(Json)
        .map_err(ApiErr)
}

async fn list_client_verifications(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
) -> ApiResult<Json<crate::client_verify::ClientUpgradeSummary>> {
    ctx.mcp()
        .client_verifications_snapshot()
        .await
        .map(Json)
        .map_err(ApiErr)
}

async fn verify_all_clients(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
) -> ApiResult<Json<crate::client_verify::ClientUpgradeSummary>> {
    let snap = ctx
        .mcp()
        .client_verifications_snapshot()
        .await
        .map_err(ApiErr)?;
    let _ = ctx.mcp().persist_client_verifications().await;
    Ok(Json(snap))
}

async fn verify_client(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    body: Option<Json<VerifyClientReq>>,
) -> ApiResult<Json<crate::client_verify::ClientVerificationRecord>> {
    ctx.mcp()
        .ensure_client_inventory_loaded()
        .await
        .map_err(ApiErr)?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let tracker = ctx.mcp().client_verifier();
    if tracker.get(&id).is_none() {
        let transport = req
            .transport
            .as_deref()
            .map(crate::client_verify::ClientTransport::parse_loose)
            .unwrap_or(crate::client_verify::ClientTransport::DirectHttp);
        let client_name = req
            .client_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| id.clone());
        tracker.register_client(crate::client_verify::ClientIdentity {
            client_id: id.clone(),
            client_name,
            client_version: req.client_version.clone(),
            transport,
            peer_label: req.peer_label.clone(),
        });
    }
    let has_probe_fields = req.handshake_ok.is_some()
        || req.catalog_ok.is_some()
        || req.read_ok.is_some()
        || req.error.is_some();
    if has_probe_fields {
        let outcome = crate::client_verify::ClientProbeOutcome {
            handshake_ok: req.handshake_ok.unwrap_or(false),
            protocol_version: req.protocol_version,
            catalog_ok: req.catalog_ok.unwrap_or(false),
            catalog_tool_count: req.catalog_tool_count,
            read_ok: req.read_ok.unwrap_or(false),
            read_tool_name: req.read_tool_name,
            latency_ms: req.latency_ms,
            error: req.error,
        };
        let rec = tracker
            .apply_probe_outcome(&id, outcome)
            .ok_or_else(|| ApiErr(Error::NotFound("MCP client".into())))?;
        let _ = ctx.mcp().persist_client_verifications().await;
        return Ok(Json(rec));
    }
    let _ = ctx.mcp().persist_client_verifications().await;
    tracker
        .get(&id)
        .map(Json)
        .ok_or_else(|| ApiErr(Error::NotFound("MCP client".into())))
}

async fn invoke_tool(
    Path((id, name)): Path<(Id, String)>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    headers: axum::http::HeaderMap,
    Json(req): Json<InvokeReq>,
) -> ApiResult<Json<InvokeResp>> {
    let server = ctx.mcp().registry().get(&id).await.map_err(ApiErr)?;
    // Runs in the workspace the caller names (its allowlist, policies and
    // audit), which must reach the server; the home by default.
    let ws = req
        .workspace_id
        .clone()
        .unwrap_or_else(|| server.workspace_id.clone());
    require_resource_in(
        &ctx,
        &user,
        &server,
        &ws,
        "invoke",
        Some(&name),
        WorkspaceRole::Editor,
    )
    .await?;
    let client_transport = req
        .client_transport
        .as_deref()
        .or_else(|| {
            headers
                .get("x-otto-client-transport")
                .and_then(|v| v.to_str().ok())
        })
        .map(crate::client_verify::ClientTransport::parse_loose)
        .or_else(|| {
            otto_core::auth::request_peer().map(|p| {
                if p.kind == otto_core::peer::PeerKind::Local {
                    crate::client_verify::ClientTransport::DirectHttp
                } else {
                    crate::client_verify::ClientTransport::PairedRemote
                }
            })
        });
    let ictx = InvokeCtx {
        workspace_id: Some(ws),
        dry_run: req.dry_run,
        caller_user_id: Some(user.id.clone()),
        caller_kind: "ui".into(),
        direction: "outbound".into(),
        caller_session_id: None,
        client_transport,
    };
    let outcome = ctx
        .mcp()
        .invoke(&id, &name, &req.arguments, &ictx)
        .await
        .map_err(ApiErr)?;
    Ok(Json(outcome_to_resp(outcome)))
}

pub fn outcome_to_resp(outcome: InvokeOutcome) -> InvokeResp {
    match outcome {
        InvokeOutcome::Denied { reason } => InvokeResp {
            decision: "denied".into(),
            executed: false,
            dry_run: false,
            reason: Some(reason),
            approval_id: None,
            content: None,
            is_error: None,
            preview: None,
        },
        InvokeOutcome::Rejected { reason } => InvokeResp {
            decision: "rejected".into(),
            executed: false,
            dry_run: false,
            reason: Some(reason),
            approval_id: None,
            content: None,
            is_error: None,
            preview: None,
        },
        InvokeOutcome::Pending { approval_id, title } => InvokeResp {
            decision: "pending_approval".into(),
            executed: false,
            dry_run: false,
            reason: Some(format!("awaiting human approval: {title}")),
            approval_id: Some(approval_id),
            content: None,
            is_error: None,
            preview: None,
        },
        InvokeOutcome::DryRun { preview } => InvokeResp {
            decision: "dry_run".into(),
            executed: false,
            dry_run: true,
            reason: None,
            approval_id: None,
            content: None,
            is_error: None,
            preview: Some(preview),
        },
        InvokeOutcome::Executed { content, is_error } => InvokeResp {
            decision: "allowed".into(),
            executed: true,
            dry_run: false,
            reason: None,
            approval_id: None,
            content: Some(content),
            is_error: Some(is_error),
            preview: None,
        },
    }
}

// ===========================================================================
// Allowlist handlers
// ===========================================================================

async fn get_allowlist(
    Path(wid): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<otto_state::McpAllowlistEntry>>> {
    require_ws(&ctx, &user, &wid, WorkspaceRole::Viewer).await?;
    let mut visible = Vec::new();
    let mut memo = VisibilityMemo::default();
    for row in ctx.mcp().allowlist().list_for_ws(&wid).await? {
        if visible_record_memo(
            &ctx,
            &user,
            &mut memo,
            Some(&row.server_id),
            row.tool_name.as_deref(),
        )
        .await?
        {
            visible.push(row);
        }
    }
    Ok(Json(visible))
}

async fn set_allowlist(
    Path(wid): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<SetAllowlistReq>,
) -> ApiResult<StatusCode> {
    require_ws(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    // Every referenced server must belong to THIS workspace (no cross-ws allowlist).
    for e in &req.entries {
        let s = ctx
            .mcp()
            .registry()
            .get(&e.server_id)
            .await
            .map_err(ApiErr)?;
        if !ctx.mcp().registry().is_available(&s.id, &wid).await?
            || !ctx
                .mcp()
                .resource_allowed(&s, &user, "discover", e.tool_name.as_deref())
                .await?
        {
            return Err(ApiErr(Error::Invalid(format!(
                "server {} is not available in this workspace",
                e.server_id
            ))));
        }
        if e.mode != "allow" && e.mode != "deny" {
            return Err(ApiErr(Error::Invalid(
                "mode must be 'allow' or 'deny'".into(),
            )));
        }
    }
    let entries: Vec<NewAllowlistEntry> = req
        .entries
        .into_iter()
        .map(|e| NewAllowlistEntry {
            server_id: e.server_id,
            tool_name: e.tool_name,
            mode: e.mode,
        })
        .collect();
    ctx.mcp()
        .allowlist()
        .replace_for_ws(&wid, &entries, &user.id)
        .await
        .map_err(ApiErr)?;
    ctx.mcp().config_revisions().record_config_change(
        "workspace_allowlist",
        format!("Updated workspace '{wid}' allowlist"),
    );
    Ok(StatusCode::NO_CONTENT)
}

// ===========================================================================
// Policy handlers
// ===========================================================================

#[derive(Deserialize)]
struct PolicyListQuery {
    workspace_id: Option<String>,
}

/// Verify the caller is authorized to manage or view policies in `workspace_id`.
/// Global policies (`workspace_id == None`) require root for mutations.
async fn require_policy_scope(
    ctx: &dyn McpCtx,
    user: &User,
    workspace_id: Option<&Id>,
    min: WorkspaceRole,
) -> Result<(), ApiErr> {
    match workspace_id {
        Some(ws) => require_ws(ctx, user, ws, min).await,
        None if user.is_root => Ok(()),
        None => Err(ApiErr(Error::Forbidden(
            "global MCP policies require root".into(),
        ))),
    }
}

async fn audit_policy(
    ctx: &dyn McpCtx,
    user_id: &str,
    action: &str,
    target: Option<String>,
    detail: Option<Value>,
) {
    let _ = otto_state::AuditRepo::new(ctx.mcp_pool().clone())
        .insert(otto_state::NewAuditEntry {
            user_id: Some(user_id.to_string()),
            action: action.to_string(),
            target,
            detail,
            ip: None,
        })
        .await;
}

async fn filter_visible_policies(
    ctx: &dyn McpCtx,
    user: &User,
    policies: Vec<otto_state::McpPolicy>,
) -> Vec<otto_state::McpPolicy> {
    if user.is_root {
        return policies;
    }
    let mut allowed_ws = std::collections::HashMap::<String, bool>::new();
    let mut out = Vec::with_capacity(policies.len());
    for p in policies {
        let ok = match p.workspace_id.as_ref() {
            None => true,
            Some(ws) => {
                if let Some(&cached) = allowed_ws.get(ws) {
                    cached
                } else {
                    let v = ctx
                        .roles()
                        .check(user, ws, WorkspaceRole::Viewer)
                        .await
                        .is_ok();
                    allowed_ws.insert(ws.clone(), v);
                    v
                }
            }
        };
        if ok {
            out.push(p);
        }
    }
    out
}

async fn list_policies(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<PolicyListQuery>,
) -> ApiResult<Json<Vec<otto_state::McpPolicy>>> {
    if let Some(ws) = q.workspace_id.as_ref() {
        require_ws(&ctx, &user, ws, WorkspaceRole::Viewer).await?;
    }
    let rows = ctx
        .mcp()
        .policies()
        .list(q.workspace_id.as_ref())
        .await
        .map_err(ApiErr)?;
    Ok(Json(filter_visible_policies(&ctx, &user, rows).await))
}

async fn create_policy(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<CreatePolicyReq>,
) -> ApiResult<Json<otto_state::McpPolicy>> {
    require_policy_scope(&ctx, &user, req.workspace_id.as_ref(), WorkspaceRole::Admin).await?;
    validate_effect(&req.effect)?;
    let match_json = checked_match(req.match_json)?;
    let created = ctx
        .mcp()
        .policies()
        .create(NewPolicy {
            workspace_id: req.workspace_id,
            name: req.name,
            enabled: req.enabled,
            priority: req.priority,
            match_json,
            effect: req.effect,
            reason: req.reason,
            created_by: user.id.clone(),
        })
        .await
        .map_err(ApiErr)?;
    audit_policy(
        &ctx,
        &user.id,
        "mcp.policy.create",
        Some(created.id.clone()),
        Some(json!({
            "name": created.name,
            "workspace_id": created.workspace_id,
            "effect": created.effect,
        })),
    )
    .await;
    ctx.mcp()
        .config_revisions()
        .record_config_change("policy_rule", format!("Created policy '{}'", created.name));
    Ok(Json(created))
}

async fn update_policy(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<UpdatePolicyReq>,
) -> ApiResult<Json<otto_state::McpPolicy>> {
    let existing = ctx.mcp().policies().get(&id).await.map_err(ApiErr)?;
    require_policy_scope(
        &ctx,
        &user,
        existing.workspace_id.as_ref(),
        WorkspaceRole::Admin,
    )
    .await?;
    if let Some(e) = &req.effect {
        validate_effect(e)?;
    }
    let match_json = req.match_json.map(checked_match).transpose()?;
    let updated = ctx
        .mcp()
        .policies()
        .update(
            &id,
            req.name.as_deref(),
            req.enabled,
            req.priority,
            match_json.as_ref(),
            req.effect.as_deref(),
            req.reason.as_deref(),
        )
        .await
        .map_err(ApiErr)?;
    audit_policy(
        &ctx,
        &user.id,
        "mcp.policy.update",
        Some(updated.id.clone()),
        Some(json!({
            "name": updated.name,
            "workspace_id": updated.workspace_id,
            "effect": updated.effect,
            "enabled": updated.enabled,
        })),
    )
    .await;
    ctx.mcp()
        .config_revisions()
        .record_config_change("policy_rule", format!("Updated policy '{}'", updated.name));
    Ok(Json(updated))
}

async fn delete_policy(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<StatusCode> {
    let existing = ctx.mcp().policies().get(&id).await.map_err(ApiErr)?;
    require_policy_scope(
        &ctx,
        &user,
        existing.workspace_id.as_ref(),
        WorkspaceRole::Admin,
    )
    .await?;
    ctx.mcp().policies().delete(&id).await.map_err(ApiErr)?;
    audit_policy(
        &ctx,
        &user.id,
        "mcp.policy.delete",
        Some(id),
        Some(json!({
            "name": existing.name,
            "workspace_id": existing.workspace_id,
        })),
    )
    .await;
    ctx.mcp()
        .config_revisions()
        .record_config_change("policy_rule", format!("Deleted policy '{}'", existing.name));
    Ok(StatusCode::NO_CONTENT)
}

async fn export_policies(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let all = ctx.mcp().policies().list(None).await.map_err(ApiErr)?;
    let visible = filter_visible_policies(&ctx, &user, all).await;
    Ok(Json(json!({ "version": 1, "policies": visible })))
}

async fn import_policies(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<ImportPoliciesReq>,
) -> ApiResult<Json<Value>> {
    // Validate EVERY rule and workspace permission before touching the table,
    // then replace (only the scopes the import names) and insert in one
    // transaction: a bad or unauthorized row never leaves partial state.
    let mut rules = Vec::with_capacity(req.policies.len());
    for (i, p) in req.policies.into_iter().enumerate() {
        require_policy_scope(&ctx, &user, p.workspace_id.as_ref(), WorkspaceRole::Admin).await?;
        let bad = |msg: String| ApiErr(Error::Invalid(format!("policy #{}: {msg}", i + 1)));
        if validate_effect(&p.effect).is_err() {
            return Err(bad(format!("unknown effect {:?}", p.effect)));
        }
        let match_json = match_value(p.match_json).map_err(bad)?;
        rules.push(NewPolicy {
            workspace_id: p.workspace_id,
            name: p.name,
            enabled: p.enabled,
            priority: p.priority,
            match_json,
            effect: p.effect,
            reason: p.reason,
            created_by: user.id.clone(),
        });
    }
    let created = ctx
        .mcp()
        .policies()
        .import(&rules, req.replace)
        .await
        .map_err(ApiErr)?;
    audit_policy(
        &ctx,
        &user.id,
        "mcp.policy.import",
        None,
        Some(json!({ "imported": created, "replaced": req.replace })),
    )
    .await;
    Ok(Json(
        json!({ "imported": created, "replaced": req.replace }),
    ))
}

async fn evaluate_policy(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<EvaluateReq>,
) -> ApiResult<Json<Value>> {
    // Read-only preview; still confirm the caller can see the server's workspace.
    let server = ctx
        .mcp()
        .registry()
        .get(&req.server_id)
        .await
        .map_err(ApiErr)?;
    require_resource(
        &ctx,
        &user,
        &server,
        "discover",
        None,
        WorkspaceRole::Viewer,
    )
    .await?;
    if let Some(ws) = &req.workspace_id {
        require_ws(&ctx, &user, ws, WorkspaceRole::Viewer).await?;
    }
    ctx.mcp()
        .evaluate_preview(&req.server_id, &req.tool, req.workspace_id.as_deref())
        .await
        .map(Json)
        .map_err(ApiErr)
}

/// A rule's `match` as stored: absent/`null` means "every call" (`{}`);
/// anything else must pass [`crate::policy::validate_match`] (400).
fn checked_match(m: Value) -> Result<Value, ApiErr> {
    match_value(m).map_err(|e| ApiErr(Error::Invalid(e)))
}

fn match_value(m: Value) -> Result<Value, String> {
    let m = if m.is_null() { json!({}) } else { m };
    crate::policy::validate_match(&m)?;
    Ok(m)
}

fn validate_effect(effect: &str) -> Result<(), ApiErr> {
    match effect {
        "allow" | "deny" | "require_approval" | "require_dry_run" => Ok(()),
        _ => Err(ApiErr(Error::Invalid(
            "effect must be allow|deny|require_approval|require_dry_run".into(),
        ))),
    }
}

// ===========================================================================
// Approvals / audit / stats
// ===========================================================================

#[derive(Deserialize)]
struct ApprovalQuery {
    status: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
    before_created_at: Option<String>,
    before_id: Option<String>,
    #[serde(default)]
    paged: bool,
}

#[derive(serde::Serialize)]
struct ApprovalPage {
    rows: Vec<otto_state::McpApproval>,
    next_offset: i64,
    has_more: bool,
    next_cursor: Option<ApprovalCursor>,
}

#[derive(serde::Serialize)]
struct ApprovalCursor {
    before_created_at: String,
    before_id: String,
}

async fn list_approvals(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<ApprovalQuery>,
) -> ApiResult<Response> {
    let ws = accessible_ws(&ctx, &user).await?;
    let limit = q.limit.unwrap_or(200).clamp(1, 500);
    let mut cur_offset = q.offset.unwrap_or(0).max(0);
    let mut cursor = match (q.before_created_at, q.before_id) {
        (Some(before_created_at), Some(before_id)) => Some(ApprovalCursor {
            before_created_at,
            before_id,
        }),
        (None, None) => None,
        _ => {
            return Err(ApiErr(Error::Invalid(
                "both approval cursor fields are required".into(),
            )))
        }
    };
    let mut visible = Vec::new();
    let mut memo = VisibilityMemo::default();
    let mut has_more = false;
    const MAX_SCAN_BATCHES: usize = 10;
    for _ in 0..MAX_SCAN_BATCHES {
        let batch = ctx
            .mcp()
            .approvals()
            .list_page(
                ws.as_deref(),
                q.status.as_deref(),
                limit,
                cur_offset,
                cursor
                    .as_ref()
                    .map(|c| (c.before_created_at.as_str(), c.before_id.as_str())),
            )
            .await?;
        let batch_len = batch.len() as i64;
        has_more = batch_len >= limit;
        for (index, row) in batch.into_iter().enumerate() {
            cur_offset += 1;
            cursor = Some(ApprovalCursor {
                before_created_at: row.created_at.clone(),
                before_id: row.id.to_string(),
            });
            if visible_record_memo(
                &ctx,
                &user,
                &mut memo,
                row.server_id.as_ref(),
                row.tool.as_deref(),
            )
            .await?
            {
                visible.push(row);
                if visible.len() == limit as usize {
                    has_more |= index + 1 < batch_len as usize;
                    break;
                }
            }
        }
        if !has_more || visible.len() >= limit as usize {
            break;
        }
    }
    if q.paged {
        return Ok(Json(ApprovalPage {
            rows: visible,
            next_offset: cur_offset,
            has_more,
            next_cursor: if has_more { cursor } else { None },
        })
        .into_response());
    }
    Ok(Json(visible).into_response())
}

/// `GET /mcp/approvals/count?status=pending` → `{count}`: the badge number,
/// with exactly the visibility of `GET /mcp/approvals` (workspace scoping +
/// `discover` per (server, tool)), from one grouped count instead of 200
/// whole rows (perf2/10-mcp R7). Uncapped (the list stops at 200 rows).
async fn count_approvals(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<ApprovalQuery>,
) -> ApiResult<Json<Value>> {
    let ws = accessible_ws(&ctx, &user).await?;
    let mut memo = VisibilityMemo::default();
    let mut count = 0i64;
    for (server_id, tool, n) in ctx
        .mcp()
        .approvals()
        .count_by_server_tool(ws.as_deref(), q.status.as_deref())
        .await?
    {
        if visible_record_memo(&ctx, &user, &mut memo, server_id.as_ref(), tool.as_deref()).await? {
            count += n;
        }
    }
    Ok(Json(json!({ "count": count })))
}

async fn decide_approval(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<otto_core::auth::AuthContext>>,
    Json(req): Json<DecideReq>,
) -> ApiResult<Json<otto_state::McpApproval>> {
    // Deciding is a PERSON's act. An agent session's managed token (which
    // authorizes as its owner — often root), an internal/outward MCP token or
    // a share token must never decide an approval: otherwise the agent that
    // raised a request (agent-raised requests are exempt from approver ≠
    // requester, so the human owner can approve their own agent) could
    // approve itself. The owner signed in to Otto still decides normally.
    if auth.as_ref().is_some_and(|a| {
        a.0.managed_session_id.is_some()
            || a.0.mcp_session_id.is_some()
            || a.0.mcp_only
            || a.0.mcp_scope.is_some()
            || a.0.is_scoped()
    }) {
        return Err(Error::Forbidden(
            "approvals can only be decided by a person signed in to Otto — an agent session's \
             or MCP credential cannot approve requests"
                .into(),
        )
        .into());
    }
    let appr = ctx.mcp().approvals().get(&id).await.map_err(ApiErr)?;
    // Impersonation can't launder a self-approval: the REAL user behind an
    // impersonating token may not decide a request they themselves raised. A
    // request raised by that user's own agent is exempt, exactly as in the
    // repo's separation-of-duties check (`McpApproval::requester_may_decide`).
    if auth.as_ref().is_some_and(|a| {
        a.0.real_user.id != a.0.effective_user.id
            && appr.requested_by.as_ref() == Some(&a.0.real_user.id)
            && !appr.requester_may_decide()
    }) {
        return Err(
            Error::Forbidden("requester cannot approve through impersonation".into()).into(),
        );
    }
    // IDOR: the decider must have a role in the approval's workspace. For a
    // server-bound one that is the role `approve` needs THERE (an Enforced
    // grant suffices for a viewer, as in 0.5.1) — a shared server reaches
    // other workspaces, so reaching it from elsewhere isn't enough.
    match (&appr.server_id, &appr.workspace_id) {
        (Some(server_id), ws) => {
            let server = ctx.mcp().registry().get(server_id).await?;
            let ws = ws.clone().unwrap_or_else(|| server.workspace_id.clone());
            let tool = appr.tool.as_deref();
            require_resource_in(
                &ctx,
                &user,
                &server,
                &ws,
                "approve",
                tool,
                WorkspaceRole::Editor,
            )
            .await?;
        }
        (None, Some(ws)) => require_ws(&ctx, &user, ws, WorkspaceRole::Editor).await?,
        (None, None) => {}
    }
    // Repo enforces approver != requester (separation of duties).
    ctx.mcp()
        .approvals()
        .decide(&id, req.approved, &user.id, req.note.as_deref())
        .await
        .map(Json)
        .map_err(ApiErr)
}

#[derive(Deserialize)]
struct AuditQuery {
    rule_id: Option<String>,
    server_id: Option<String>,
    tool: Option<String>,
    decision: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
    /// `true` → the [`AuditPage`] envelope instead of the bare row array.
    #[serde(default)]
    paged: bool,
}

/// `GET /mcp/audit?paged=true`: one page of visible rows plus whether the
/// LEDGER has more. Rows are filtered by visibility AFTER the ledger read, so
/// a short (even empty) page doesn't mean the end — `has_more` is decided
/// from the raw read (S17-304).
#[derive(serde::Serialize)]
struct AuditPage {
    rows: Vec<otto_state::McpCallLogRow>,
    next_offset: i64,
    has_more: bool,
}

async fn list_audit(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Response> {
    let ws = accessible_ws(&ctx, &user).await?;
    // A non-root caller's workspace-less `otto.*` rows are their own only.
    let me = ws.as_ref().map(|_| user.id.clone());
    let query = otto_state::CallLogQuery {
        rule_id: q.rule_id,
        workspace_ids: ws,
        caller_user_id: me,
        server_id: q.server_id,
        tool: q.tool,
        decision: q.decision,
        limit: q.limit.unwrap_or(200),
        offset: q.offset.unwrap_or(0),
    };
    // The effective page size the ledger read applies (`CallLogRepo::list`).
    let limit = if query.limit <= 0 {
        200
    } else {
        query.limit.min(1000)
    };
    let mut cur_offset = query.offset.max(0);
    let mut visible = Vec::new();
    let mut memo = VisibilityMemo::default();
    let mut has_more = false;
    let max_batches = if q.paged { 10 } else { 1 };
    for _ in 0..max_batches {
        let mut page_query = query.clone();
        page_query.offset = cur_offset;
        let raw = ctx.mcp().call_log().list(&page_query).await?;
        let raw_len = raw.len() as i64;
        cur_offset += raw_len;
        let more_in_db = raw_len >= limit;
        for row in raw {
            if visible_record_memo(
                &ctx,
                &user,
                &mut memo,
                row.server_id.as_ref(),
                Some(&row.tool),
            )
            .await?
            {
                visible.push(row);
            }
        }
        has_more = more_in_db;
        if !more_in_db || !visible.is_empty() {
            break;
        }
    }
    if q.paged {
        return Ok(Json(AuditPage {
            rows: visible,
            next_offset: cur_offset,
            has_more,
        })
        .into_response());
    }
    Ok(Json(visible).into_response())
}

async fn stats(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<otto_state::McpToolStats>>> {
    let ws = accessible_ws(&ctx, &user).await?;
    let mut visible = Vec::new();
    let me = ws.as_ref().map(|_| user.id.as_str());
    let mut memo = VisibilityMemo::default();
    for row in ctx.mcp().call_log().stats(ws.as_deref(), me).await? {
        if visible_record_memo(
            &ctx,
            &user,
            &mut memo,
            row.server_id.as_ref(),
            Some(&row.tool),
        )
        .await?
        {
            visible.push(row);
        }
    }
    Ok(Json(visible))
}

#[cfg(test)]
mod policy_input_tests {
    use super::*;

    /// Create, update and import all store a rule's `match` through this: an
    /// absent match is "every call", a typo'd key is a 400 (it used to be
    /// ignored, which made the rule match every call).
    #[test]
    fn a_missing_match_means_every_call_and_a_typo_is_refused() {
        assert_eq!(match_value(Value::Null).unwrap(), json!({}));
        assert_eq!(
            match_value(json!({"tool": "delete_repo"})).unwrap(),
            json!({"tool": "delete_repo"})
        );
        assert!(match_value(json!({"tool_nam": "delete_repo"})).is_err());
        let err = checked_match(json!({"mutating": "yes"})).expect_err("400");
        assert!(matches!(err.0, Error::Invalid(_)));
    }

    #[tokio::test]
    async fn internal_errors_are_sanitized_in_http_500_responses() {
        let resp = ApiErr(Error::Internal(
            "sqlite path /Users/alice/otto.db locked".into(),
        ))
        .into_response();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], "internal");
        assert_eq!(body["message"], "internal server error");
        assert!(!body.to_string().contains("/Users/alice"));
    }
}
