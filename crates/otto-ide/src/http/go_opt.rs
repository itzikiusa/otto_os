//! HTTP handlers for the IDE's Go Optimization tools (`/ide/go-opt/*`, see
//! [`crate::go_opt`]). Root only: they run the project's toolchain (and, for
//! profiles, its tests) with the project's run environment. Local targets only.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::State;
use axum::{Extension, Json};
use otto_core::auth::AuthUser;
use otto_core::domain::User;
use otto_core::{Error, Result};

use super::ApiResult;
use crate::go_opt::escape::{run_escape, GoEscapeResp};
use crate::go_opt::layout::{run_structs, GoStructsResp};
use crate::go_opt::pprof::{
    self, GoProfileCaptureReq, GoProfileMeta, GoProfileReq, GoProfileSource, GoProfileView,
    GoProfilesResp,
};
use crate::go_opt::{
    cancel, cancellable, go_binary, plan_modules, GoOptCancelReq, GoOptCancelResp, GoOptRunReq,
};
use crate::target::ResolvedTarget;
use crate::types::{IdeOkResp, IdeTargetSpec};
use crate::IdeCtx;

/// The project's roots (primary first) and its run environment.
async fn prepare(
    ctx: &Arc<dyn IdeCtx>,
    user: &User,
    target: &IdeTargetSpec,
) -> Result<(Vec<PathBuf>, BTreeMap<String, String>)> {
    super::require_root_user(user)?;
    let resolved = ctx.ide().targets.resolve(ctx, user, target).await?;
    let ResolvedTarget::Local {
        root,
        additional_roots,
        ..
    } = resolved
    else {
        return Err(Error::Invalid(
            "Go Optimization runs on local projects only".into(),
        ));
    };
    let env = ctx
        .ide()
        .environments
        .build_effective_env_for_run_as(&ctx.pool(), ctx.secrets(), target, None, true)
        .await?;
    let mut roots = vec![root];
    roots.extend(additional_roots);
    Ok((roots, env))
}

fn run_key(user: &User, run_id: &Option<String>) -> Option<String> {
    run_id.as_ref().map(|id| format!("{}:{id}", user.id))
}

async fn plans_for(
    roots: Vec<PathBuf>,
    paths: Vec<String>,
) -> Result<Vec<crate::go_opt::ModulePlan>> {
    tokio::task::spawn_blocking(move || plan_modules(&roots, &paths))
        .await
        .map_err(|e| Error::Internal(format!("go scope worker: {e}")))?
}

pub(super) async fn go_escape(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<GoOptRunReq>,
) -> ApiResult<Json<GoEscapeResp>> {
    let (roots, env) = prepare(&ctx, &user, &req.target).await?;
    let plans = plans_for(roots, req.paths).await?;
    let go = go_binary(&env);
    let resp = cancellable(run_key(&user, &req.run_id), run_escape(&go, &plans, &env)).await?;
    Ok(Json(resp))
}

pub(super) async fn go_structs(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<GoOptRunReq>,
) -> ApiResult<Json<GoStructsResp>> {
    let (roots, env) = prepare(&ctx, &user, &req.target).await?;
    let plans = plans_for(roots, req.paths).await?;
    let go = go_binary(&env);
    let probe_dir = ctx.data_dir().join("ide-go-opt");
    let work = run_structs(&go, &plans, &env, &probe_dir);
    let resp = cancellable(run_key(&user, &req.run_id), work).await?;
    Ok(Json(resp))
}

pub(super) async fn go_cancel(
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<GoOptCancelReq>,
) -> ApiResult<Json<GoOptCancelResp>> {
    let cancelled = cancel(&format!("{}:{}", user.id, req.run_id));
    Ok(Json(GoOptCancelResp { cancelled }))
}

pub(super) async fn go_profile_capture(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<GoProfileCaptureReq>,
) -> ApiResult<Json<GoProfileMeta>> {
    let (roots, env) = prepare(&ctx, &user, &req.target).await?;
    // A test profile runs in the package's module; its pattern names the package only.
    let (module_dir, pattern) = match &req.source {
        GoProfileSource::Test { package, .. } => {
            let plans = plans_for(roots, vec![package.clone()]).await?;
            let plan = plans
                .into_iter()
                .next()
                .ok_or_else(|| Error::Invalid("no Go module found for test package".into()))?;
            let pattern = plan
                .patterns
                .first()
                .map(|p| p.trim_end_matches("/...").to_string());
            (Some(plan.dir), pattern)
        }
        GoProfileSource::Url { .. } => (None, None),
    };
    let go = go_binary(&env);
    let dir = pprof::profile_dir(ctx.data_dir(), &req.target);
    let now = chrono::Utc::now().timestamp_millis();
    let work = pprof::capture(
        &go,
        &env,
        &dir,
        req.kind,
        req.source,
        module_dir.as_deref(),
        pattern.as_deref(),
        now,
    );
    let meta = cancellable(run_key(&user, &req.run_id), work).await?;
    Ok(Json(meta))
}

#[derive(serde::Deserialize)]
pub(super) struct GoProfilesListReq {
    target: IdeTargetSpec,
}

pub(super) async fn go_profiles_list(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<GoProfilesListReq>,
) -> ApiResult<Json<GoProfilesResp>> {
    super::require_root_user(&user)?;
    let dir = pprof::profile_dir(ctx.data_dir(), &req.target);
    let profiles = tokio::task::spawn_blocking(move || pprof::list_profiles(&dir))
        .await
        .map_err(|e| Error::Internal(format!("profile list worker: {e}")))?;
    Ok(Json(GoProfilesResp { profiles }))
}

pub(super) async fn go_profile_view(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<GoProfileReq>,
) -> ApiResult<Json<GoProfileView>> {
    let (_, env) = prepare(&ctx, &user, &req.target).await?;
    let go = go_binary(&env);
    let dir = pprof::profile_dir(ctx.data_dir(), &req.target);
    let view = pprof::view(&go, &env, &dir, &req.id, req.sample_index.as_deref()).await?;
    Ok(Json(view))
}

pub(super) async fn go_profile_delete(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<GoProfileReq>,
) -> ApiResult<Json<IdeOkResp>> {
    super::require_root_user(&user)?;
    let dir = pprof::profile_dir(ctx.data_dir(), &req.target);
    pprof::delete_profile(&dir, &req.id)?;
    Ok(Json(IdeOkResp { ok: true }))
}
