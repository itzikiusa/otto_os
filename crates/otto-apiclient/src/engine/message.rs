//! Saved requests whose transport is `message`: they go to a message broker
//! instead of a URL. The engine resolves what every request has (environment,
//! variables, secrets, assertions, extractions) and hands the delivery to the
//! host ([`ApiClientCtx::send_message`], `otto-messaging` behind it).

use super::*;

/// `extras.transport` of a message.
pub const MESSAGE_TRANSPORT: &str = "message";

/// Whether `request` is a message.
pub fn is_message(request: &ApiRequest) -> bool {
    request
        .extras
        .as_ref()
        .and_then(|extras| extras.get("transport"))
        .and_then(Value::as_str)
        == Some(MESSAGE_TRANSPORT)
}

/// The broker kind and the connection id a message goes to. Both are stored
/// as they are, never as a `{{variable}}`, so who has to confirm is known
/// before anything runs.
pub fn message_connection(request: &ApiRequest) -> Option<(String, Id)> {
    let target = request.extras.as_ref()?.pointer("/message/target")?;
    let text = |key: &str| {
        target
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let kind = text("kind")?;
    let id = match kind.as_str() {
        "kafka" => text("cluster_id"),
        "sqs" => text("account_id"),
        _ => text("connection_id"),
    }?;
    Some((kind, id))
}

/// Where a message goes, for an approval card: the connection's own name (never
/// a label stored with the request, which an agent could have written) and the
/// destination with `vars` filled in.
pub(crate) async fn message_approval_target(
    repo: &ApiClientRepo,
    request: &ApiRequest,
    vars: &serde_json::Map<String, Value>,
) -> Option<String> {
    let (kind, id) = message_connection(request)?;
    let name = otto_state::MessageConnectionsRepo::new(repo.pool().clone())
        .target_name(&kind, &id)
        .await
        .unwrap_or(id);
    let target = request.extras.as_ref()?.pointer("/message/target")?;
    let parts: Vec<String> = [
        "topic",
        "queue_url",
        "exchange",
        "routing_key",
        "destination",
    ]
    .iter()
    .filter_map(|key| target.get(key).and_then(Value::as_str))
    .filter(|v| !v.is_empty())
    .map(|v| substitute(v, vars))
    .collect();
    let copies = request
        .extras
        .as_ref()
        .and_then(|extras| extras.pointer("/message/count"))
        .and_then(Value::as_u64)
        .filter(|n| *n > 1)
        .map(|n| format!(" × {n}"))
        .unwrap_or_default();
    Some(format!(
        "{} message to '{name}' {}{copies}",
        kind.to_ascii_uppercase(),
        parts.join(" / ")
    ))
}

/// One saved message on its way to the host.
pub struct MessageSend<'a> {
    pub wid: &'a Id,
    pub actor: &'a Id,
    pub request: &'a ApiRequest,
    /// The effective variables, Keychain values included.
    pub vars: &'a serde_json::Map<String, Value>,
    /// The environment's own variables, without overrides or chained values.
    pub env_vars: &'a serde_json::Map<String, Value>,
    pub env_blob: &'a BTreeMap<String, String>,
    pub secret_keys: &'a [String],
    pub environment_id: Option<&'a Id>,
    /// An agent's send: it can never confirm anything.
    pub agent: bool,
    /// Connections a PERSON confirmed for this send or run. Leave it empty
    /// for an agent.
    pub confirmed: &'a [Id],
    /// A person agreed to send a stored secret to a connection it is new to.
    pub confirm_new_host: bool,
    /// Who sends it, for history (see [`caller_source`]); `None` keeps the
    /// send out of the history, as automation steps are.
    pub source: Option<(Value, Option<Id>)>,
}

/// What came of it. `response` carries the broker's answer as a JSON body, so
/// assertions and extractions read it like any other response.
pub struct MessageSent {
    pub response: ApiResponse,
    /// `kafka://orders-staging/orders`, for people.
    pub target: String,
    /// Why this is not a success: returned, refused or unknown.
    pub failure: Option<String>,
    pub history_id: Option<Id>,
}

