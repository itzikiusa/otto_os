//! Root-only machine diagnostics; telemetry never contains arbitrary UI text.
use crate::fast_routing::{get, post, FastRouter};
use crate::{auth::require_root, ApiError, ApiResult, CurrentUser, ServerCtx};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json, Router,
};
use otto_core::Error;
use otto_state::SettingsRepo;
use otto_telemetry::{
    validate_ui_batch, NativeProfile, NavigationCount, SpanRecord, Suggestion, TelemetryConfig,
    TelemetryOverview, TelemetryService, TelemetryStatus,
};
use serde::Deserialize;
use std::sync::Arc;

const KEY: &str = "application_telemetry";
static CONFIG_WRITE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
fn service(ctx: &ServerCtx) -> ApiResult<&Arc<TelemetryService>> {
    ctx.telemetry.as_ref().ok_or_else(|| {
        ApiError(Error::Upstream(
            "Application telemetry is unavailable".into(),
        ))
    })
}
fn upstream(e: impl std::fmt::Display) -> ApiError {
    ApiError(Error::Upstream(e.to_string()))
}

/// The root-only `/telemetry/*` routes (merged into `protected_routes`).
pub fn routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/telemetry/config", get(config).put(put_config))
        .route("/telemetry/status", get(status))
        .route("/telemetry/overview", get(overview))
        .route("/telemetry/navigation", get(navigation))
        .route("/telemetry/suggestions", get(suggestions))
        .route("/telemetry/analyze", post(analyze))
        .route("/telemetry/suggestions/{id}/dismiss", post(dismiss))
        .route("/telemetry/traces/{id}", get(trace))
        .route("/telemetry/profile", get(latest_profile).post(profile))
        .route(
            "/telemetry/ingest",
            post(ingest).layer_body_limit(axum::extract::DefaultBodyLimit::max(131_072)),
        )
        .into_router()
}

pub async fn config(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<TelemetryConfig>> {
    require_root(&user)?;
    Ok(Json(service(&ctx)?.config()))
}
pub async fn put_config(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(config): Json<TelemetryConfig>,
) -> ApiResult<Json<TelemetryConfig>> {
    require_root(&user)?;
    config
        .validate()
        .map_err(|e| ApiError(Error::Invalid(e.to_string())))?;
    let _serial = CONFIG_WRITE.lock().await;
    let svc = service(&ctx)?;
    let value = serde_json::to_value(&config).map_err(upstream)?;
    SettingsRepo::new(ctx.pool.clone()).put(KEY, &value).await?;
    svc.configure(config.clone()).await.map_err(upstream)?;
    Ok(Json(config))
}
pub async fn status(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<TelemetryStatus>> {
    require_root(&user)?;
    Ok(Json(service(&ctx)?.status()))
}
#[derive(Deserialize)]
pub struct Window {
    pub hours: Option<u32>,
}
pub async fn overview(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<Window>,
) -> ApiResult<Json<TelemetryOverview>> {
    require_root(&user)?;
    Ok(Json(
        service(&ctx)?
            .overview(q.hours.unwrap_or(24).clamp(1, 720))
            .await
            .map_err(upstream)?,
    ))
}
#[derive(Deserialize)]
pub struct Days {
    pub days: Option<u32>,
}
const NAV_CACHE_KEY: &str = "telemetry_nav_cache";
/// Navigations per module and device class (the sidebar's "used lately").
pub async fn navigation(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<Days>,
) -> ApiResult<Json<Vec<NavigationCount>>> {
    require_root(&user)?;
    let svc = service(&ctx)?;
    let cached = if svc.nav_cache_loaded() {
        None
    } else {
        SettingsRepo::new(ctx.pool.clone())
            .get(NAV_CACHE_KEY)
            .await
            .ok()
            .flatten()
    };
    let (counts, updated) = svc
        .navigation_cached(q.days.unwrap_or(30), cached)
        .await
        .map_err(upstream)?;
    if let Some(val) = updated {
        let pool = ctx.pool.clone();
        tokio::spawn(async move {
            let _ = SettingsRepo::new(pool).put(NAV_CACHE_KEY, &val).await;
        });
    }
    Ok(Json(counts))
}
pub async fn suggestions(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<Suggestion>>> {
    require_root(&user)?;
    Ok(Json(service(&ctx)?.suggestions()))
}
pub async fn analyze(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<Suggestion>>> {
    require_root(&user)?;
    Ok(Json(service(&ctx)?.analyze().await.map_err(upstream)?))
}
pub async fn dismiss(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    require_root(&user)?;
    service(&ctx)?.dismiss(&id).await.map_err(upstream)?;
    Ok(StatusCode::NO_CONTENT)
}
pub async fn trace(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<SpanRecord>>> {
    require_root(&user)?;
    Ok(Json(service(&ctx)?.trace(&id).await.map_err(upstream)?))
}
pub async fn latest_profile(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Option<NativeProfile>>> {
    require_root(&user)?;
    Ok(Json(service(&ctx)?.latest_profile()))
}
pub async fn profile(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<NativeProfile>> {
    require_root(&user)?;
    Ok(Json(service(&ctx)?.profile().await.map_err(upstream)?))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ingest {
    pub spans: Vec<SpanRecord>,
}

pub async fn ingest(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(batch): Json<Ingest>,
) -> ApiResult<Json<serde_json::Value>> {
    require_root(&user)?;
    validate_ui_batch(&batch.spans).map_err(|e| ApiError(Error::Invalid(e.to_string())))?;
    let svc = service(&ctx)?;
    if !svc.enabled() {
        return Ok(Json(serde_json::json!({"accepted":0})));
    }
    let accepted = svc.record_validated_batch(batch.spans);
    Ok(Json(serde_json::json!({"accepted":accepted})))
}
