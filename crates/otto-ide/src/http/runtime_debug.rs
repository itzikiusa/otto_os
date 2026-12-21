//! Run Configurations, Process Runner & DAP Debugger HTTP Handlers.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::{Extension, Json};
use otto_core::auth::AuthUser;
use otto_core::domain::User;
use otto_core::Error;
use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;

use super::sse_framing::{
    build_debug_delta_sse_response, build_debug_sse_response, build_run_delta_sse_response,
    build_run_sse_response, build_runs_list_sse_response,
};
use super::ApiResult;
use crate::dap::DapStartContext;
use crate::types::{
    IdeCreatePythonVenvReq, IdeCreatePythonVenvResp, IdeDebugCommandReq, IdeDebugDisassembleReq,
    IdeDebugDisassembleResp, IdeDebugEvaluateReq, IdeDebugEvaluateResp, IdeDebugPortQuery,
    IdeDebugPortResp, IdeDebugReadMemoryReq, IdeDebugReadMemoryResp, IdeDebugSessionResp,
    IdeDebugSessionsResp, IdeDebugSetVariableReq, IdeDebugSetVariableResp, IdeDebugState,
    IdeDebugVariablesReq, IdeDebugVariablesResp, IdeOkResp, IdeProcessListResp, IdeRunConfigResp,
    IdeRunConfigsResp, IdeRunResp, IdeRunsResp, IdeSetBreakpointsReq, IdeStartDebugReq,
    IdeStartRunReq, IdeStopRunQuery, IdeTargetKind, IdeTargetQuery, IdeTargetSpec,
    IdeUpsertRunConfigReq,
};
use crate::IdeCtx;

pub(super) async fn execute_create_python_venv(
    ctx: &dyn IdeCtx,
    user: &User,
    mut req: IdeCreatePythonVenvReq,
) -> ApiResult<IdeCreatePythonVenvResp> {
    if req.target.root.trim().is_empty() {
        if let Some(r) = req.root.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            req.target = IdeTargetSpec::local(r.to_string());
        }
    }
    if req.target.kind == IdeTargetKind::Local {
        super::require_root_user(user)?;
    }
    let ssh = ctx
        .ide()
        .targets
        .resolve_write(ctx, user, &req.target)
        .await?
        .into_ssh_spec();
    ctx.ide()
        .environments
        .enrich_target_roots_authorized(ctx, user, &mut req.target, true)
        .await;
    if let Some(explicit_root) = req
        .root
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != req.target.root)
    {
        let mut sub_target = req.target.clone();
        sub_target.root = explicit_root.to_string();
        let _ = ctx
            .ide()
            .targets
            .resolve_write(ctx, user, &sub_target)
            .await?;
    }
    let resp = ctx
        .ide()
        .environments
        .create_python_venv(&ctx.pool(), &ctx.ide().targets, req, ssh.as_ref())
        .await?;
    Ok(resp)
}

pub(super) async fn create_python_venv(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeCreatePythonVenvReq>,
) -> ApiResult<Json<IdeCreatePythonVenvResp>> {
    Ok(Json(execute_create_python_venv(&ctx, &user, req).await?))
}

pub(super) async fn list_run_configs(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<IdeTargetQuery>,
) -> ApiResult<Json<IdeRunConfigsResp>> {
    let has_root_auth = otto_core::auth::root_authority(&user);
    let mut target = q.into_target_spec()?;
    let ssh = ctx
        .ide()
        .targets
        .resolve(&ctx, &user, &target)
        .await?
        .into_ssh_spec();
    ctx.ide()
        .environments
        .enrich_target_roots_authorized(&ctx, &user, &mut target, false)
        .await;
    let resp = ctx
        .ide()
        .environments
        .get_environments_for_user(
            &ctx.pool(),
            ctx.secrets(),
            &ctx.ide().targets,
            &target,
            ssh.as_ref(),
            has_root_auth,
        )
        .await?;
    Ok(Json(IdeRunConfigsResp {
        configs: resp.configs,
        detected_configs: resp.detected_configs,
    }))
}

