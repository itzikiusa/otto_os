//! Pass 5 MCP Control Plane REST endpoints (OT-24.04 .. OT-24.25, OT-24.28, OT-24.29).
//!
//! Merged into [`super::api_router`], reusing the exact same per-workspace and
//! per-resource authorization helpers (`require_ws`, `require_resource`,
//! `accessible_ws`, `visible_record_memo`).

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::auth::AuthUser;
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use otto_state::SettingsRepo;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    accessible_ws, require_resource, require_ws, visible_record_memo, ApiErr, ApiResult, McpCtx,
    VisibilityMemo,
};
use crate::catalog_ops::{
    compare_direct_and_governed_catalogs, detect_server_alias_conflicts,
    explain_workspace_visibility_with_access, validate_saved_arguments, CatalogToolEntry,
};
use crate::client_verify::ClientTransport;
use crate::diagnostics::{
    build_scrubbed_support_export, compute_tail_latency_stats, summarize_authz_failures,
};
use crate::policy::{self, Effect, PolicyCtx};
use crate::session_control::{
    control_plane_settings_matrix, diagnose_client_connectivity, load_external_inventory,
    preview_paired_cert_rotation_full, save_external_inventory, ConnectivitySignal,
};

pub(super) fn router() -> Router<Arc<dyn McpCtx>> {
    Router::new()
        // OT-24.04: workspace tool visibility explanation
        .route(
            "/mcp/servers/{id}/tools/{name}/visibility",
            get(tool_visibility),
        )
        // OT-24.05: direct vs governed catalog migration diff
        .route("/mcp/servers/{id}/catalog-compare", post(compare_catalogs))
        // OT-24.06: schema provenance (server version per schema)
        .route(
            "/mcp/servers/{id}/schema-provenance",
            get(schema_provenance),
        )
        // OT-24.07: validate saved tool args against refreshed schema
        .route(
            "/mcp/servers/{id}/tools/{name}/validate-args",
            post(validate_args),
        )
        // OT-24.13: conflicting server aliases
        .route("/mcp/servers/alias-conflicts", get(alias_conflicts))
        // OT-24.28: turn-boundary catalog refresh queue
        .route(
            "/mcp/catalog/refresh-queue",
            get(get_refresh_queue).post(queue_refresh),
        )
        .route(
            "/mcp/catalog/refresh-queue/boundary",
            post(notify_turn_boundary),
        )
        // OT-24.08, OT-24.15, OT-24.24, OT-24.25, OT-24.29: diagnostics
        .route("/mcp/diagnostics/latency", get(latency_breakdown))
        .route("/mcp/diagnostics/authz-failures", get(authz_failures))
        .route("/mcp/diagnostics/costs", get(discovery_vs_invoke_costs))
        .route("/mcp/diagnostics/tail-latency", get(tail_latency))
        .route(
            "/mcp/audit/{id}/support-export",
            get(support_export_for_audit_row),
        )
        // OT-24.12, OT-24.14, OT-24.20..23: session & client control
        .route("/mcp/settings/session-impact", get(settings_session_impact))
        .route("/mcp/sessions/stale-revisions", get(stale_sessions))
        .route("/mcp/sessions/{id}/retire", post(retire_session))
        .route("/mcp/clients/transport-health", get(transport_health))
        .route(
            "/mcp/clients/diagnose-connectivity",
            post(diagnose_connectivity),
        )
        .route(
            "/mcp/clients/cert-rotation-preview",
            post(cert_rotation_preview),
        )
        .route(
            "/mcp/clients/external-inventory",
            get(list_external_inventory).post(upsert_external_client),
        )
        .route(
            "/mcp/clients/external-inventory/{id}/ack",
            post(ack_external_client),
        )
        // OT-24.16..19: agent UI control safety & reclaim-all
        .route("/mcp/ui-control/activity-trail", get(ui_activity_trail))
        .route("/mcp/ui-control/focus-intent", post(ui_focus_intent))
        .route(
            "/mcp/ui-control/selection-state",
            get(get_selection_state).post(set_selection_state),
        )
        .route("/mcp/ui-control/driven-panes", get(list_driven_panes))
        .route("/mcp/ui-control/reclaim-all", post(reclaim_all_panes))
}

#[derive(Deserialize)]
struct WorkspaceQuery {
    workspace_id: Option<String>,
}

async fn tool_visibility(
    Path((id, name)): Path<(Id, String)>,
    Query(q): Query<WorkspaceQuery>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let server = ctx.mcp().registry().get(&id).await?;
    require_resource(
        ctx.as_ref(),
        &user,
        &server,
        "discover",
        Some(&name),
        WorkspaceRole::Viewer,
    )
    .await?;
    let target_ws = q
        .workspace_id
        .unwrap_or_else(|| server.workspace_id.clone());
    require_ws(ctx.as_ref(), &user, &target_ws, WorkspaceRole::Viewer).await?;
    let tool = ctx.mcp().tools().get_by_name(&server.id, &name).await.ok();
    let allowlist = ctx.mcp().allowlist().list_for_ws(&target_ws).await?;
    let policies = ctx.mcp().policies().list_applicable(&target_ws).await?;
    // Evaluate discover and invoke separately for caller + workspace (OT-24.04).
    let access_policy = otto_state::ResourceAccessRepo::new(ctx.mcp_pool().clone())
        .get_live_policy(otto_core::access::ResourceKind::McpServer, &server.id)
        .await?;
    let verdicts = ctx
        .mcp()
        .resource_allowed_under(
            &access_policy,
            &server,
            &user,
            &[("discover", Some(&name)), ("invoke", Some(&name))],
        )
        .await?;
    let caller_can_discover = verdicts[0];
    let invoke_ws_ok = if access_policy.mode == otto_core::access::AccessMode::Legacy {
        require_ws(ctx.as_ref(), &user, &target_ws, WorkspaceRole::Editor)
            .await
            .is_ok()
    } else {
        true
    };
    let caller_can_invoke = verdicts[1] && invoke_ws_ok;
    let explanation = explain_workspace_visibility_with_access(
        &server,
        tool.as_ref(),
        &name,
        &target_ws,
        &allowlist,
        &policies,
        "agent",
        caller_can_discover,
        caller_can_invoke,
    );
    Ok(Json(json!(explanation)))
}

