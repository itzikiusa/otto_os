//! A gRPC call as a workspace sends it: variables, stored secrets and the way
//! out are resolved the way the HTTP engine does, then [`crate::grpc`] makes
//! the call. The axum handlers over this are `otto-server`'s `routes::grpc`.

use http::HeaderMap;
use otto_core::api::{ApiResponse, ExecuteApiReq, ForwardTarget};
use otto_core::auth::AuthContext;
use otto_core::{Error, Id};
use serde_json::{json, Value};

use crate::engine::{
    choose_route, find_unbound_secret, is_agent_caller, open_grpc_route, resolve_environment,
    substitute, unbound_secret_conflict, workspace_allows_local, ApiClientCtx,
};
use crate::grpc::{self, Dial, GrpcDescribeResp, GrpcInvokeReq, GrpcReflectReq, KV};
use crate::secrets::scrub_str;

/// Invoke one method and record it in the history.
pub async fn invoke(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    auth: &AuthContext,
    headers: &HeaderMap,
    mut req: WorkspaceGrpcInvoke,
) -> Result<ApiResponse, Error> {
    // The workspace's explicit opt-in for local/private targets (grpc against a
    // dev server on localhost is a first-class API-client use case) — honoured
    // by reflection AND invoke alike.
    let allow_local = workspace_allows_local(ctx, wid).await;
    let agent = is_agent_caller(headers, auth);
    let (secrets, probe) = resolve_request(
        ctx,
        wid,
        &mut req.request.url,
        &mut req.request.headers,
        Some(&mut req.request.body),
        &req.options,
        agent,
    )
    .await?;
    let actor = &auth.effective_user.id;
    let route = open_grpc_route(ctx, &probe, Some(&req.request.method), actor, !agent).await?;
    let dial = Dial::new(allow_local, &route);
    let mut response = grpc::invoke_and_record(ctx, wid, headers, req.request, dial, &secrets)
        .await
        .map_err(|e| scrub_error(e, &secrets))?;
    if agent {
        crate::secrets::scrub_secrets(&mut response, &secrets);
    }
    Ok(response)
}

/// List services and methods by server reflection.
pub async fn reflect(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    auth: &AuthContext,
    headers: &HeaderMap,
    mut req: WorkspaceGrpcReflect,
) -> Result<GrpcDescribeResp, Error> {
    let allow_local = workspace_allows_local(ctx, wid).await;
    let agent = is_agent_caller(headers, auth);
    let (secrets, probe) = resolve_request(
        ctx,
        wid,
        &mut req.request.url,
        &mut req.request.headers,
        None,
        &req.options,
        agent,
    )
    .await?;
    let actor = &auth.effective_user.id;
    let route = open_grpc_route(ctx, &probe, None, actor, !agent).await?;
    grpc::reflect(&req.request, Dial::new(allow_local, &route))
        .await
        .map_err(|e| scrub_error(e, &secrets))
}

/// What the workspace adds to a call: where the variables come from, what a
/// person confirmed, and the way out (as in [`ExecuteApiReq`]).
#[derive(serde::Deserialize, Default)]
pub struct GrpcOptions {
    #[serde(default)]
    pub environment_id: Option<Id>,
    #[serde(default)]
    pub vars: Option<Value>,
    #[serde(default)]
    pub confirm_new_host: bool,
    #[serde(default)]
    pub k8s_route: Option<ForwardTarget>,
    #[serde(default)]
    pub send_direct: bool,
    #[serde(default)]
    pub confirm_target: Option<String>,
}

#[derive(serde::Deserialize)]
pub struct WorkspaceGrpcInvoke {
    #[serde(flatten)]
    pub request: GrpcInvokeReq,
    #[serde(flatten)]
    pub options: GrpcOptions,
}

#[derive(serde::Deserialize)]
pub struct WorkspaceGrpcReflect {
    #[serde(flatten)]
    pub request: GrpcReflectReq,
    #[serde(flatten)]
    pub options: GrpcOptions,
}

/// Resolve JSON string values after parsing, so quotes/newlines in environment
/// values cannot corrupt the message container. Protobuf still validates types.
pub fn substitute_message(
    body: &str,
    vars: &serde_json::Map<String, Value>,
) -> Result<String, Error> {
    fn visit(value: &mut Value, vars: &serde_json::Map<String, Value>) {
        match value {
            Value::String(text) => {
                *text = substitute(text, vars);
            }
            Value::Array(values) => values.iter_mut().for_each(|v| visit(v, vars)),
            Value::Object(values) => values.values_mut().for_each(|v| visit(v, vars)),
            _ => {}
        }
    }
    let mut value: Value =
        serde_json::from_str(if body.trim().is_empty() { "{}" } else { body })
            .map_err(|e| Error::Invalid(format!("Invalid gRPC message JSON: {e}")))?;
    visit(&mut value, vars);
    Ok(value.to_string())
}

/// Fill `{{variables}}` into the call and check where its secrets go. Returns the
/// values to scrub from what comes back, and the settled route.
#[allow(clippy::too_many_arguments)]
pub async fn resolve_request(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    url: &mut String,
    metadata: &mut [KV],
    body: Option<&mut String>,
    options: &GrpcOptions,
    agent: bool,
) -> Result<(Vec<String>, ExecuteApiReq), Error> {
    let repo = ctx.repo();
    let (mut vars, env, blob) =
        resolve_environment(ctx, &repo, wid, options.environment_id.as_ref()).await?;
    let bind_vars = vars.clone();
    if let Some(overrides) = &options.vars {
        let overrides = overrides
            .as_object()
            .ok_or_else(|| Error::Invalid("vars must be a JSON object".into()))?;
        vars.extend(overrides.clone());
    }
    // Use the existing HTTP binding policy on the unresolved transport input.
    let mut probe: ExecuteApiReq = serde_json::from_value(json!({
        "method":"POST", "url":url, "headers":metadata, "body":body.as_deref().map(String::as_str).unwrap_or(""),
        "body_mode":"json", "auth":{"type":"none"}, "k8s_route":options.k8s_route,
        "send_direct":options.send_direct, "confirm_target":options.confirm_target
    }))
    .map_err(|e| Error::Internal(format!("execution probe: {e}")))?;
    choose_route(&mut probe, env.as_ref().and_then(|e| e.k8s_route.as_ref()))?;
    let keys = env
        .as_ref()
        .map(|e| e.secret_keys.as_slice())
        .unwrap_or(&[]);
    let secrets = Some(ctx.secrets());
    let unbound = find_unbound_secret(
        &repo, secrets, wid, &probe, &vars, &bind_vars, &blob, keys, None,
    )
    .await?;
    if let Some(unbound) = unbound.filter(|_| agent || !options.confirm_new_host) {
        return Err(unbound_secret_conflict(&unbound, agent).into());
    }
    let secrets: Vec<String> = blob.values().cloned().collect();
    // Validate/resolve the body before mutating the URL or metadata.
    if let Some(body) = body {
        *body = substitute_message(body, &vars)?;
    }
    *url = substitute(url, &vars);
    probe.url.clone_from(url);
    for header in metadata {
        header.key = substitute(&header.key, &vars);
        header.value = substitute(&header.value, &vars);
    }
    Ok((secrets, probe))
}

fn scrub_error(error: Error, secrets: &[String]) -> Error {
    match error {
        Error::Invalid(message) => Error::Invalid(scrub_str(&message, secrets)),
        Error::Upstream(message) => Error::Upstream(scrub_str(&message, secrets)),
        error => error,
    }
}
