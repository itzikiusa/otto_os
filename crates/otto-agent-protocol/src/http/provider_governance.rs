//! REST handlers for multi-provider switching, handoff previews, history
//! export, lineage tracing, adapter upgrade rehearsal, and account governance
//! (OT-04.01..OT-04.26).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::agent_runtime::{RuntimePromptReq, RuntimeProvider, RuntimeSession};
use otto_core::auth::{AuthContext, AuthUser};
use otto_core::domain::WorkspaceRole;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{authorized, require_human, ApiErr, ApiResult};
use crate::runtime::{
    suggest_equivalent_models, AccountQuotaComparisonRow, AccountQuotaSnapshot,
    AccountRetirementReceipt, ActiveAdapterRecord, AdapterExecutableReport, AliasRenameResult,
    BillingArrangement, CatalogModelDescriptor, ConfiguredProviderSlot, EquivalentModelReport,
    FallbackBillingFlag, ModelModality, ModelTier, NativeLoginFailureRecord, ProfileChangeAction,
    ProfileChangeImpactReport, ProfileOverrideReport, ProviderAccountAliasRecord,
    ProviderLatencySummary, ProviderSwitchCheck, ReasoningAckRecord, RehearsalReport,
    SubagentToolComparisonReport, SubagentToolRequirements, SwitchPreviewReq, SwitchPreviewResp,
    WorkspaceAccountPinPolicy,
};
use crate::RuntimeCtx;

pub(super) fn routes() -> Router<Arc<dyn RuntimeCtx>> {
    Router::new()
        .route(
            "/runtime-sessions/{id}/switch-preview",
            post(switch_preview),
        )
        .route("/runtime-sessions/{id}/switch-check", post(switch_check))
        .route("/runtime-sessions/{id}/export", get(export_history))
        .route(
            "/runtime-sessions/{id}/secret-leases",
            get(secret_lease_history),
        )
        .route("/runtime-sessions/{id}/lineage", get(account_lineage))
        .route("/runtime-sessions/{id}/reasoning-acks", get(reasoning_acks))
        .route(
            "/runtime-sessions/{id}/in-place-selection",
            get(in_place_selection),
        )
        .route(
            "/runtime-sessions/{id}/fallback-billing",
            post(fallback_billing),
        )
        .route(
            "/runtime-sessions/{id}/children/compare-tools",
            post(compare_child_tools),
        )
        .route("/runtime-sessions/adapters/active", get(active_adapters))
        .route("/runtime-sessions/adapters/rehearse", post(rehearse_cli))
        .route(
            "/runtime-sessions/adapters/executables",
            get(adapter_executables),
        )
        .route("/runtime-sessions/providers/latency", get(provider_latency))
        .route(
            "/runtime-sessions/models/suggest-equivalent",
            post(suggest_models),
        )
        .route(
            "/runtime-sessions/accounts/quotas",
            get(list_account_quotas),
        )
        .route(
            "/runtime-sessions/accounts/quotas/probe",
            post(record_quota_probe_http),
        )
        .route(
            "/workspaces/{id}/runtime-sessions/account-pins",
            get(get_workspace_pins).put(set_workspace_pins),
        )
        .route(
            "/runtime-sessions/accounts/{account_id}/impact",
            post(account_impact),
        )
        .route(
            "/runtime-sessions/accounts/{account_id}/retire",
            post(retire_account),
        )
        .route(
            "/runtime-sessions/accounts/{account_id}/rename",
            post(rename_account),
        )
        .route(
            "/runtime-sessions/accounts/by-alias/{alias}",
            get(resolve_alias),
        )
        .route(
            "/runtime-sessions/accounts/{account_id}/login-failure",
            get(get_login_failure).post(record_login_failure_http),
        )
        .route(
            "/runtime-sessions/accounts/{account_id}/billing",
            axum::routing::put(set_billing_http),
        )
        .route(
            "/workspaces/{id}/runtime-sessions/accounts/{account_id}/settings-diff",
            get(account_settings_diff).put(set_account_settings_http),
        )
}