#[derive(Deserialize)]
struct CompareCatalogsReq {
    #[serde(default)]
    direct_tools: Vec<CatalogToolEntry>,
    #[serde(default)]
    workspace_id: Option<String>,
}

async fn compare_catalogs(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<CompareCatalogsReq>,
) -> ApiResult<Json<Value>> {
    let server = ctx.mcp().registry().get(&id).await?;
    require_resource(
        ctx.as_ref(),
        &user,
        &server,
        "discover",
        None,
        WorkspaceRole::Viewer,
    )
    .await?;
    let target_ws = req
        .workspace_id
        .unwrap_or_else(|| server.workspace_id.clone());
    require_ws(ctx.as_ref(), &user, &target_ws, WorkspaceRole::Viewer).await?;
    let governed_rows = ctx.mcp().tools().list_for_server(&server.id).await?;
    let allowlist = ctx.mcp().allowlist().list_for_ws(&target_ws).await?;
    let policies = ctx.mcp().policies().list_applicable(&target_ws).await?;
    let cap_diffs = ctx
        .mcp()
        .capability_diffs_for_server(&server.id)
        .await
        .unwrap_or_default();
    let access_policy = otto_state::ResourceAccessRepo::new(ctx.mcp_pool().clone())
        .get_live_policy(otto_core::access::ResourceKind::McpServer, &server.id)
        .await?;
    let ws_reachable = server.workspace_id == target_ws
        || server.all_workspaces
        || server.shared_workspace_ids.iter().any(|w| w == &target_ws);
    let invoke_ws_ok = if access_policy.mode == otto_core::access::AccessMode::Legacy {
        require_ws(ctx.as_ref(), &user, &target_ws, WorkspaceRole::Editor)
            .await
            .is_ok()
    } else {
        true
    };
    let invoke_checks: Vec<(&str, Option<&str>)> = governed_rows
        .iter()
        .map(|t| ("invoke", Some(t.name.as_str())))
        .collect();
    let invoke_verdicts = if invoke_checks.is_empty() {
        Vec::new()
    } else {
        ctx.mcp()
            .resource_allowed_under(&access_policy, &server, &user, &invoke_checks)
            .await?
    };

    // Derive governed availability from the exact same caller, workspace,
    // allowlist, capability-review, and policy checks as real invocation (OT-24.05).
    let governed: Vec<CatalogToolEntry> = governed_rows
        .iter()
        .enumerate()
        .map(|(idx, t)| {
            let caller_can_invoke =
                invoke_verdicts.get(idx).copied().unwrap_or(false) && invoke_ws_ok;
            let matching_allow: Vec<_> = allowlist
                .iter()
                .filter(|e| {
                    e.server_id == server.id
                        && (e.tool_name.is_none()
                            || e.tool_name.as_deref() == Some(t.name.as_str()))
                })
                .collect();
            let allowlist_denies = matching_allow.iter().any(|e| e.mode == "deny")
                || (matching_allow.is_empty() && server.default_tool_access == "deny");
            let pctx = PolicyCtx {
                server_id: &server.id,
                server_name: &server.name,
                tool: &t.name,
                risk_label: &t.risk_label,
                injection_risk: &t.injection_risk,
                mutating: t.mutating,
                direction: "outbound",
                caller_kind: "agent",
                workspace_id: Some(&target_ws),
            };
            let effect = policy::evaluate(&policies, &pctx);
            let denied_by_policy = !ws_reachable
                || !server.enabled
                || !caller_can_invoke
                || allowlist_denies
                || matches!(effect, Effect::Deny(_));
            let mut entry = CatalogToolEntry::from_mcp_tool(t, denied_by_policy);
            if matches!(effect, Effect::RequireApproval(_)) || cap_diffs.contains_key(&t.name) {
                entry.require_approval = true;
            }
            entry
        })
        .collect();
    let diff = compare_direct_and_governed_catalogs(&server.name, &req.direct_tools, &governed);
    Ok(Json(json!(diff)))
}

async fn schema_provenance(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let server = ctx.mcp().registry().get(&id).await?;
    require_resource(
        ctx.as_ref(),
        &user,
        &server,
        "discover",
        None,
        WorkspaceRole::Viewer,
    )
    .await?;
    let prov = ctx.mcp().schema_provenance(&server.id).await?;
    Ok(Json(json!(prov)))
}

#[derive(Deserialize)]
struct ValidateArgsReq {
    #[serde(default)]
    arguments: Value,
}

async fn validate_args(
    Path((id, name)): Path<(Id, String)>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<ValidateArgsReq>,
) -> ApiResult<Json<Value>> {
    let server = ctx.mcp().registry().get(&id).await?;
    require_resource(
        ctx.as_ref(),
        &user,
        &server,
        "discover",
        Some(&name),
        WorkspaceRole::Viewer,
    )
    .await?;
    let tool = ctx.mcp().tools().get_by_name(&server.id, &name).await?;
    let prov = ctx.mcp().schema_provenance(&server.id).await.ok();
    let version = prov
        .as_ref()
        .and_then(|p| p.tools.get(&name).map(|t| t.server_version.as_str()));
    let report = validate_saved_arguments(&name, &tool.input_schema, &req.arguments, version);
    Ok(Json(json!(report)))
}