/// [`run_saved`] for a message.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_saved_message(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    user: &User,
    request: ApiRequest,
    mut vars: serde_json::Map<String, Value>,
    environment: Option<ApiEnvironment>,
    env_blob: BTreeMap<String, String>,
    auth: &AuthContext,
    headers: &HeaderMap,
    req: RunSavedRequestReq,
) -> EngineResult<RunSavedRequestResp> {
    let env_vars = vars.clone();
    if let Some(overrides) = &req.vars {
        let overrides = overrides
            .as_object()
            .ok_or_else(|| EngineError::Invalid("vars must be a JSON object".into()))?;
        check_override_vars(overrides).map_err(EngineError::Invalid)?;
        vars.extend(overrides.clone());
    }
    let (kind, connection) = message_connection(&request).ok_or_else(|| {
        EngineError::Invalid(format!("'{}' has no message connection yet", request.name))
    })?;
    if !req.confirm {
        return Err(EngineError::Conflict(format!(
            "needs_confirm=method: '{}' delivers a {kind} message; re-send with confirm:true",
            request.name
        )));
    }
    let secret_keys = environment
        .as_ref()
        .map(|env| env.secret_keys.clone())
        .unwrap_or_default();
    let agent = is_agent_caller(headers, auth) || otto_core::auth::request_is_agent();
    let confirmed: &[Id] = if agent {
        &[]
    } else {
        std::slice::from_ref(&connection)
    };
    let sent = ctx
        .send_message(MessageSend {
            wid,
            actor: &user.id,
            request: &request,
            vars: &vars,
            env_vars: &env_vars,
            env_blob: &env_blob,
            secret_keys: &secret_keys,
            environment_id: environment.as_ref().map(|env| &env.id),
            agent,
            confirmed,
            confirm_new_host: req.confirm_new_host && !agent,
            source: Some(caller_source(headers)),
        })
        .await?;
    let mut response = sent.response;
    if req.shape.as_deref() == Some("agent") {
        shape_agent(&mut response);
    }
    Ok(RunSavedRequestResp {
        history_id: sent.history_id.unwrap_or_default(),
        request_id: request.id,
        name: request.name,
        response,
        resolved: ApiResolvedRequest {
            method: request.method,
            url: sent.target,
            environment_id: environment.as_ref().map(|env| env.id.clone()),
            environment: environment.map(|env| env.name),
            secrets_used: secret_keys
                .iter()
                .filter(|key| env_blob.contains_key(*key))
                .cloned()
                .collect(),
        },
        jwt_claims: None,
        warnings: sent.failure.into_iter().collect(),
        script_tests: Value::Array(Vec::new()),
    })
}

/// [`run_step`] for a message: sent once, never again when its outcome is
/// unknown. A step fails unless the broker confirmed every copy.
pub(crate) async fn run_message_step(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    step: &Value,
    vars: &mut serde_json::Map<String, Value>,
    request: ApiRequest,
    actor: &Id,
    binding: Option<&StepSecretBinding>,
) -> ApiRunStepResult {
    let none = (serde_json::Map::new(), BTreeMap::new());
    let sent = ctx
        .send_message(MessageSend {
            wid,
            actor,
            request: &request,
            vars: &*vars,
            env_vars: binding.map_or(&none.0, |b| &b.env_vars),
            env_blob: binding.map_or(&none.1, |b| &b.env_blob),
            secret_keys: binding.map(|b| b.secret_keys.as_slice()).unwrap_or(&[]),
            environment_id: None,
            agent: binding.is_none_or(|b| b.enforce),
            confirmed: binding
                .map(|b| b.confirmed_messages.as_slice())
                .unwrap_or(&[]),
            // A person's run is theirs to aim, as for an HTTP step.
            confirm_new_host: binding.is_some_and(|b| !b.enforce),
            source: None,
        })
        .await;
    let sent = match sent {
        Ok(sent) => sent,
        Err(error) => return not_sent(request.id, request.name, error.to_string()),
    };
    let resp = &sent.response;
    let body = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
    let outcome = StepOutcome {
        status: Some(resp.status),
        duration_ms: resp.duration_ms,
        body: &body,
        body_text: &resp.body,
        headers: &resp.headers,
    };
    let (mut assertions, mut ok) = eval_step_assertions(step, &outcome);
    // A step may expect a refusal: its assertions decide, like an HTTP 4xx.
    // Without any, only a confirmed message passes.
    let expects = step
        .get("assertions")
        .and_then(Value::as_array)
        .is_some_and(|list| !list.is_empty());
    if sent.failure.is_some() && !expects {
        ok = false;
    }
    let misses = apply_extractions(step, &outcome, vars);
    if !misses.is_empty() {
        ok = false;
        if let Some(list) = assertions.as_array_mut() {
            list.extend(
                misses
                    .into_iter()
                    .map(|desc| json!({"desc": desc, "passed": false, "actual": Value::Null})),
            );
        }
    }
    ApiRunStepResult {
        request_id: request.id,
        name: request.name,
        status: Some(resp.status),
        duration_ms: resp.duration_ms,
        ok,
        assertions,
        error: sent.failure.filter(|_| !ok),
        response_excerpt: None,
    }
}