/// POST /runtime-sessions/{id}/switch-preview (OT-04.01, OT-04.04, OT-04.05, OT-04.13, OT-04.25).
async fn switch_preview(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SwitchPreviewReq>,
) -> ApiResult<Json<SwitchPreviewResp>> {
    authorized(&ctx, &user, &id).await?;
    Ok(Json(ctx.agent_runtime().preview_switch(&id, &req).await?))
}

/// POST /runtime-sessions/{id}/switch-check (OT-04.02, OT-04.09).
async fn switch_check(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RuntimePromptReq>,
) -> ApiResult<Json<ProviderSwitchCheck>> {
    authorized(&ctx, &user, &id).await?;
    Ok(Json(
        ctx.agent_runtime()
            .evaluate_provider_switch(&id, &req)
            .await?,
    ))
}

#[derive(Deserialize)]
struct ExportQuery {
    #[serde(default)]
    format: Option<String>,
}

/// The in-memory audit is richer than the wire contract. Never copy its
/// user-controlled purpose, name or any new metadata into an export.
fn project_lease(thread: &RuntimeSession, row: &Value) -> Option<Value> {
    if row["session_id"].as_str()? != thread.id
        || row["workspace_id"].as_str()? != thread.workspace_id
        || row["owner"].as_str()? != thread.created_by
    {
        return None;
    }
    let outcome = row["outcome"].as_str()?;
    let handle = match outcome {
        "declined" | "no_answer" => None,
        "issued" | "redeemed" | "redeemed_and_expired" | "expired" | "revoked" => {
            // Only the host-generated reference for this exact audit entry.
            let id = row["lease_id"].as_str()?;
            let handle = row["handle"].as_str()?;
            if id.len() != 26
                || !id
                    .bytes()
                    .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b))
                || id.as_bytes()[0] > b'7'
                || handle.strip_prefix("otto-secret://") != Some(id)
            {
                return None;
            }
            Some(handle)
        }
        _ => return None,
    };
    Some(json!({ "handle": handle, "outcome": outcome }))
}

/// Both callers must first authorize the current workspace and session.
/// Ordinary thread visibility also admits administrators and agent tokens.
/// Only the owner's own credential gets the additional lease history.
fn owner_leases(
    ctx: &dyn RuntimeCtx,
    thread: &RuntimeSession,
    user_id: &Id,
    auth: Option<Extension<AuthContext>>,
) -> Option<Vec<Value>> {
    let Extension(auth) = auth?;
    if thread.created_by != *user_id
        || auth.effective_user.id != *user_id
        || auth.real_user.id != *user_id
        || !auth.is_human()
        || !ctx.is_human(&auth)
    {
        return None;
    }
    Some(
        ctx.agent_runtime()
            .secret_lease_history(&thread.id)
            .iter()
            .filter_map(|row| project_lease(thread, row))
            .collect(),
    )
}

/// GET /runtime-sessions/{id}/export?format=json|markdown (OT-04.08).
async fn export_history(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
    Query(q): Query<ExportQuery>,
) -> ApiResult<Response> {
    let thread = authorized(&ctx, &user, &id).await?;
    let exported = ctx
        .agent_runtime()
        .export_session_history(&id, &HashMap::new())
        .await?;
    if q.format
        .as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case("markdown") || f.eq_ignore_ascii_case("md"))
    {
        let headers = [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "text/markdown; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"conversation-export.md\"",
            ),
        ];
        Ok((headers, exported.markdown).into_response())
    } else {
        let mut payload =
            serde_json::to_value(&exported).map_err(|e| ApiErr(Error::Internal(e.to_string())))?;
        if let Some(obj) = payload.as_object_mut() {
            obj.remove("secret_leases");
            if let Some(rows) = owner_leases(&ctx, &thread, &user.id, auth) {
                obj.insert("secret_leases".into(), Value::Array(rows));
            }
        }
        Ok(([(header::CACHE_CONTROL, "no-store")], Json(payload)).into_response())
    }
}