async fn alias_conflicts(
    Query(q): Query<WorkspaceQuery>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let servers = if let Some(ws) = q.workspace_id.as_ref() {
        require_ws(ctx.as_ref(), &user, ws, WorkspaceRole::Viewer).await?;
        ctx.mcp().registry().list_for_ws(ws).await?
    } else if user.is_root {
        ctx.mcp().registry().list_all_managed().await?
    } else {
        let ws = accessible_ws(&ctx, &user).await?.unwrap_or_default();
        let mut all = Vec::new();
        for w in ws {
            all.extend(ctx.mcp().registry().list_for_ws(&w).await?);
        }
        all
    };
    Ok(Json(json!(detect_server_alias_conflicts(&servers))))
}

async fn get_refresh_queue(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(_auth): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let _ = ctx.mcp().sync_and_flush_refreshes_from_db().await;
    Ok(Json(json!(ctx.mcp().refresh_queue().snapshot())))
}

#[derive(Deserialize)]
struct QueueRefreshReq {
    server_id: String,
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    force_immediate: bool,
}

async fn queue_refresh(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<QueueRefreshReq>,
) -> ApiResult<Json<Value>> {
    let server = ctx.mcp().registry().get(&req.server_id).await?;
    require_resource(
        ctx.as_ref(),
        &user,
        &server,
        "configure",
        None,
        WorkspaceRole::Admin,
    )
    .await?;
    let decision = ctx
        .mcp()
        .request_catalog_refresh(
            &server.id,
            req.tool_name,
            req.reason
                .unwrap_or_else(|| "Operator requested catalog refresh".into()),
            &user.id,
            req.force_immediate,
        )
        .await?;
    Ok(Json(json!(decision)))
}

#[derive(Deserialize)]
struct TurnBoundaryReq {
    session_id: String,
    action: String, // "begin" | "end"
    #[serde(default)]
    turn_id: Option<String>,
}

async fn notify_turn_boundary(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<TurnBoundaryReq>,
) -> ApiResult<Json<Value>> {
    if req.action == "begin" {
        if let Some(tid) = req.turn_id.as_deref() {
            ctx.mcp()
                .ui_control()
                .set_session_turn_for_owner(&user.id, &req.session_id, tid);
        }
        ctx.mcp().refresh_queue().begin_turn(&req.session_id);
        return Ok(Json(json!({
            "action": "begin",
            "session_id": req.session_id,
            "snapshot": ctx.mcp().refresh_queue().snapshot(),
        })));
    }
    ctx.mcp()
        .ui_control()
        .clear_session_turn_for_owner(&user.id, &req.session_id);
    let released = ctx
        .mcp()
        .end_turn_and_flush_refreshes(&req.session_id)
        .await;
    Ok(Json(json!({
        "action": "end",
        "session_id": req.session_id,
        "released": released,
        "snapshot": ctx.mcp().refresh_queue().snapshot(),
    })))
}

#[derive(Deserialize)]
struct LatencyQuery {
    server_id: Option<String>,
    tool: Option<String>,
}

async fn latency_breakdown(
    Query(q): Query<LatencyQuery>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(_auth): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let rows = ctx
        .mcp()
        .latency_tracker()
        .list(q.server_id.as_deref(), q.tool.as_deref());
    Ok(Json(json!({ "rows": rows })))
}

async fn authz_failures(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let ws = accessible_ws(&ctx, &user).await?;
    let me = ws.as_ref().map(|_| user.id.clone());
    let raw = ctx
        .mcp()
        .call_log()
        .list(&otto_state::CallLogQuery {
            workspace_ids: ws,
            caller_user_id: me,
            limit: 500,
            offset: 0,
            ..Default::default()
        })
        .await?;
    let mut visible = Vec::new();
    let mut memo = VisibilityMemo::default();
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
    let policies = ctx.mcp().policies().list(None).await.unwrap_or_default();
    Ok(Json(json!(summarize_authz_failures(&visible, &policies))))
}

async fn discovery_vs_invoke_costs(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(_auth): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    Ok(Json(json!(ctx.mcp().cost_tracker().summary())))
}

async fn tail_latency(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let ws = accessible_ws(&ctx, &user).await?;
    let me = ws.as_ref().map(|_| user.id.clone());
    let raw = ctx
        .mcp()
        .call_log()
        .list(&otto_state::CallLogQuery {
            workspace_ids: ws,
            caller_user_id: me,
            limit: 1000,
            offset: 0,
            ..Default::default()
        })
        .await?;
    let mut visible = Vec::new();
    let mut memo = VisibilityMemo::default();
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
    Ok(Json(
        json!({ "rows": compute_tail_latency_stats(&visible) }),
    ))
}

async fn support_export_for_audit_row(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let ws = accessible_ws(&ctx, &user).await?;
    let me = ws.as_ref().map(|_| user.id.clone());
    let rows = ctx
        .mcp()
        .call_log()
        .list(&otto_state::CallLogQuery {
            workspace_ids: ws,
            caller_user_id: me,
            limit: 500,
            offset: 0,
            ..Default::default()
        })
        .await?;
    let Some(row) = rows.into_iter().find(|r| r.id == id) else {
        return Err(ApiErr(Error::NotFound("audit call".into())));
    };
    let mut memo = VisibilityMemo::default();
    if !visible_record_memo(
        &ctx,
        &user,
        &mut memo,
        row.server_id.as_ref(),
        Some(&row.tool),
    )
    .await?
    {
        return Err(ApiErr(Error::NotFound("audit call".into())));
    }
    Ok(Json(json!(build_scrubbed_support_export(&row))))
}

async fn settings_session_impact(Extension(_auth): Extension<AuthUser>) -> ApiResult<Json<Value>> {
    Ok(Json(json!({ "settings": control_plane_settings_matrix() })))
}

async fn stale_sessions(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(_auth): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    Ok(Json(json!(ctx
        .mcp()
        .config_revisions()
        .stale_sessions_report())))
}