pub(super) async fn upsert_run_config(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(raw_body): Json<serde_json::Value>,
) -> ApiResult<Json<IdeRunConfigResp>> {
    let has_root_auth = otto_core::auth::root_authority(&user);
    let has_coverage = raw_body
        .as_object()
        .is_some_and(|o| o.contains_key("coverage"));
    let has_compound = raw_body.as_object().is_some_and(|o| {
        o.contains_key("compound_configs")
            || o.contains_key("compound_ids")
            || o.contains_key("compoundConfigs")
    });
    let has_toolchain = raw_body
        .as_object()
        .is_some_and(|o| o.contains_key("toolchain_id") || o.contains_key("toolchainId"));

    let mut req: IdeUpsertRunConfigReq =
        serde_json::from_value(raw_body).map_err(|e| Error::Invalid(e.to_string()))?;
    req.target.validate()?;
    if req.target.kind == IdeTargetKind::Local {
        super::require_root_user(&user)?;
    }
    let _ = ctx
        .ide()
        .targets
        .resolve_write(&ctx, &user, &req.target)
        .await?;
    if !req.config.id.trim().is_empty()
        && !req.config.id.starts_with("auto:")
        && (!has_coverage || !has_compound || !has_toolchain)
    {
        if let Ok(existing) = ctx
            .ide()
            .environments
            .get_run_config(&ctx.pool(), &req.target, &req.config.id)
            .await
        {
            if !has_coverage {
                req.config.coverage = existing.coverage;
            }
            if !has_compound {
                req.config.compound_configs = existing.compound_configs;
            }
            if !has_toolchain {
                req.config.toolchain_id = existing.toolchain_id;
            }
        }
    }
    let config = ctx
        .ide()
        .environments
        .upsert_run_config_for_user(&ctx.pool(), req, has_root_auth)
        .await?;
    Ok(Json(IdeRunConfigResp { config }))
}

pub(super) async fn delete_run_config(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(q): Query<IdeTargetQuery>,
) -> ApiResult<Json<IdeOkResp>> {
    let explicit_target = if q.root.as_deref().is_some_and(|r| !r.trim().is_empty())
        || q.kind == Some(IdeTargetKind::Ssh)
    {
        let spec = q.into_target_spec()?;
        spec.validate()?;
        if spec.kind == IdeTargetKind::Local {
            super::require_root_user(&user)?;
        }
        let _ = ctx.ide().targets.resolve_write(&ctx, &user, &spec).await?;
        Some(spec)
    } else {
        None
    };
    let target = ctx
        .ide()
        .environments
        .get_run_config_target(&ctx.pool(), explicit_target.as_ref(), &id)
        .await?;
    if target.kind == IdeTargetKind::Local {
        super::require_root_user(&user)?;
    }
    if explicit_target.is_none() {
        let _ = ctx
            .ide()
            .targets
            .resolve_write(&ctx, &user, &target)
            .await?;
    }
    ctx.ide()
        .environments
        .delete_run_config(&ctx.pool(), &target, &id)
        .await?;
    Ok(Json(IdeOkResp { ok: true }))
}

pub(super) async fn start_run(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(mut req): Json<IdeStartRunReq>,
) -> ApiResult<Json<IdeRunResp>> {
    req.target.absorb_project_folders(&req.project_folders);
    if req.target.kind == IdeTargetKind::Local && !otto_core::auth::root_authority(&user) {
        return Err(otto_core::auth::root_refusal().into());
    }
    let ssh = ctx
        .ide()
        .targets
        .resolve_write(&ctx, &user, &req.target)
        .await?
        .into_ssh_spec();
    let proj_nb = ctx
        .ide()
        .environments
        .get_project_env(&ctx.pool(), &req.target)
        .await?
        .network_bridge;
    let netbridge = match proj_nb.as_ref().filter(|nb| nb.enabled) {
        Some(nb) => {
            ctx.ide()
                .netbridge
                .acquire_for_launch_with_confirm(
                    &ctx,
                    &user,
                    &req.target,
                    nb,
                    req.confirm_prod_targets,
                )
                .await?
        }
        None => None,
    };
    let run = otto_telemetry::context::measure_result("ide.run.launch", async {
        ctx.ide()
            .environments
            .start_run_with_netbridge(
                &ctx.pool(),
                ctx.secrets(),
                &ctx.ide().targets,
                Some(&ctx.ide().projects),
                Some(&user),
                req,
                ssh,
                netbridge,
            )
            .await
    })
    .await?;
    Ok(Json(IdeRunResp { run }))
}