/// GET /runtime-sessions/{id}/secret-leases — owner-only handle history.
async fn secret_lease_history(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let thread = authorized(&ctx, &user, &id).await?;
    let rows = owner_leases(&ctx, &thread, &user.id, auth).ok_or_else(|| {
        ApiErr(Error::Forbidden(
            "only the signed-in thread owner can view secret leases".into(),
        ))
    })?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(rows)).into_response())
}

#[cfg(test)]
mod lease_tests;

/// GET /runtime-sessions/{id}/lineage (OT-04.24).
async fn account_lineage(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<crate::runtime::AccountLineageTrace>> {
    authorized(&ctx, &user, &id).await?;
    Ok(Json(
        ctx.agent_runtime()
            .trace_session_account_lineage(&id, &HashMap::new())
            .await?,
    ))
}

/// GET /runtime-sessions/{id}/reasoning-acks (OT-04.11).
async fn reasoning_acks(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<ReasoningAckRecord>>> {
    authorized(&ctx, &user, &id).await?;
    Ok(Json(
        ctx.agent_runtime().reasoning_acknowledgements(&id).await?,
    ))
}

/// GET /runtime-sessions/{id}/in-place-selection (OT-04.26).
async fn in_place_selection(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<crate::runtime::InPlaceSessionState>> {
    authorized(&ctx, &user, &id).await?;
    Ok(Json(
        ctx.agent_runtime().in_place_selection_state(&id).await?,
    ))
}

#[derive(Deserialize)]
struct FallbackBillingReq {
    target_provider: String,
    #[serde(default)]
    target_account_id: Option<String>,
}

/// POST /runtime-sessions/{id}/fallback-billing (OT-04.25).
async fn fallback_billing(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<FallbackBillingReq>,
) -> ApiResult<Json<FallbackBillingFlag>> {
    authorized(&ctx, &user, &id).await?;
    Ok(Json(
        ctx.agent_runtime()
            .evaluate_session_fallback_billing(
                &id,
                &req.target_provider,
                req.target_account_id.as_deref(),
            )
            .await?,
    ))
}

#[derive(Deserialize)]
struct CompareToolsCandidate {
    provider: RuntimeProvider,
    #[serde(default)]
    provider_slug: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
}

#[derive(Deserialize)]
struct CompareToolsReq {
    requirements: SubagentToolRequirements,
    #[serde(default)]
    candidates: Vec<CompareToolsCandidate>,
}

/// POST /runtime-sessions/{id}/children/compare-tools (OT-04.14).
async fn compare_child_tools(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CompareToolsReq>,
) -> ApiResult<Json<SubagentToolComparisonReport>> {
    authorized(&ctx, &user, &id).await?;
    let cands: Vec<(RuntimeProvider, Option<String>, Option<String>)> = req
        .candidates
        .into_iter()
        .map(|c| (c.provider, c.provider_slug, c.account_id))
        .collect();
    Ok(Json(
        ctx.agent_runtime()
            .compare_child_tools(&id, &req.requirements, &cands)
            .await?,
    ))
}

/// GET /runtime-sessions/adapters/active (OT-04.03).
async fn active_adapters(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<ActiveAdapterRecord>>> {
    let list = ctx
        .agent_runtime()
        .activation_gate()
        .map(|g| g.all_active_adapters())
        .unwrap_or_default();
    Ok(Json(list))
}

#[derive(Deserialize)]
struct RehearseCliReq {
    provider: RuntimeProvider,
    candidate_version: String,
    executable_path: String,
    #[serde(default = "default_true_http")]
    probe_live_binary: bool,
    #[serde(default)]
    activate: bool,
}

fn default_true_http() -> bool {
    true
}

/// POST /runtime-sessions/adapters/rehearse (OT-04.03).
async fn rehearse_cli(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<RehearseCliReq>,
) -> ApiResult<Json<RehearsalReport>> {
    require_human(&ctx, &auth)?;
    let report = ctx.agent_runtime().rehearse_staged_cli(
        req.provider,
        req.candidate_version,
        req.executable_path,
        req.probe_live_binary,
        req.activate,
    )?;
    Ok(Json(report))
}

/// GET /runtime-sessions/adapters/executables (OT-04.19).
async fn adapter_executables(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<AdapterExecutableReport>>> {
    let paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    Ok(Json(ctx.agent_runtime().report_adapter_executables(&paths)))
}

/// GET /runtime-sessions/providers/latency (OT-04.23).
async fn provider_latency(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<ProviderLatencySummary>>> {
    let runtime = ctx.agent_runtime();
    let gov = runtime.governance();
    let paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let execs = runtime.report_adapter_executables(&paths);
    let mut avail_by_provider: std::collections::HashMap<String, bool> =
        std::collections::HashMap::new();
    for e in &execs {
        if e.account_id.is_none() {
            avail_by_provider.insert(e.adapter_id.clone(), e.available);
        }
    }

    let mut slots: Vec<ConfiguredProviderSlot> = Vec::new();
    let mut seen_accounts: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();
    for p in RuntimeProvider::ALL {
        let slug = p.as_str().to_string();
        let available = avail_by_provider.get(&slug).copied().unwrap_or(false);
        slots.push(ConfiguredProviderSlot {
            provider: slug.clone(),
            account_id: None,
            label: gov.label_for(&slug, None),
            available,
        });
    }
    // Include real configured named accounts owned by the caller first.
    for acct in runtime.host_provider_accounts(&user.id).await {
        let prov_avail = avail_by_provider
            .get(&acct.provider)
            .copied()
            .unwrap_or(false);
        seen_accounts.insert((acct.provider.clone(), acct.id.clone()));
        slots.push(ConfiguredProviderSlot {
            provider: acct.provider,
            account_id: Some(acct.id),
            label: acct.label,
            available: prov_avail,
        });
    }
    let snap = gov.snapshot();
    for prof in &snap.profiles {
        if seen_accounts.contains(&(prof.provider.clone(), prof.account_id.clone())) {
            continue;
        }
        let prov_avail = avail_by_provider
            .get(&prof.provider)
            .copied()
            .unwrap_or(true);
        slots.push(ConfiguredProviderSlot {
            provider: prof.provider.clone(),
            account_id: Some(prof.account_id.clone()),
            label: prof.display_name.clone(),
            available: prof.status == crate::runtime::AccountLifecycleStatus::Active && prov_avail,
        });
    }
    Ok(Json(gov.compare_latency(&slots)))
}

#[derive(Deserialize)]
struct SuggestModelsReq {
    required_modalities: Vec<ModelModality>,
    #[serde(default)]
    min_context_window: usize,
    preferred_tier: ModelTier,
    catalog: Vec<CatalogModelDescriptor>,
    #[serde(default)]
    excluded_model_id: Option<String>,
}

/// POST /runtime-sessions/models/suggest-equivalent (OT-04.22).
async fn suggest_models(
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Json(req): Json<SuggestModelsReq>,
) -> ApiResult<Json<EquivalentModelReport>> {
    Ok(Json(suggest_equivalent_models(
        &req.required_modalities,
        req.min_context_window,
        req.preferred_tier,
        &req.catalog,
        req.excluded_model_id.as_deref(),
    )))
}

#[derive(Deserialize)]
struct QuotasQuery {
    #[serde(default)]
    stale_after_ms: Option<i64>,
}

/// GET /runtime-sessions/accounts/quotas (OT-04.06).
async fn list_account_quotas(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Query(q): Query<QuotasQuery>,
) -> ApiResult<Json<Vec<AccountQuotaComparisonRow>>> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let stale_after = q.stale_after_ms.unwrap_or(5 * 60 * 1000);
    Ok(Json(
        ctx.agent_runtime()
            .governance()
            .compare_quotas(now_ms, stale_after),
    ))
}

#[derive(Deserialize)]
struct RecordQuotaProbeReq {
    provider: String,
    #[serde(default)]
    account_id: Option<String>,
    label: String,
    #[serde(default = "default_true_http")]
    provider_available: bool,
    #[serde(default)]
    remaining_pct: Option<u8>,
    #[serde(default)]
    used_units: Option<u64>,
    #[serde(default)]
    limit_units: Option<u64>,
    #[serde(default)]
    resets_at_ms: Option<i64>,
    #[serde(default)]
    error: Option<String>,
}

/// POST /runtime-sessions/accounts/quotas/probe (OT-04.06).
async fn record_quota_probe_http(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<RecordQuotaProbeReq>,
) -> ApiResult<Json<AccountQuotaSnapshot>> {
    require_human(&ctx, &auth)?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let outcome = if let Some(err) = req.error {
        Err(err)
    } else {
        Ok((
            req.remaining_pct.unwrap_or(0),
            req.used_units.unwrap_or(0),
            req.limit_units.unwrap_or(100),
            req.resets_at_ms,
        ))
    };
    let snap = ctx.agent_runtime().governance().record_quota_probe(
        &req.provider,
        req.account_id.as_deref(),
        &req.label,
        req.provider_available,
        now_ms,
        outcome,
    );
    Ok(Json(snap))
}

/// GET /workspaces/{id}/runtime-sessions/account-pins (OT-04.07).
async fn get_workspace_pins(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<WorkspaceAccountPinPolicy>> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let policy = ctx
        .agent_runtime()
        .governance()
        .workspace_pin_policy(&ws_id)
        .unwrap_or(WorkspaceAccountPinPolicy {
            workspace_id: ws_id,
            approved_account_ids: Vec::new(),
            allow_default_cli: true,
            enforce_strict: false,
        });
    Ok(Json(policy))
}

/// PUT /workspaces/{id}/runtime-sessions/account-pins (OT-04.07).
async fn set_workspace_pins(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(ws_id): Path<Id>,
    Json(mut policy): Json<WorkspaceAccountPinPolicy>,
) -> ApiResult<Json<WorkspaceAccountPinPolicy>> {
    require_human(&ctx, &auth)?;
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;
    policy.workspace_id = ws_id;
    ctx.agent_runtime()
        .governance()
        .set_workspace_pin_policy(policy.clone());
    Ok(Json(policy))
}

#[derive(Deserialize)]
struct AccountImpactReq {
    provider: String,
    action: ProfileChangeAction,
}

/// POST /runtime-sessions/accounts/{account_id}/impact (OT-04.16).
async fn account_impact(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(account_id): Path<String>,
    Json(req): Json<AccountImpactReq>,
) -> ApiResult<Json<ProfileChangeImpactReport>> {
    Ok(Json(
        ctx.agent_runtime()
            .preview_account_profile_impact_for_owner(
                &user.id,
                &req.provider,
                &account_id,
                req.action,
            )
            .await,
    ))
}

#[derive(Deserialize)]
struct RetireAccountReq {
    #[serde(default)]
    target_account_id: Option<String>,
}

/// POST /runtime-sessions/accounts/{account_id}/retire (OT-04.17).
async fn retire_account(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(account_id): Path<String>,
    Json(req): Json<RetireAccountReq>,
) -> ApiResult<Json<AccountRetirementReceipt>> {
    require_human(&ctx, &auth)?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let target = req
        .target_account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let receipt = ctx
        .agent_runtime()
        .retire_account_for_owner(&user.id, &account_id, target, now_ms)
        .await?;
    Ok(Json(receipt))
}

#[derive(Deserialize)]
struct RenameAccountReq {
    display_name: String,
}

/// POST /runtime-sessions/accounts/{account_id}/rename (OT-04.21).
async fn rename_account(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(account_id): Path<String>,
    Json(req): Json<RenameAccountReq>,
) -> ApiResult<Json<AliasRenameResult>> {
    require_human(&ctx, &auth)?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let res = ctx
        .agent_runtime()
        .rename_account_for_owner(&user.id, &account_id, &req.display_name, now_ms)
        .await?;
    Ok(Json(res))
}

/// GET /runtime-sessions/accounts/by-alias/{alias} (OT-04.21).
async fn resolve_alias(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Path(alias): Path<String>,
) -> ApiResult<Json<ProviderAccountAliasRecord>> {
    ctx.agent_runtime()
        .governance()
        .resolve_alias(&alias)
        .map(Json)
        .ok_or_else(|| ApiErr(Error::NotFound(format!("alias '{alias}' not found"))))
}

#[derive(Deserialize)]
struct ProviderQuery {
    provider: String,
}

/// GET /runtime-sessions/accounts/{account_id}/login-failure?provider=... (OT-04.18).
async fn get_login_failure(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Path(account_id): Path<String>,
    Query(q): Query<ProviderQuery>,
) -> ApiResult<Json<Option<NativeLoginFailureRecord>>> {
    Ok(Json(
        ctx.agent_runtime()
            .governance()
            .login_failure_for(&q.provider, &account_id),
    ))
}

#[derive(Deserialize)]
struct RecordLoginFailureReq {
    provider: String,
    #[serde(default)]
    account_label: Option<String>,
    profile_home_dir: String,
    cli_executable: String,
    #[serde(default)]
    exit_code: Option<i32>,
    raw_stderr: String,
}

/// POST /runtime-sessions/accounts/{account_id}/login-failure (OT-04.18).
async fn record_login_failure_http(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(account_id): Path<String>,
    Json(req): Json<RecordLoginFailureReq>,
) -> ApiResult<Json<NativeLoginFailureRecord>> {
    require_human(&ctx, &auth)?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let rec = ctx.agent_runtime().governance().record_login_failure(
        &format!("login-fail-{}", uuid::Uuid::new_v4()),
        &req.provider,
        &account_id,
        req.account_label.as_deref(),
        &req.profile_home_dir,
        &req.cli_executable,
        req.exit_code,
        &req.raw_stderr,
        now_ms,
    );
    Ok(Json(rec))
}

#[derive(Deserialize)]
struct SetBillingReq {
    provider: String,
    billing: BillingArrangement,
}

#[derive(Serialize)]
struct OkResp {
    ok: bool,
}

/// PUT /runtime-sessions/accounts/{account_id}/billing (OT-04.25).
async fn set_billing_http(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(_user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path(account_id): Path<String>,
    Json(req): Json<SetBillingReq>,
) -> ApiResult<Json<OkResp>> {
    require_human(&ctx, &auth)?;
    let acct = (!account_id.is_empty() && account_id != "default").then_some(account_id.as_str());
    ctx.agent_runtime()
        .governance()
        .set_billing_arrangement(&req.provider, acct, req.billing);
    Ok(Json(OkResp { ok: true }))
}

/// GET /workspaces/{id}/runtime-sessions/accounts/{account_id}/settings-diff?provider=... (OT-04.20).
async fn account_settings_diff(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((ws_id, account_id)): Path<(Id, String)>,
    Query(q): Query<ProviderQuery>,
) -> ApiResult<Json<ProfileOverrideReport>> {
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Viewer)
        .await?;
    Ok(Json(
        ctx.agent_runtime()
            .profile_override_diff_live(&ws_id, &q.provider, &account_id)
            .await,
    ))
}

#[derive(Deserialize)]
struct SetAccountSettingsReq {
    provider: String,
    #[serde(default)]
    profile_home: String,
    #[serde(default)]
    source_file: String,
    #[serde(default)]
    workspace_defaults: Option<BTreeMap<String, String>>,
    #[serde(default)]
    profile_settings: Option<BTreeMap<String, String>>,
}

/// PUT /workspaces/{id}/runtime-sessions/accounts/{account_id}/settings-diff (OT-04.20).
async fn set_account_settings_http(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Extension(auth): Extension<AuthContext>,
    Path((ws_id, account_id)): Path<(Id, String)>,
    Json(req): Json<SetAccountSettingsReq>,
) -> ApiResult<Json<ProfileOverrideReport>> {
    require_human(&ctx, &auth)?;
    ctx.roles()
        .check(&user, &ws_id, WorkspaceRole::Editor)
        .await?;
    let gov = ctx.agent_runtime().governance();
    if let Some(ws_defs) = req.workspace_defaults {
        gov.set_workspace_defaults(&ws_id, ws_defs);
    }
    if let Some(prof) = req.profile_settings {
        gov.set_profile_settings(
            &req.provider,
            &account_id,
            &req.profile_home,
            &req.source_file,
            prof,
        );
    }
    Ok(Json(gov.profile_override_diff(
        &ws_id,
        &req.provider,
        &account_id,
    )))
}