impl crate::McpService {
    /// Keep the helper's process ID out of the inventory. Bind a lease to the
    /// same owner and credential origin for both registration and retirement.
    pub(crate) fn helper_lease_id(auth: &otto_core::auth::AuthContext, instance: &str) -> String {
        let key = crate::canonical_hash(&json!([
            auth.real_user.id,
            auth.effective_user.id,
            auth.managed_session_id,
            auth.mcp_session_id,
            auth.device_id,
            auth.mcp_only,
            auth.mcp_internal,
            instance
        ]));
        format!("helper:{key}")
    }
}

async fn retire_session(
    Path(id): Path<String>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(auth): Extension<otto_core::auth::AuthContext>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Json<Value>> {
    if auth.is_scoped()
        || auth.device_id.is_some()
        || otto_core::auth::request_peer()
            .is_none_or(|peer| peer.kind != otto_core::peer::PeerKind::Local)
    {
        return Err(ApiErr(Error::Forbidden(
            "only a local helper can retire its session".into(),
        )));
    }
    let instance = headers
        .get("x-otto-client-instance-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value == id.as_str())
        .ok_or_else(|| {
            ApiErr(Error::Forbidden(
                "helper instance does not match the session".into(),
            ))
        })?;
    // A restricted token can retire only its own lease. It cannot enumerate
    // stale sessions or retire a different user's lease by copying a report ID.
    let key = crate::McpService::helper_lease_id(&auth, instance);
    let removed = ctx.mcp().config_revisions().retire_session(&key);
    if removed {
        // Graceful local shutdown is evidence for this lease only. The helper
        // reports no OS exit code or signal, so leave those fields absent.
        let health = ctx.mcp().transport_health();
        let owner = &auth.effective_user.id;
        if let Some(helper) =
            health.latest_helper_status_for_owner(owner, Some(&key), ClientTransport::LocalStdio)
        {
            health.record_helper_exit_for_owner(
                owner,
                &key,
                helper.transport,
                helper.client_name,
                None,
                None,
                None,
            );
        }
    }
    Ok(Json(json!({ "session_id": id, "retired": removed })))
}

async fn transport_health(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    Ok(Json(json!({
        "transports": ctx.mcp().transport_health().summary(),
        "helpers": ctx
            .mcp()
            .transport_health()
            .list_helper_statuses_for_owner(&user.id),
    })))
}

async fn diagnose_connectivity(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(mut sig): Json<ConnectivitySignal>,
) -> ApiResult<Json<Value>> {
    // OT-24.21: when optional manual helper inputs are omitted, consume the
    // daemon's observed helper status / exit signal scoped strictly to
    // `(user.id, sig.helper_lease_id)` (and if expired/mismatched/absent, leave
    // `helper_alive: None` so diagnosis reports `helper_state_unknown`).
    let has_manual_helper_signal = sig.helper_alive.is_some()
        || sig.helper_exit_code.is_some()
        || sig.helper_signal.is_some()
        || sig
            .error_message
            .as_deref()
            .is_some_and(|m| !m.trim().is_empty());
    if !has_manual_helper_signal && sig.transport != ClientTransport::DirectHttp {
        if let Some(obs) = ctx.mcp().transport_health().latest_helper_status_for_owner(
            &user.id,
            sig.helper_lease_id.as_deref(),
            sig.transport,
        ) {
            sig.helper_alive = Some(obs.alive);
            if !obs.alive {
                sig.helper_exit_code = obs.exit_code;
                sig.helper_signal = obs.signal;
                sig.error_message = obs.error_message.or_else(|| {
                    Some(format!(
                        "observed {} helper ({}) exited",
                        sig.transport.as_str(),
                        obs.client_name
                    ))
                });
            }
        }
    }
    Ok(Json(json!(diagnose_client_connectivity(&sig))))
}

#[derive(Deserialize)]
struct CertRotationPreviewReq {
    #[serde(default)]
    target_peer: Option<String>,
    #[serde(default)]
    current_fingerprint: String,
    #[serde(default)]
    next_fingerprint: String,
    #[serde(default)]
    grace_window_secs: u64,
    #[serde(default)]
    confirmed: bool,
}

async fn cert_rotation_preview(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(_auth): Extension<AuthUser>,
    Json(req): Json<CertRotationPreviewReq>,
) -> ApiResult<Json<Value>> {
    let summary = ctx.mcp().client_verifications_snapshot().await?;
    let settings = SettingsRepo::new(ctx.mcp_pool().clone());
    let ext_inv = load_external_inventory(&settings).await.unwrap_or_default();
    let stored_current = if req.current_fingerprint.trim().is_empty() {
        settings
            .get("network_tls_cert_fingerprint")
            .await
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default()
    } else {
        req.current_fingerprint.clone()
    };
    let preview = preview_paired_cert_rotation_full(
        &summary.clients,
        &ext_inv.list(),
        req.target_peer.as_deref(),
        &stored_current,
        &req.next_fingerprint,
        req.grace_window_secs,
        req.confirmed,
    );
    Ok(Json(json!(preview)))
}

async fn list_external_inventory(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(_auth): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let settings = SettingsRepo::new(ctx.mcp_pool().clone());
    let inv = load_external_inventory(&settings).await?;
    Ok(Json(json!({
        "current_revision": inv.current_revision,
        "clients": inv.list(),
    })))
}

#[derive(Deserialize)]
struct UpsertExternalClientReq {
    client_id: String,
    client_name: String,
    config_path: String,
    #[serde(default)]
    transport: Option<String>,
    #[serde(default)]
    configured_revision: Option<u64>,
    #[serde(default)]
    pending_updates: Vec<String>,
}

async fn upsert_external_client(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(_auth): Extension<AuthUser>,
    Json(req): Json<UpsertExternalClientReq>,
) -> ApiResult<Json<Value>> {
    let settings = SettingsRepo::new(ctx.mcp_pool().clone());
    let mut inv = load_external_inventory(&settings).await?;
    let tr = req
        .transport
        .as_deref()
        .map(ClientTransport::parse_loose)
        .unwrap_or(ClientTransport::LocalStdio);
    let rev = req
        .configured_revision
        .unwrap_or(inv.current_revision.max(1));
    let entry = inv.upsert_client(
        req.client_id,
        req.client_name,
        req.config_path,
        tr,
        rev,
        req.pending_updates,
    );
    save_external_inventory(&settings, &inv).await?;
    Ok(Json(json!(entry)))
}

async fn ack_external_client(
    Path(id): Path<String>,
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(_auth): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let settings = SettingsRepo::new(ctx.mcp_pool().clone());
    let mut inv = load_external_inventory(&settings).await?;
    let Some(entry) = inv.acknowledge_updated(&id) else {
        return Err(ApiErr(Error::NotFound("external client".into())));
    };
    save_external_inventory(&settings, &inv).await?;
    Ok(Json(json!(entry)))
}

async fn ui_activity_trail(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    Ok(Json(json!({
        "groups": ctx.mcp().ui_control().activity_trail_for_owner(&user.id)
    })))
}

#[derive(Deserialize)]
struct UiFocusIntentReq {
    session_id: String,
    agent_name: String,
    #[serde(default)]
    turn_id: Option<String>,
    tool_name: String,
    target_route: String,
    #[serde(default)]
    action_summary: Option<String>,
    #[serde(default = "yes_bool")]
    switches_focus: bool,
    #[serde(default = "yes_bool")]
    policy_allowed: bool,
}
fn yes_bool() -> bool {
    true
}

async fn ui_focus_intent(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<UiFocusIntentReq>,
) -> ApiResult<Json<Value>> {
    let intent = ctx.mcp().ui_control().evaluate_pane_intent_for_owner(
        &user.id,
        &req.session_id,
        &req.agent_name,
        req.turn_id.as_deref().unwrap_or("turn-1"),
        &req.tool_name,
        &req.target_route,
        req.action_summary.as_deref().unwrap_or(&req.tool_name),
        req.switches_focus,
        req.policy_allowed,
    );
    Ok(Json(json!(intent)))
}

async fn get_selection_state(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    Ok(Json(json!(ctx
        .mcp()
        .ui_control()
        .human_selection_for_owner(&user.id))))
}

#[derive(Deserialize)]
struct SelectionStateReq {
    has_active_selection: bool,
    #[serde(default)]
    selection_pane: Option<String>,
    #[serde(default)]
    selection_length: usize,
}

async fn set_selection_state(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<SelectionStateReq>,
) -> ApiResult<Json<Value>> {
    let state = ctx.mcp().ui_control().set_human_selection_for_owner(
        &user.id,
        req.has_active_selection,
        req.selection_pane,
        req.selection_length,
    );
    Ok(Json(json!(state)))
}

async fn list_driven_panes(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let guard = ctx.mcp().ui_control();
    Ok(Json(json!({
        "panes": guard.driven_panes_for_owner(&user.id),
        "pending_intent": guard.pending_intent_for_owner(&user.id),
        "selection": guard.human_selection_for_owner(&user.id),
    })))
}

async fn reclaim_all_panes(
    State(ctx): State<Arc<dyn McpCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    Ok(Json(json!(ctx
        .mcp()
        .ui_control()
        .reclaim_all_for_owner(&user.id, &user.id))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::access::{
        AccessActor, AccessMode, AccessPolicy, AccessRule, ResourceKind, RuleEffect, SubjectKind,
    };
    use otto_core::auth::RoleChecker;
    use otto_core::domain::User;
    use otto_core::secrets::SecretStore;
    use otto_state::DbPool;
    use std::collections::HashMap;

    struct NoSecrets;
    impl SecretStore for NoSecrets {
        fn put(&self, _: &str, _: &str) -> otto_core::Result<()> {
            Ok(())
        }
        fn get(&self, _: &str) -> otto_core::Result<Option<String>> {
            Ok(None)
        }
        fn delete(&self, _: &str) -> otto_core::Result<()> {
            Ok(())
        }
    }

    struct MapRoles(HashMap<(String, String), WorkspaceRole>);
    impl RoleChecker for MapRoles {
        fn check<'a>(
            &'a self,
            user: &'a User,
            workspace_id: &'a Id,
            min: WorkspaceRole,
        ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<()>> {
            let ok = user.is_root
                || self
                    .0
                    .get(&(user.id.clone(), workspace_id.clone()))
                    .is_some_and(|r| *r >= min);
            Box::pin(async move {
                if ok {
                    Ok(())
                } else {
                    Err(Error::Forbidden("insufficient workspace role".into()))
                }
            })
        }
    }

    struct TestCtx {
        mcp: Arc<crate::service::McpService>,
        pool: DbPool,
        secrets: Arc<dyn SecretStore>,
        roles: Arc<dyn RoleChecker>,
    }
    impl McpCtx for TestCtx {
        fn mcp(&self) -> &Arc<crate::service::McpService> {
            &self.mcp
        }
        fn mcp_pool(&self) -> &DbPool {
            &self.pool
        }
        fn mcp_secrets(&self) -> &Arc<dyn SecretStore> {
            &self.secrets
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
    }

    async fn setup_http_ctx() -> (Arc<dyn McpCtx>, otto_state::McpServerDetail, User, User) {
        let pool: DbPool = {
            let p = sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect("sqlite::memory:")
                .await
                .unwrap();
            otto_state::migrator().run(&p).await.unwrap();
            p.into()
        };
        let now = chrono::Utc::now().to_rfc3339();
        for (id, root) in [("root", 1), ("viewer", 0)] {
            sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES (?, ?, 'x', ?, ?, ?)")
                .bind(id).bind(id).bind(id).bind(root).bind(&now)
                .execute(&pool).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES ('w', 'w', '/tmp', ?)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('w', 'viewer', 'editor')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO user_feature_grants (user_id, feature, capability) VALUES ('viewer', 'mcp', 'view')")
            .execute(&pool)
            .await
            .unwrap();

        let secrets: Arc<dyn SecretStore> = Arc::new(NoSecrets);
        let mcp = Arc::new(crate::service::McpService::new(
            pool.clone(),
            secrets.clone(),
        ));
        let server = mcp
            .registry()
            .create(otto_state::NewServerRow {
                workspace_id: "w".into(),
                name: "linear".into(),
                transport: "http".into(),
                command: String::new(),
                args: vec![],
                env: Default::default(),
                url: Some("https://linear.example.test/mcp".into()),
                description: None,
                headers: Default::default(),
                secret_ref: None,
                secret_env_keys: vec![],
                secret_header_keys: vec![],
                injection_risk: "low".into(),
                default_tool_access: "allow".into(),
                enabled: true,
                created_by: "root".into(),
            })
            .await
            .unwrap();
        mcp.tools()
            .upsert_discovered(
                &server.id,
                &[
                    otto_state::DiscoveredTool {
                        name: "list_issues".into(),
                        title: None,
                        description: None,
                        input_schema: json!({"type": "object"}),
                        annotations: json!({}),
                        risk_label: "read".into(),
                        injection_risk: "low".into(),
                        mutating: false,
                        supports_dry_run: false,
                    },
                    otto_state::DiscoveredTool {
                        name: "delete_issue".into(),
                        title: None,
                        description: None,
                        input_schema: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
                        annotations: json!({}),
                        risk_label: "write".into(),
                        injection_risk: "low".into(),
                        mutating: true,
                        supports_dry_run: false,
                    },
                ],
            )
            .await
            .unwrap();
        let mut roles_map = HashMap::new();
        roles_map.insert(("viewer".into(), "w".into()), WorkspaceRole::Editor);
        let ctx: Arc<dyn McpCtx> = Arc::new(TestCtx {
            mcp,
            pool: pool.clone(),
            secrets,
            roles: Arc::new(MapRoles(roles_map)),
        });
        let users_repo = otto_state::UsersRepo::new(pool);
        let root_user = users_repo.get(&"root".to_string()).await.unwrap();
        let viewer_user = users_repo.get(&"viewer".to_string()).await.unwrap();
        (ctx, server, root_user, viewer_user)
    }

    #[tokio::test]
    async fn helper_retirement_is_scoped_to_owner_session_and_instance() {
        let (ctx, _, owner, other) = setup_http_ctx().await;
        let mut auth = otto_core::auth::AuthContext::automation(&owner, "test");
        auth.mcp_only = true;
        auth.mcp_session_id = Some("caller".into());
        let key = crate::McpService::helper_lease_id(&auth, "one");
        let sibling = crate::McpService::helper_lease_id(&auth, "sibling");
        for instance in ["one", "sibling"] {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert("x-otto-client-instance-id", instance.parse().unwrap());
            headers.insert("x-otto-client-transport", "local_stdio".parse().unwrap());
            ctx.mcp()
                .register_bridge_client(&headers, &auth, auth.mcp_session_id.as_ref())
                .await;
        }
        let status = |lease: &str| {
            ctx.mcp()
                .transport_health()
                .latest_helper_status_for_owner(&owner.id, Some(lease), ClientTransport::LocalStdio)
                .unwrap()
        };
        assert!(status(&key).alive);
        let Json(view) = transport_health(State(ctx.clone()), Extension(AuthUser(other.clone())))
            .await
            .unwrap();
        assert_eq!(view["helpers"], json!([]));
        let retire = |caller, id: &str, header: &str| {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert("x-otto-client-instance-id", header.parse().unwrap());
            retire_session(
                Path(id.to_string()),
                State(ctx.clone()),
                Extension(caller),
                headers,
            )
        };
        let mut peer = otto_core::peer::RequestPeer {
            ip: std::net::Ipv4Addr::LOCALHOST.into(),
            kind: otto_core::peer::PeerKind::Tailnet,
        };
        assert!(matches!(
            otto_core::auth::with_request_peer(peer.clone(), retire(auth.clone(), "one", "one"))
                .await,
            Err(ApiErr(Error::Forbidden(_)))
        ));
        peer.kind = otto_core::peer::PeerKind::Local;
        otto_core::auth::with_request_peer(peer, async {
            let mut wrong = auth.clone();
            wrong.effective_user = other.clone();
            wrong.real_user = other;
            assert_eq!(
                retire(wrong, "one", "one").await.unwrap().0["retired"],
                false
            );
            let mut wrong = auth.clone();
            wrong.mcp_session_id = Some("second".into());
            assert_eq!(
                retire(wrong, "one", "one").await.unwrap().0["retired"],
                false
            );
            assert!(matches!(
                retire(auth.clone(), "one", "two").await,
                Err(ApiErr(Error::Forbidden(_)))
            ));
            assert_eq!(
                retire(auth.clone(), "two", "two").await.unwrap().0["retired"],
                false
            );
            assert!(status(&key).alive);
            assert_eq!(
                retire(auth.clone(), "one", "one").await.unwrap().0,
                json!({"session_id":"one","retired":true})
            );
            assert_eq!(
                retire(auth, "one", "one").await.unwrap().0["retired"],
                false
            );
        })
        .await;
        let stopped = status(&key);
        assert!(!stopped.alive);
        assert!(stopped.exit_code.is_none() && stopped.signal.is_none());
        assert!(status(&sibling).alive);
    }

    /// OT-24.04: Endpoint evaluates `discover` and `invoke` separately and
    /// reports `rbac_invoke` as blocking when caller has discover-only permission.
    #[tokio::test]
    async fn ot_24_04_visibility_endpoint_evaluates_discover_and_invoke_separately() {
        let (ctx, server, root_user, viewer_user) = setup_http_ctx().await;
        // Grant `viewer` discover-only (no invoke!) under Enforced mode.
        let repo = otto_state::ResourceAccessRepo::new(ctx.mcp_pool().clone());
        let cur = repo
            .get_policy(ResourceKind::McpServer, &server.id)
            .await
            .unwrap();
        repo.put_policy(
            &AccessPolicy {
                kind: ResourceKind::McpServer,
                resource_id: server.id.clone(),
                mode: AccessMode::Enforced,
                revision: cur.revision,
                rules: vec![AccessRule {
                    id: otto_core::new_id(),
                    subject_kind: SubjectKind::User,
                    subject_id: "viewer".into(),
                    effect: RuleEffect::Allow,
                    operations: vec!["discover".into()],
                    children: None,
                    grantable_operations: vec![],
                    credential_connection_id: None,
                    metadata: None,
                }],
            },
            cur.revision,
            &AccessActor {
                real_user_id: "root".into(),
                effective_user_id: None,
            },
        )
        .await
        .unwrap();

        let Json(viewer_resp) = tool_visibility(
            Path((server.id.clone(), "list_issues".into())),
            Query(WorkspaceQuery {
                workspace_id: Some("w".into()),
            }),
            State(ctx.clone()),
            Extension(AuthUser(viewer_user)),
        )
        .await
        .unwrap();
        assert_eq!(viewer_resp["visible"], true);
        assert_eq!(viewer_resp["can_invoke"], false);
        assert_eq!(viewer_resp["blocking_stage"], "rbac_invoke");
        assert_eq!(viewer_resp["decision"], "visible_no_invoke");

        let Json(root_resp) = tool_visibility(
            Path((server.id.clone(), "list_issues".into())),
            Query(WorkspaceQuery {
                workspace_id: Some("w".into()),
            }),
            State(ctx),
            Extension(AuthUser(root_user)),
        )
        .await
        .unwrap();
        assert_eq!(root_resp["visible"], true);
        assert_eq!(root_resp["can_invoke"], true);
        assert_eq!(root_resp["decision"], "visible");
    }

    /// OT-24.05: `catalog-compare` derives governed availability from real
    /// applicable deny policies rather than hard-coding `denied_by_policy=false`.
    #[tokio::test]
    async fn ot_24_05_catalog_compare_reflects_live_deny_policy() {
        let (ctx, server, root_user, _) = setup_http_ctx().await;
        let direct = vec![
            CatalogToolEntry {
                name: "list_issues".into(),
                description: None,
                input_schema: json!({"type": "object"}),
                enabled: true,
                require_approval: false,
                denied_by_policy: false,
            },
            CatalogToolEntry {
                name: "delete_issue".into(),
                description: None,
                input_schema: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
                enabled: true,
                require_approval: false,
                denied_by_policy: false,
            },
        ];

        // Before deny policy: both match and readiness is ready.
        let Json(before) = compare_catalogs(
            Path(server.id.clone()),
            State(ctx.clone()),
            Extension(AuthUser(root_user.clone())),
            Json(CompareCatalogsReq {
                direct_tools: direct.clone(),
                workspace_id: Some("w".into()),
            }),
        )
        .await
        .unwrap();
        assert_eq!(before["readiness"], "ready");
        assert_eq!(before["matched_count"], 2);
        assert_eq!(before["restricted_count"], 0);

        // Apply a deny policy on `delete_issue` -> must report governance_restricted!
        ctx.mcp()
            .policies()
            .create(otto_state::NewPolicy {
                workspace_id: Some("w".into()),
                name: "Deny delete_issue".into(),
                enabled: true,
                priority: 1,
                match_json: json!({ "tool": "delete_issue" }),
                effect: "deny".into(),
                reason: Some("deletes disabled".into()),
                created_by: "root".into(),
            })
            .await
            .unwrap();

        let Json(after) = compare_catalogs(
            Path(server.id.clone()),
            State(ctx),
            Extension(AuthUser(root_user)),
            Json(CompareCatalogsReq {
                direct_tools: direct,
                workspace_id: Some("w".into()),
            }),
        )
        .await
        .unwrap();
        assert_ne!(after["readiness"], "ready");
        assert_eq!(after["matched_count"], 1);
        assert_eq!(after["restricted_count"], 1);
        let del = after["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["tool_name"] == "delete_issue")
            .unwrap();
        assert_eq!(del["status"], "governance_restricted");
        assert_eq!(del["governed_invokable"], false);
    }

    /// OT-24.02: Capability expansion approval through `patch_tool` requires
    /// administrator authority and rejects non-admin editors with Forbidden.
    #[tokio::test]
    async fn ot_24_02_patch_tool_capability_approval_requires_admin_and_hash() {
        let (ctx, server, root_user, editor_user) = setup_http_ctx().await;
        // Grant `editor_user` discover + configure on the server so the ONLY
        // reason capability approval fails is the administrator authority check.
        let repo = otto_state::ResourceAccessRepo::new(ctx.mcp_pool().clone());
        let cur = repo
            .get_policy(ResourceKind::McpServer, &server.id)
            .await
            .unwrap();
        repo.put_policy(
            &AccessPolicy {
                kind: ResourceKind::McpServer,
                resource_id: server.id.clone(),
                mode: AccessMode::Enforced,
                revision: cur.revision,
                rules: vec![AccessRule {
                    id: otto_core::new_id(),
                    subject_kind: SubjectKind::User,
                    subject_id: editor_user.id.clone(),
                    effect: RuleEffect::Allow,
                    operations: vec!["discover".into(), "configure".into()],
                    children: None,
                    grantable_operations: vec![],
                    credential_connection_id: None,
                    metadata: None,
                }],
            },
            cur.revision,
            &AccessActor {
                real_user_id: "root".into(),
                effective_user_id: None,
            },
        )
        .await
        .unwrap();
        let tool = ctx
            .mcp()
            .tools()
            .get_by_name(&server.id, "delete_issue")
            .await
            .unwrap();
        let current_hash =
            crate::capability_review::ToolCapabilitySnapshot::from_tool(&tool).capability_hash();
        // Force a pending capability diff by marking changed.
        let settings = SettingsRepo::new(ctx.mcp_pool().clone());
        let mut st = crate::capability_review::load_server_state(&settings, &server.id)
            .await
            .unwrap();
        st.pending_diffs.insert(
            "delete_issue".into(),
            crate::capability_review::CapabilityDiff {
                tool_name: "delete_issue".into(),
                old_hash: "old".into(),
                new_hash: current_hash.clone(),
                has_expansion: true,
                standing_permissions_suspended: true,
                summary: "expanded".into(),
                changes: vec![],
            },
        );
        crate::capability_review::save_server_state(&settings, &server.id, &st)
            .await
            .unwrap();

        // Editor (not Admin) MUST be rejected with Forbidden.
        let editor_res = crate::http::patch_tool(
            Path(tool.id.clone()),
            State(ctx.clone()),
            Extension(AuthUser(editor_user)),
            Json(crate::types::PatchToolReq {
                acknowledge: Some(true),
                expected_capability_hash: Some(current_hash.clone()),
                ..Default::default()
            }),
        )
        .await;
        assert!(matches!(editor_res, Err(ApiErr(Error::Forbidden(_)))));

        // Admin with stale hash MUST be rejected with Conflict.
        let stale_res = crate::http::patch_tool(
            Path(tool.id.clone()),
            State(ctx.clone()),
            Extension(AuthUser(root_user.clone())),
            Json(crate::types::PatchToolReq {
                acknowledge: Some(true),
                expected_capability_hash: Some("stale-hash".into()),
                ..Default::default()
            }),
        )
        .await;
        assert!(matches!(stale_res, Err(ApiErr(Error::Conflict(_)))));

        // Admin with matching hash succeeds!
        let ok_res = crate::http::patch_tool(
            Path(tool.id.clone()),
            State(ctx),
            Extension(AuthUser(root_user)),
            Json(crate::types::PatchToolReq {
                acknowledge: Some(true),
                expected_capability_hash: Some(current_hash),
                ..Default::default()
            }),
        )
        .await;
        assert!(ok_res.is_ok());
    }

    /// OT-24.21 (post-R2): Calling diagnose_connectivity with empty optional
    /// helper fields must report `helper_state_unknown` when no helper signal
    /// exists, consume ONLY the calling owner's matched `(owner_id, helper_lease_id)`
    /// observation, and never leak another owner's exit code or client name.
    #[tokio::test]
    async fn ot_24_21_diagnose_endpoint_consumes_observed_helper_status_and_never_assumes_healthy()
    {
        let (ctx, _server, root_user, viewer_user) = setup_http_ctx().await;

        // 1. No helper signal recorded -> must report `helper_state_unknown` (never `healthy`).
        let Json(unknown) = diagnose_connectivity(
            State(ctx.clone()),
            Extension(AuthUser(root_user.clone())),
            Json(ConnectivitySignal {
                transport: ClientTransport::LocalStdio,
                tool_name: "otto.list_workspaces".into(),
                daemon_health_ok: true,
                helper_lease_id: None,
                helper_alive: None,
                helper_exit_code: None,
                helper_signal: None,
                error_message: None,
                policy_denied: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(unknown["cause"], "helper_state_unknown");
        assert_eq!(unknown["executed"], false);

        // 2. Record an actual helper exit scoped to (root, lease-root-1) and a
        //    different live helper scoped to (viewer, lease-viewer-1).
        ctx.mcp().transport_health().record_helper_exit_for_owner(
            &root_user.id,
            "lease-root-1",
            ClientTransport::LocalStdio,
            "claude-root",
            Some(143),
            Some("SIGTERM".into()),
            Some("stdio helper process exited".into()),
        );
        ctx.mcp().transport_health().record_helper_alive_for_owner(
            &viewer_user.id,
            "lease-viewer-1",
            ClientTransport::LocalStdio,
            "claude-viewer",
        );

        // Root diagnosing its own lease -> `helper_exited` (143).
        let Json(exited) = diagnose_connectivity(
            State(ctx.clone()),
            Extension(AuthUser(root_user.clone())),
            Json(ConnectivitySignal {
                transport: ClientTransport::LocalStdio,
                tool_name: "otto.list_workspaces".into(),
                daemon_health_ok: true,
                helper_lease_id: Some("lease-root-1".into()),
                helper_alive: None,
                helper_exit_code: None,
                helper_signal: None,
                error_message: None,
                policy_denied: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(exited["cause"], "helper_exited");
        assert_eq!(exited["executed"], false);

        // Root trying to query viewer's lease -> MUST NOT leak viewer's status (`helper_state_unknown`).
        let Json(cross_owner) = diagnose_connectivity(
            State(ctx.clone()),
            Extension(AuthUser(root_user.clone())),
            Json(ConnectivitySignal {
                transport: ClientTransport::LocalStdio,
                tool_name: "otto.list_workspaces".into(),
                daemon_health_ok: true,
                helper_lease_id: Some("lease-viewer-1".into()),
                helper_alive: None,
                helper_exit_code: None,
                helper_signal: None,
                error_message: None,
                policy_denied: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(cross_owner["cause"], "helper_state_unknown");

        // Viewer diagnosing its own live lease -> `healthy`.
        let Json(healthy) = diagnose_connectivity(
            State(ctx),
            Extension(AuthUser(viewer_user)),
            Json(ConnectivitySignal {
                transport: ClientTransport::LocalStdio,
                tool_name: "otto.list_workspaces".into(),
                daemon_health_ok: true,
                helper_lease_id: Some("lease-viewer-1".into()),
                helper_alive: None,
                helper_exit_code: None,
                helper_signal: None,
                error_message: None,
                policy_denied: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(healthy["cause"], "healthy");
        assert_eq!(healthy["executed"], true);
    }
}