/// `GET /ide/runs`: the caller's runs of the project (the IDE's Services list).
pub(super) async fn list_runs(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<IdeTargetQuery>,
) -> ApiResult<Json<IdeRunsResp>> {
    let target = q.into_target_spec()?;
    ctx.ide().targets.resolve(&ctx, &user, &target).await?;
    let runs = ctx
        .ide()
        .environments
        .list_runs_for_user(&user, &target.project_key());
    Ok(Json(IdeRunsResp { runs }))
}

/// `GET /ide/runs/events`: that list now, then again each time a run starts, starts
/// stopping or ends.
pub(super) async fn stream_runs(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<IdeTargetQuery>,
) -> ApiResult<Response> {
    let target = q.into_target_spec()?;
    ctx.ide().targets.resolve(&ctx, &user, &target).await?;
    let envs = ctx.ide().environments.clone();
    let key = target.project_key();
    let rx = envs.subscribe_run_changes();
    Ok(build_runs_list_sse_response(rx, move || IdeRunsResp {
        runs: envs.list_runs_for_user(&user, &key),
    }))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct GetRunQuery {
    #[serde(default)]
    pub tail_lines: Option<usize>,
}

pub(super) async fn get_run(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(run_id): Path<String>,
    Query(q): Query<GetRunQuery>,
) -> ApiResult<Json<IdeRunResp>> {
    let run = ctx
        .ide()
        .environments
        .get_run_for_user(&user, &run_id, q.tail_lines)?;
    Ok(Json(IdeRunResp { run }))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct StreamDeltaQuery {
    #[serde(default, deserialize_with = "deserialize_delta_flag")]
    pub deltas: bool,
}

fn deserialize_delta_flag<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> std::result::Result<bool, D::Error> {
    match String::deserialize(de)?.as_str() {
        "1" | "true" => Ok(true),
        "0" | "false" => Ok(false),
        _ => Err(serde::de::Error::custom("expected 1, 0, true or false")),
    }
}

pub(super) async fn stream_run_events(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(run_id): Path<String>,
    Query(q): Query<StreamDeltaQuery>,
) -> ApiResult<Response> {
    let envs = ctx.ide().environments.clone();
    let rid = run_id.clone();
    if q.deltas {
        let (initial, rx) = ctx
            .ide()
            .environments
            .subscribe_run_deltas_for_user(&user, &run_id)?;
        return Ok(build_run_delta_sse_response(initial, rx, move || {
            envs.get_run_for_user(&user, &rid, None).ok()
        }));
    }
    let (initial, rx) = ctx
        .ide()
        .environments
        .subscribe_run_for_user(&user, &run_id)?;
    Ok(build_run_sse_response(initial, rx, move || {
        envs.get_run_for_user(&user, &rid, None).ok()
    }))
}

pub(super) async fn stop_run(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(run_id): Path<String>,
    Query(q): Query<IdeStopRunQuery>,
) -> ApiResult<Json<IdeRunResp>> {
    let run = ctx
        .ide()
        .environments
        .stop_run_for_user(&user, &run_id, q.force)
        .await?;
    Ok(Json(IdeRunResp { run }))
}

pub(super) async fn start_debug_session(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(mut req): Json<IdeStartDebugReq>,
) -> ApiResult<Json<IdeDebugSessionResp>> {
    let has_root_auth = otto_core::auth::root_authority(&user);
    req.target.absorb_project_folders(&req.project_folders);
    if req.target.kind == IdeTargetKind::Local && !has_root_auth {
        return Err(otto_core::auth::root_refusal().into());
    }
    let ssh = ctx
        .ide()
        .targets
        .resolve_write(&ctx, &user, &req.target)
        .await?
        .into_ssh_spec();
    ctx.ide()
        .environments
        .enrich_target_roots_authorized(&ctx, &user, &mut req.target, true)
        .await;
    let run_config = match req.config_id.as_deref().filter(|s| !s.is_empty()) {
        Some(cid) => Some(
            ctx.ide()
                .environments
                .resolve_run_config_or_auto(&ctx.pool(), &req.target, cid)
                .await?,
        ),
        None => None,
    };
    let adhoc_cfg = if run_config.is_none() {
        Some(crate::types::IdeRunConfig {
            cwd: req.launch.cwd.clone(),
            target_path: (!req.launch.program.trim().is_empty())
                .then(|| req.launch.program.clone()),
            env_file: req.launch.env_file.clone(),
            inherit_shell_env: req.launch.inherit_shell_env.unwrap_or(true),
            sdk_path: req.launch.sdk_path.clone(),
            ..Default::default()
        })
    } else {
        None
    };
    let (loaded_proj, effective_env) = ctx
        .ide()
        .environments
        .build_effective_env_with_loaded_opts(
            &ctx.pool(),
            ctx.secrets(),
            &req.target,
            run_config.as_ref().or(adhoc_cfg.as_ref()),
            false,
            has_root_auth,
        )
        .await?;
    let netbridge = match loaded_proj.network_bridge.as_ref().filter(|nb| nb.enabled) {
        Some(nb) => {
            ctx.ide()
                .netbridge
                .acquire_for_launch_with_confirm(
                    &ctx,
                    &user,
                    &req.target,
                    nb,
                    req.confirm_prod_targets,
                )
                .await?
        }
        None => None,
    };
    let host_key = match req.target.kind {
        IdeTargetKind::Local => "local".to_string(),
        IdeTargetKind::Ssh => req
            .target
            .connection_id
            .as_deref()
            .map(|c| format!("ssh:{c}"))
            .unwrap_or_else(|| "local".to_string()),
    };
    let registered_sdks =
        crate::toolchains::load_registered_local_sdks_by_host(&ctx.pool(), &host_key).await;
    let go_build_tags = loaded_proj.go_build_tags.clone();
    let project_env = Some(loaded_proj);
    let plugin_adapters = ctx.ide().plugins.active_dap_adapters();
    let start_ctx = DapStartContext::new()
        .with_ssh(ssh)
        .with_effective_env(effective_env)
        .with_project_env(project_env)
        .with_go_build_tags(go_build_tags)
        .with_run_config(run_config)
        .with_plugin_adapters(plugin_adapters)
        .with_netbridge(netbridge)
        .with_caller_is_root(has_root_auth)
        .with_owner_user_id(&user.id)
        .with_registered_sdks(registered_sdks);

    let target_for_collab = req.target.clone();
    let owner_id = user.id.clone();
    let (session, mut rx) = otto_telemetry::context::measure_result("ide.dap.launch", async {
        ctx.ide().dap.start_session_async(req, start_ctx)
    })
    .await?;
    ctx.ide()
        .collab
        .publish_debug_snapshot(Some(&target_for_collab), Some(&owner_id), &session);

    let engine = ctx.ide().clone();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(snap) => {
                    engine.collab.publish_debug_snapshot(
                        Some(&target_for_collab),
                        Some(&owner_id),
                        &snap,
                    );
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });

    Ok(Json(IdeDebugSessionResp { session }))
}

pub(super) async fn list_debug_sessions(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<IdeDebugSessionsResp>> {
    let sessions = ctx.ide().dap.list_sessions_for_user(&user);
    Ok(Json(IdeDebugSessionsResp { sessions }))
}

/// `POST /ide/debug/unity/instances`: the Unity Editor that has the project open
/// (read-only: one small file read and a PID check, never a connection).
pub(super) async fn unity_instances(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<crate::types::IdeUnityInstancesReq>,
) -> ApiResult<Json<crate::types::IdeUnityInstancesResp>> {
    req.target.validate()?;
    ctx.ide().targets.resolve(&ctx, &user, &req.target).await?;
    let mut editors = Vec::new();
    if req.target.kind == IdeTargetKind::Local {
        let root = tokio::fs::canonicalize(&req.target.root)
            .await
            .map_err(|e| Error::Invalid(format!("target root: {e}")))?;
        let start = match req.cwd.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            Some(c) => tokio::fs::canonicalize(root.join(c))
                .await
                .ok()
                .filter(|p| p.starts_with(&root)),
            None => Some(root.clone()),
        };
        let project = start.and_then(|s| {
            crate::dap::adapters_dotnet::detect_unity_project_root(&s, &root).map(|(p, _)| p)
        });
        if let Some(project) = project {
            editors.extend(crate::dap::adapters_dotnet::unity::find_unity_editor(&project).await);
        }
    }
    Ok(Json(crate::types::IdeUnityInstancesResp { editors }))
}

pub(super) async fn get_debug_session(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<Json<IdeDebugSessionResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    let session = ctx.ide().dap.get_session(&id)?;
    Ok(Json(IdeDebugSessionResp { session }))
}

pub(super) async fn stream_debug_events(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(q): Query<StreamDeltaQuery>,
) -> ApiResult<Response> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    let dap = ctx.ide().clone();
    let sid = id.clone();
    if q.deltas {
        let (initial, rx) = ctx.ide().dap.subscribe_deltas(&id)?;
        return Ok(build_debug_delta_sse_response(initial, rx, move || {
            dap.dap.get_session(&sid).ok()
        }));
    }
    let rx = ctx.ide().dap.subscribe_events(&id)?;
    let initial = ctx.ide().dap.get_session(&id)?;
    Ok(build_debug_sse_response(initial, rx, move || {
        dap.dap.get_session(&sid).ok()
    }))
}

