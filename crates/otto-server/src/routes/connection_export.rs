//! Explicit, freshly authorized connection export.
use crate::{
    auth::{require_human, CurrentAuthContext, CurrentUser},
    error::ApiResult,
    fast_routing::{get, post, FastRouter},
    state::ServerCtx,
};
use axum::{extract::State, http::HeaderMap, Json, Router};
use otto_connections::conn_export::{
    self, lookup_format, no_store_headers, require_root, validate_scope, ExportProfile,
    ExportRequest, ExportResult, FormatsResponse,
};

pub fn routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/state/connections/export/formats", get(export_formats))
        .route("/state/connections/export", post(export_connections))
        .into_router()
}

pub async fn export_formats(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<FormatsResponse>> {
    require_root(&ctx.pool, &user.id).await?;
    Ok(Json(FormatsResponse {
        formats: conn_export::formats(),
    }))
}

pub async fn export_connections(
    State(ctx): State<ServerCtx>,
    auth: CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(req): Json<ExportRequest>,
) -> ApiResult<(HeaderMap, Json<ExportResult>)> {
    require_root(&ctx.pool, &user.id).await?;
    require_human(&auth.0)?;
    validate_scope(&req)?;
    let fmt = lookup_format(&req.format)?;
    ctx.workspaces.ensure_all_exist(&req.workspace_ids).await?;
    let all = req.scope == "all";
    let brokers = ctx
        .brokers
        .export_profiles_batch(
            &user.id,
            &ctx.pool,
            all,
            &req.workspace_ids,
            &req.connection_ids,
            req.include_passwords,
            &fmt.kinds,
        )
        .await?;
    let extra = brokers
        .into_iter()
        .map(|b| ExportProfile::from_kafka(b.record, b.sasl_password, b.schema_registry_password))
        .collect();
    let result = conn_export::run_export(
        &ctx.connections,
        &ctx.pool,
        &user.id,
        &req,
        &fmt.kinds,
        extra,
    )
    .await?;
    let meta = serde_json::json!({"format": req.format, "scope": req.scope, "include_passwords": req.include_passwords, "exported_connections": result.exported_connections, "skipped_connections": result.skipped.len()});
    super::backup::record_action(&ctx, &user.id, "connections.export", None, Some(meta)).await;
    Ok((no_store_headers(), Json(result)))
}