pub(super) async fn set_debug_breakpoints(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(req): Json<IdeSetBreakpointsReq>,
) -> ApiResult<Json<IdeDebugSessionResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    let owner_target = ctx.ide().dap.session_owner_and_target(&id);
    let session = ctx.ide().dap.set_breakpoints(&id, req).await?;
    ctx.ide().collab.publish_debug_snapshot(
        owner_target.as_ref().map(|(_, t)| t),
        owner_target.as_ref().map(|(o, _)| o.as_str()),
        &session,
    );
    Ok(Json(IdeDebugSessionResp { session }))
}

pub(super) async fn execute_debug_command_with_netbridge(
    ctx: &dyn IdeCtx,
    acting_user: &User,
    id: &str,
    req: IdeDebugCommandReq,
) -> ApiResult<crate::types::IdeDebugSessionSnapshot> {
    if req.action == crate::types::IdeDebugAction::Restart {
        ctx.ide()
            .dap
            .set_session_plugin_adapters(id, ctx.ide().plugins.active_dap_adapters());
        if let Some((target, nb, confirm_prod)) = ctx.ide().dap.session_restart_netbridge_spec(id) {
            let lease = ctx
                .ide()
                .netbridge
                .acquire_for_launch_with_confirm(ctx, acting_user, &target, &nb, confirm_prod)
                .await?;
            ctx.ide().dap.set_session_netbridge(id, lease);
        }
    }
    let owner_target = ctx.ide().dap.session_owner_and_target(id);
    let session = ctx.ide().dap.command(id, req).await?;
    ctx.ide().collab.publish_debug_snapshot(
        owner_target.as_ref().map(|(_, t)| t),
        owner_target.as_ref().map(|(o, _)| o.as_str()),
        &session,
    );
    Ok(session)
}

pub(super) async fn debug_command(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(req): Json<IdeDebugCommandReq>,
) -> ApiResult<Json<crate::types::IdeDebugCommandResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    if req.action == crate::types::IdeDebugAction::HotSwap {
        let owner_target = ctx.ide().dap.session_owner_and_target(&id);
        let (session, notice) = ctx.ide().dap.hot_swap(&id).await?;
        ctx.ide().collab.publish_debug_snapshot(
            owner_target.as_ref().map(|(_, t)| t),
            owner_target.as_ref().map(|(o, _)| o.as_str()),
            &session,
        );
        return Ok(Json(crate::types::IdeDebugCommandResp {
            session,
            notice: Some(notice),
        }));
    }
    let session = execute_debug_command_with_netbridge(&ctx, &user, &id, req).await?;
    Ok(Json(crate::types::IdeDebugCommandResp {
        session,
        notice: None,
    }))
}

pub(super) async fn debug_variables(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(req): Json<IdeDebugVariablesReq>,
) -> ApiResult<Json<IdeDebugVariablesResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    let variables = ctx
        .ide()
        .dap
        .expand_variables(&id, req.variables_reference)
        .await?;
    Ok(Json(IdeDebugVariablesResp { variables }))
}

/// Whether the debuggee listens on `port` yet (a TCP connect to loopback,
/// nothing sent): an agent's start returns as soon as the app is up.
pub(super) async fn debug_port(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(q): Query<IdeDebugPortQuery>,
) -> ApiResult<Json<IdeDebugPortResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    if q.port == 0 || otto_netguard::is_daemon_port(q.port) {
        Err(Error::Invalid(format!(
            "port {} is not a debuggee's",
            q.port
        )))?;
    }
    let live = ctx.ide().dap.get_session(&id)?.state;
    if matches!(live, IdeDebugState::Terminated | IdeDebugState::Error) {
        Err(Error::Conflict("the debug session has ended".into()))?;
    }
    let connect = |host: &'static str| async move {
        let dial = tokio::net::TcpStream::connect((host, q.port));
        matches!(
            tokio::time::timeout(std::time::Duration::from_millis(300), dial).await,
            Ok(Ok(_))
        )
    };
    let open = connect("127.0.0.1").await || connect("::1").await;
    Ok(Json(IdeDebugPortResp { open }))
}

pub(super) async fn debug_evaluate(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(req): Json<IdeDebugEvaluateReq>,
) -> ApiResult<Json<IdeDebugEvaluateResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    let resp = ctx.ide().dap.evaluate(&id, req).await?;
    Ok(Json(resp))
}

pub(super) async fn debug_set_variable(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(req): Json<IdeDebugSetVariableReq>,
) -> ApiResult<Json<IdeDebugSetVariableResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    let resp = ctx.ide().dap.set_variable(&id, req).await?;
    Ok(Json(resp))
}

pub(super) async fn debug_read_memory(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(req): Json<IdeDebugReadMemoryReq>,
) -> ApiResult<Json<IdeDebugReadMemoryResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    Ok(Json(ctx.ide().dap.read_memory(&id, req).await?))
}

pub(super) async fn debug_disassemble(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(req): Json<IdeDebugDisassembleReq>,
) -> ApiResult<Json<IdeDebugDisassembleResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    Ok(Json(ctx.ide().dap.disassemble(&id, req).await?))
}

/// `GET /ide/debug/processes`: attaching to a local process is root-only
/// (`validate_non_root_debug_request`), and so is the list.
pub(super) async fn debug_processes(
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<IdeProcessListResp>> {
    super::require_root_user(&user)?;
    let processes = crate::dap::processes::list_own_processes().await?;
    Ok(Json(IdeProcessListResp { processes }))
}

// ---------------------------------------------------------------------------
// OT-17.01: CI Repro Import, Review & Approved Launch HTTP Handlers
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(super) struct IdeCiReproPlanReq {
    pub target: IdeTargetSpec,
    pub fixture: crate::environments::ci_repro::CiJobFixture,
    #[serde(default)]
    pub available_services: Vec<crate::environments::ci_repro::LocalServiceEndpoint>,
}

pub(super) async fn plan_ci_repro(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeCiReproPlanReq>,
) -> ApiResult<Json<crate::environments::ci_repro::CiReproPlan>> {
    req.target.validate()?;
    let ssh = ctx
        .ide()
        .targets
        .resolve(&ctx, &user, &req.target)
        .await?
        .into_ssh_spec();
    let project_env = ctx
        .ide()
        .environments
        .get_project_env(&ctx.pool(), &req.target)
        .await
        .unwrap_or_default();
    let tc_resp = ctx
        .ide()
        .toolchains
        .list_toolchains_with_opts(
            Some(&ctx.pool()),
            &ctx.ide().targets,
            &req.target,
            ssh.as_ref(),
            Some(&project_env),
            false,
        )
        .await
        .ok();
    let detected_sdks: Vec<crate::types::IdeDetectedSdk> =
        tc_resp.map(|r| r.detected).unwrap_or_default();
    let plan = ctx.ide().environments.plan_ci_repro(
        &req.target,
        &req.fixture,
        project_env,
        detected_sdks,
        req.available_services,
    )?;
    Ok(Json(plan))
}

#[derive(Debug, Deserialize)]
pub(super) struct IdeCiReproSaveReq {
    pub target: IdeTargetSpec,
    pub plan: crate::environments::ci_repro::CiReproPlan,
    pub review: crate::environments::ci_repro::CiReproReviewDecision,
    #[serde(default)]
    pub launch: bool,
    #[serde(default)]
    pub confirm_prod_targets: bool,
}

#[derive(Debug, serde::Serialize)]
pub(super) struct IdeCiReproSaveResp {
    pub run_config: crate::types::IdeRunConfig,
    pub keychain_secret_bindings: Vec<String>,
    pub runtime_only_secret_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<crate::types::IdeRunState>,
}

pub(super) async fn save_ci_repro(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeCiReproSaveReq>,
) -> ApiResult<Json<IdeCiReproSaveResp>> {
    let has_root_auth = otto_core::auth::root_authority(&user);
    req.target.validate()?;
    if req.target.kind == IdeTargetKind::Local {
        super::require_root_user(&user)?;
    }
    let ssh = ctx
        .ide()
        .targets
        .resolve_write(&ctx, &user, &req.target)
        .await?
        .into_ssh_spec();
    let resolved = ctx
        .ide()
        .environments
        .save_reviewed_ci_repro(
            &ctx.pool(),
            &req.target,
            &req.plan,
            &req.review,
            has_root_auth,
        )
        .await?;
    let runtime_only_secret_keys: Vec<String> =
        resolved.runtime_only_secrets.keys().cloned().collect();
    let mut launched_run = None;
    if req.launch {
        let proj_nb = ctx
            .ide()
            .environments
            .get_project_env(&ctx.pool(), &req.target)
            .await?
            .network_bridge;
        let netbridge = match proj_nb.as_ref().filter(|nb| nb.enabled) {
            Some(nb) => {
                ctx.ide()
                    .netbridge
                    .acquire_for_launch_with_confirm(
                        &ctx,
                        &user,
                        &req.target,
                        nb,
                        req.confirm_prod_targets,
                    )
                    .await?
            }
            None => None,
        };
        let mut launch_cfg = resolved.run_config.clone();
        // Inject runtime-only secrets ONLY into the ad-hoc launch payload, never persisted.
        for (k, v) in &resolved.runtime_only_secrets {
            launch_cfg.env_overrides.insert(k.clone(), v.clone());
        }
        let start_req = IdeStartRunReq {
            target: req.target.clone(),
            config_id: if resolved.runtime_only_secrets.is_empty() {
                Some(resolved.run_config.id.clone())
            } else {
                None
            },
            adhoc: if resolved.runtime_only_secrets.is_empty() {
                None
            } else {
                Some(launch_cfg)
            },
            project_folders: Vec::new(),
            maven_profiles: Vec::new(),
            spring_profiles: Vec::new(),
            skip_tests: false,
            offline: false,
            coverage: false,
            confirm_prod_targets: req.confirm_prod_targets,
            device_id: None,
            device_platform: None,
            rerun_failed_of: None,
        };
        let run = ctx
            .ide()
            .environments
            .start_run_with_netbridge(
                &ctx.pool(),
                ctx.secrets(),
                &ctx.ide().targets,
                Some(&ctx.ide().projects),
                Some(&user),
                start_req,
                ssh,
                netbridge,
            )
            .await?;
        launched_run = Some(run);
    }
    Ok(Json(IdeCiReproSaveResp {
        run_config: resolved.run_config,
        keychain_secret_bindings: resolved.keychain_secret_bindings.into_keys().collect(),
        runtime_only_secret_keys,
        run: launched_run,
    }))
}

// ---------------------------------------------------------------------------
// OT-17.02: Source-Binding Verification, Acknowledgement & Revision Reader
// ---------------------------------------------------------------------------

pub(super) async fn debug_source_binding(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<Json<crate::dap::source_binding::SourceBindingReport>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    let report = ctx.ide().dap.verify_session_source_binding(&id).await?;
    Ok(Json(report))
}

pub(super) async fn debug_ack_source_binding(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<Json<IdeOkResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    ctx.ide().dap.acknowledge_stale_source_binding(&id)?;
    Ok(Json(IdeOkResp { ok: true }))
}

#[derive(Debug, Deserialize)]
pub(super) struct DebugSourceRevisionQuery {
    pub path: String,
    pub revision: String,
}

#[derive(Debug, serde::Serialize)]
pub(super) struct DebugSourceRevisionResp {
    pub path: String,
    pub revision: String,
    pub content: String,
}

pub(super) async fn debug_source_revision(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(q): Query<DebugSourceRevisionQuery>,
) -> ApiResult<Json<DebugSourceRevisionResp>> {
    ctx.ide().authorize_debug_session(&user, &id)?;
    let content = ctx
        .ide()
        .dap
        .read_matching_source_revision(&id, &q.path, &q.revision)
        .await?;
    Ok(Json(DebugSourceRevisionResp {
        path: q.path,
        revision: q.revision,
        content,
    }))
}

#[cfg(test)]
mod stream_delta_query_tests {
    use super::*;

    #[test]
    fn accepts_boolean_and_numeric_query_values() {
        for (suffix, expected) in [
            ("", false),
            ("?deltas=0", false),
            ("?deltas=false", false),
            ("?deltas=1", true),
            ("?deltas=true", true),
        ] {
            let uri = format!("/events{suffix}").parse().unwrap();
            assert_eq!(
                Query::<StreamDeltaQuery>::try_from_uri(&uri)
                    .unwrap()
                    .deltas,
                expected
            );
        }
        let uri = "/events?deltas=2".parse().unwrap();
        assert!(Query::<StreamDeltaQuery>::try_from_uri(&uri).is_err());
    }
}
