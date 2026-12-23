//! The two execute paths: ad-hoc `execute_service` and saved-request `run_saved`.

use super::*;

/// Serialize a response for history without cloning `body_base64` (up to 6.7 MB)
/// or >64 KB response bodies: truncates `body` to [`HISTORY_BODY_MAX`] BEFORE
/// `serde_json::to_value` + secret scrubbing, then restores `resp` in place.
pub(crate) fn history_response_value(
    resp: &mut ApiResponse,
    secret_values: &[String],
    scrub: bool,
) -> Value {
    let body_base64 = std::mem::take(&mut resp.body_base64);
    let orig_truncated = resp.truncated;
    let orig_body = if resp.body.len() > HISTORY_BODY_MAX {
        let mut end = HISTORY_BODY_MAX;
        while !resp.body.is_char_boundary(end) {
            end -= 1;
        }
        let preview = resp.body[..end].to_string();
        resp.truncated = true;
        Some(std::mem::replace(&mut resp.body, preview))
    } else {
        None
    };
    let mut stored = serde_json::to_value(&*resp).unwrap_or(Value::Null);
    if let Some(full_body) = orig_body {
        resp.body = full_body;
    }
    resp.truncated = orig_truncated;
    resp.body_base64 = body_base64;
    if scrub {
        api_secrets::scrub_response_json(&mut stored, secret_values);
    }
    stored
}

/// Run the saved request `id` (HTTP transport only) the way an agent or tool
/// replays it: its stored scripts, settings and GraphQL variables, the
/// environment (+ `vars` overrides), the confirmations (`confirm` for an
/// unsafe method, `confirm_new_host` for a new or unbound host), then send,
/// scrub every resolved secret and record history. The caller has checked
/// the Editor role (`POST …/requests/{id}/execute`).
pub async fn run_saved(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    id: &Id,
    user: &User,
    auth: &AuthContext,
    headers: &HeaderMap,
    req: RunSavedRequestReq,
) -> EngineResult<RunSavedRequestResp> {
    run_saved_within(ctx, wid, id, user, auth, headers, req, None).await
}

/// `scheme://host[:port]` of an HTTP address; the port only when it is not the
/// scheme's own.
pub fn origin_of(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    url.host_str()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization())
}

/// The origin a redirect of `url` with this `Location` leads to; `None` when it
/// is not an HTTP address.
pub fn redirect_origin(url: &str, location: &str) -> Option<String> {
    let next = reqwest::Url::parse(url).ok()?.join(location).ok()?;
    origin_of(next.as_str())
}

/// Headers that make a server read another host or method than the address and
/// the method say.
pub fn is_override_header(name: &str) -> bool {
    [
        "host",
        "x-http-method",
        "x-http-method-override",
        "x-method-override",
    ]
    .contains(&name.trim().to_ascii_lowercase().as_str())
}

/// Hold a send to a GET of the `origin` a person approved, as the request and
/// its environment are NOW, and to no redirect at all: its own setting is
/// ignored, so the answer's `Location` is shown and never visited.
fn hold_to(
    origin: &str,
    exec: &mut ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
) -> EngineResult<()> {
    let same = origin_of(&substitute(&exec.url, vars)).as_deref() == Some(origin);
    let overrides = enabled_kv(&exec.headers)
        .iter()
        .any(|(name, _)| is_override_header(&substitute(name, vars)));
    let get = exec.method.eq_ignore_ascii_case("GET");
    if !same || !get || overrides || exec.k8s_route.is_some() {
        return Err(EngineError::Conflict(format!(
            "The request no longer is a GET to {origin}, so it was not sent"
        )));
    }
    exec.follow_redirects = Some(false);
    Ok(())
}

/// [`run_saved`], held to the `only` origin when one is given ([`hold_to`]).
#[allow(clippy::too_many_arguments)]
pub async fn run_saved_within(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    id: &Id,
    user: &User,
    auth: &AuthContext,
    headers: &HeaderMap,
    req: RunSavedRequestReq,
    only: Option<&str>,
) -> EngineResult<RunSavedRequestResp> {
    let repo = ctx.repo_for(&user.id).await?;
    let (request, (mut vars, environment, env_blob)) = tokio::try_join!(
        async { repo.get_request(id).await.map_err(EngineError::from) },
        resolve_environment(ctx, &repo, wid, req.environment_id.as_ref()),
    )?;
    ensure_in_workspace(&repo, &request.workspace_id, wid)?;
    let extras = request.extras.clone().unwrap_or(Value::Null);
    let transport = extras
        .get("transport")
        .and_then(Value::as_str)
        .unwrap_or("http");
    if transport == MESSAGE_TRANSPORT && only.is_none() {
        return run_saved_message(
            ctx,
            wid,
            user,
            request,
            vars,
            environment,
            env_blob,
            auth,
            headers,
            req,
        )
        .await;
    }
    if transport != "http" {
        return Err(EngineError::Invalid(format!(
            "'{transport}' requests are not runnable through saved execute (HTTP only)"
        )));
    }

    let mut exec = request_to_execute(&request);
    apply_extras_settings(&extras, &mut exec);
    choose_route(
        &mut exec,
        environment.as_ref().and_then(|env| env.k8s_route.as_ref()),
    )?;
    let graphql_vars = if exec.body_mode == "graphql" {
        Some(parse_graphql_variables(&extras).map_err(EngineError::Invalid)?)
    } else {
        None
    };
    exec.timeout_ms = req
        .timeout_ms
        .or(exec.timeout_ms)
        .map(|timeout| timeout.clamp(1, 60_000));
    let env_vars = vars.clone();
    if let Some(overrides) = &req.vars {
        let overrides = overrides
            .as_object()
            .ok_or_else(|| EngineError::Invalid("vars must be a JSON object".into()))?;
        check_override_vars(overrides).map_err(EngineError::Invalid)?;
        for (key, value) in overrides {
            vars.insert(key.clone(), value.clone());
        }
    }

    let secret_keys: Vec<String> = environment
        .as_ref()
        .map(|env| env.secret_keys.clone())
        .unwrap_or_default();
    // Scripts see `{{KEY}}` placeholders, never Keychain values (they are
    // substituted at send, after the binding check below).
    let script_secrets = ScriptSecrets::new(&vars, &env_blob, &secret_keys);

    // Pre-request script: same mutable request + variables surface as automation steps.
    let pre_code = extras
        .pointer("/scripts/pre")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !pre_code.trim().is_empty() {
        let script_req = ScriptRequest {
            method: exec.method.clone(),
            url: exec.url.clone(),
            headers: exec.headers.clone(),
            body: exec.body.clone(),
        };
        let svars = script_secrets.script_vars(&vars);
        let mut out = api_scripts::run_pre_request_isolated(pre_code, &script_req, &svars).await;
        if let Some(error) = out.error.take() {
            let error =
                api_secrets::scrub_str(&error, &env_blob.values().cloned().collect::<Vec<_>>());
            return Err(EngineError::Invalid(format!(
                "pre-request script failed: {error}"
            )));
        }
        script_secrets
            .check_pre(pre_code, &script_req, &out)
            .map_err(EngineError::Invalid)?;
        script_secrets.restore(&mut out.vars);
        if let Some(mutated) = out.request {
            exec.method = mutated.method;
            exec.url = mutated.url;
            exec.headers = mutated.headers;
            exec.body = mutated.body;
        }
        merge_string_vars(&mut vars, &out.vars);
    }

    if let Some(gql_vars) = graphql_vars {
        exec.body = json!({"query": exec.body, "variables": gql_vars}).to_string();
    }

    if let Some(origin) = only {
        hold_to(origin, &mut exec, &vars)?;
    }

    let env_secret_values: Vec<String> = env_blob.values().cloned().collect();
    let resolved_url_before_auth =
        api_secrets::scrub_str(&substitute(&exec.url, &vars), &env_secret_values);
    let method = exec.method.to_ascii_uppercase();
    if !is_safe_method(&method) && !req.confirm {
        return Err(EngineError::Conflict(format!(
            "needs_confirm=method: {method} '{}' → {resolved_url_before_auth} is not a safe method; re-send with confirm:true",
            request.name
        )));
    }

    if is_agent_authored(&request) && !req.confirm_new_host {
        if let Some(host) = host_of(&substitute(&exec.url, &vars)) {
            // Only the urls (r3-07-06) — not every request body and 500 full
            // history rows, ~35 MB of JSON per agent send at worst.
            let (request_urls, history_urls) = repo.known_host_urls(wid).await?;
            if !hosts_from_urls(&request_urls, &history_urls, &vars).contains(&host) {
                return Err(EngineError::Conflict(format!(
                    "needs_confirm=new_host: host '{host}' is not used by any human-authored request or run in this workspace; re-send with confirm_new_host:true"
                )));
            }
        }
    }

    // Secret ↔ host binding, exactly as ad-hoc execute: an agent can rewrite
    // a saved request (upsert), override `{{base_url}}` (`vars`) or mutate the
    // URL in a pre-request script, so a stored secret leaving its bound host
    // needs a PERSON's confirmation here too — the agent-authored new-host
    // speed bump above is self-confirmable and does not cover secrets.
    let agent = is_agent_caller(headers, auth);
    let checked = inspect_secret_bindings(
        agent,
        &repo,
        Some(ctx.secrets()),
        wid,
        &exec,
        &vars,
        &env_vars,
        &env_blob,
        &secret_keys,
        None,
    )
    .await?;
    if let Some(unbound) = &checked.unbound {
        if agent || !req.confirm_new_host {
            return Err(unbound_secret_conflict(unbound, agent));
        }
    }
    if !agent {
        let confirmed = checked.unbound.as_ref().map(|_| exec.url.as_str());
        record_person_bindings_with(
            ctx.secrets(),
            &exec,
            &vars,
            &env_vars,
            confirmed,
            &checked.marker_owners,
        )
        .await;
    }

    exec =
        resolve_exec_auth_with_prefetched(&repo, ctx.secrets(), wid, &exec, &checked.marker_owners)
            .await
            .map_err(EngineError::Invalid)?;
    let (secret_names, secret_values) = collect_secrets(
        &env_blob,
        environment
            .as_ref()
            .map(|env| env.secret_keys.as_slice())
            .unwrap_or(&[]),
        &exec.auth,
    );
    let resolved_url = api_secrets::scrub_str(&substitute(&exec.url, &vars), &secret_values);
    let mut request_snapshot = json!({
        "request_id": request.id,
        "name": request.name,
        "method": exec.method,
        "url": api_secrets::scrub_str(&exec.url, &secret_values),
        "headers": api_secrets::mask_kv_rows(&exec.headers),
        "query": api_secrets::mask_kv_rows(&exec.query),
        "body_mode": exec.body_mode,
        "body": api_secrets::scrub_str(&exec.body, &secret_values),
        "auth": api_secrets::redact_auth(&exec.auth),
        "environment_id": req.environment_id,
        "ssh_connection_id": exec.ssh_connection_id,
        "k8s_route": exec.k8s_route,
    });
    let (source, session_id) = caller_source(headers);
    let (route, allow_local) = tokio::join!(
        open_route(ctx, &exec, &vars, &user.id, !agent),
        workspace_allows_local(ctx, wid),
    );
    let route = match route {
        Ok(route) => route,
        Err(error) if is_route_refusal(&error) => return Err(saved_run_refusal(error)),
        Err(error) => {
            let error = api_secrets::scrub_str(&route_error_text(error), &secret_values);
            record_history(
                ctx,
                &repo,
                NewApiHistory {
                    workspace_id: wid.clone(),
                    method: method.clone(),
                    url: resolved_url,
                    status: None,
                    duration_ms: None,
                    request: request_snapshot,
                    response: json!({"error": error}),
                },
                &source,
                session_id,
                Some(request.id.clone()),
            )
            .await;
            return Err(EngineError::Upstream(error));
        }
    };
    route.record(&mut request_snapshot);
    let mut response = match build_and_send_captured(
        &jar_scope(wid, &user.id),
        &exec,
        &vars,
        route.via(),
        allow_local,
        checked.uses_env_secret,
        BodyCapture::Full,
    )
    .await
    {
        Ok((mut response, raw)) => {
            // Image preview only: this route serves agents/tools, never the
            // UI's "Save to disk", so nothing is parked for download.
            attach_body(&mut response, raw, None);
            response
        }
        Err(error) => {
            let error = api_secrets::scrub_str(&error, &secret_values);
            record_history(
                ctx,
                &repo,
                NewApiHistory {
                    workspace_id: wid.clone(),
                    method: method.clone(),
                    url: resolved_url,
                    status: None,
                    duration_ms: None,
                    request: request_snapshot,
                    response: json!({"error": error}),
                },
                &source,
                session_id,
                Some(request.id.clone()),
            )
            .await;
            return Err(EngineError::Upstream(error));
        }
    };

    let mut warnings = Vec::new();
    let mut tests = Vec::new();
    let post_code = extras
        .pointer("/scripts/post")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !post_code.trim().is_empty() {
        let mut response_headers = BTreeMap::new();
        if let Some(headers) = response.headers.as_array() {
            for header in headers {
                let key = header.get("key").and_then(Value::as_str).unwrap_or("");
                let value = header.get("value").and_then(Value::as_str).unwrap_or("");
                if !key.is_empty() {
                    response_headers.insert(key.to_ascii_lowercase(), value.to_string());
                }
            }
        }
        let script_response = ScriptResponse {
            code: response.status,
            status: response.status_text.clone(),
            response_time: response.duration_ms,
            headers: response_headers,
            body_text: response.body.clone(),
        };
        let script_secrets = ScriptSecrets::new(&vars, &env_blob, &secret_keys);
        let mut out = api_scripts::run_post_response_isolated(
            post_code,
            &script_response,
            &script_secrets.script_vars(&vars),
        )
        .await;
        if out.error.is_none() {
            script_secrets.restore(&mut out.vars);
            merge_string_vars(&mut vars, &out.vars);
        }
        tests.extend(
            out.tests
                .into_iter()
                .map(|test| json!({"desc": test.name, "passed": test.passed})),
        );
        if let Some(error) = out.error {
            warnings.push(format!("post-response script failed: {error}"));
        }
    }

    api_secrets::scrub_secrets(&mut response, &secret_values);
    if req.shape.as_deref() == Some("agent") {
        shape_agent(&mut response);
    }
    let jwt_claims = if req.decode_jwt == Some(false) {
        None
    } else {
        let claims = api_secrets::jwt_claims(&response.body);
        if claims.is_some() {
            response.body = api_secrets::mask_jwts(&response.body);
            if let Some(headers) = response.headers.as_array_mut() {
                for header in headers {
                    if let Some(Value::String(value)) = header.get_mut("value") {
                        *value = api_secrets::mask_jwts(value);
                    }
                }
            }
        }
        claims
    };
    let stored_resp = history_response_value(&mut response, &[], false);
    let history_id = record_history(
        ctx,
        &repo,
        NewApiHistory {
            workspace_id: wid.clone(),
            method: method.clone(),
            url: resolved_url.clone(),
            status: Some(response.status as i64),
            duration_ms: Some(response.duration_ms),
            request: request_snapshot,
            response: stored_resp,
        },
        &source,
        session_id,
        Some(request.id.clone()),
    )
    .await
    .unwrap_or_default();

    let result = RunSavedRequestResp {
        history_id,
        request_id: request.id,
        name: request.name,
        response,
        resolved: ApiResolvedRequest {
            method,
            url: resolved_url,
            environment_id: environment.as_ref().map(|env| env.id.clone()),
            environment: environment.map(|env| env.name),
            secrets_used: secret_names,
        },
        jwt_claims,
        warnings,
        script_tests: Value::Array(tests),
    };
    if !secret_values.iter().any(|s| s.len() >= 4) {
        return Ok(result);
    }
    let mut serialized =
        serde_json::to_value(result).map_err(|e| EngineError::Internal(e.to_string()))?;
    api_secrets::scrub_json(&mut serialized, &secret_values);
    serde_json::from_value(serialized).map_err(|e| EngineError::Internal(e.to_string()))
}

/// The execute path itself, for internal callers (a workflow `api_run` step):
/// they call this, never the HTTP handler with fabricated extractors.
/// `headers` carries the caller attribution (`x-otto-agent`, session id) that
/// history and the agent secret-scrubbing rules read; `auth` is the request's
/// credential (an automation passes [`AuthContext::automation`]).
/// History snapshot of an ad-hoc request: auth members redacted, header/query
/// rows masked by name, and url/body scrubbed against `secret_values` — the
/// same treatment the saved-request snapshot in [`run_saved`] applies.
pub(crate) fn adhoc_request_snapshot(req: &ExecuteApiReq, secret_values: &[String]) -> Value {
    json!({
        "method": req.method,
        "url": api_secrets::scrub_str(&req.url, secret_values),
        "headers": api_secrets::mask_kv_rows(&req.headers),
        "query": api_secrets::mask_kv_rows(&req.query),
        "body_mode": req.body_mode,
        "body": api_secrets::scrub_str(&req.body, secret_values),
        "auth": api_secrets::redact_auth(&req.auth),
        "environment_id": req.environment_id,
        "ssh_connection_id": req.ssh_connection_id,
        "k8s_route": req.k8s_route,
    })
}

pub async fn execute_service(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    user: &User,
    auth: &AuthContext,
    headers: &HeaderMap,
    mut req: ExecuteApiReq,
) -> EngineResult<ApiResponse> {
    ctx.require_editor(user, wid).await?;
    let repo = ctx.repo_for(&user.id).await?;

    // Resolve the environment variable map (Keychain-backed secrets included),
    // then layer runtime overrides (from post-response scripts / chaining).
    let (mut vars, environment, env_blob) =
        resolve_environment(ctx, &repo, wid, req.environment_id.as_ref()).await?;
    let env_vars = vars.clone();
    if let Some(Value::Object(overrides)) = &req.vars {
        for (k, v) in overrides {
            vars.insert(k.clone(), v.clone());
        }
    }

    // Secret ↔ host binding: the caller chooses the URL here, so a stored
    // secret (a `$secret` marker or a Keychain env variable) must not be
    // resolved for a host it isn't bound to without a PERSON's confirmation —
    // before anything is resolved or sent. A person's send records where
    // each `$secret` marker is bound (see `record_person_bindings`).
    // An IDE debug request: this Mac only, and it counts as the agent's send.
    let debug = req.debug_session_id.clone();
    if let Some(debug_id) = &debug {
        if !is_loopback_url(&substitute(&req.url, &vars))
            || req.ssh_connection_id.is_some()
            || req.k8s_route.is_some()
        {
            return Err(EngineError::Invalid(
                "a debug request goes to this Mac only (http(s) to localhost, 127.0.0.1 or [::1], no tunnel)".into(),
            ));
        }
        if !ctx.live_debug_session(user, debug_id) {
            return Err(EngineError::Invalid(format!(
                "no live debug session '{debug_id}' of yours"
            )));
        }
    }
    // This Mac's own app is not in the environment's cluster.
    let environment_route = environment
        .as_ref()
        .and_then(|env| env.k8s_route.as_ref())
        .filter(|_| debug.is_none());
    choose_route(&mut req, environment_route)?;
    let agent = is_agent_caller(headers, auth) || debug.is_some();
    let secret_keys: &[String] = environment
        .as_ref()
        .map(|env| env.secret_keys.as_slice())
        .unwrap_or(&[]);
    let checked = inspect_secret_bindings(
        agent,
        &repo,
        Some(ctx.secrets()),
        wid,
        &req,
        &vars,
        &env_vars,
        &env_blob,
        secret_keys,
        None,
    )
    .await?;
    if let Some(unbound) = &checked.unbound {
        if agent || !req.confirm_new_host {
            return Err(unbound_secret_conflict(unbound, agent));
        }
    }
    if !agent {
        let confirmed = checked.unbound.as_ref().map(|_| req.url.as_str());
        record_person_bindings_with(
            ctx.secrets(),
            &req,
            &vars,
            &env_vars,
            confirmed,
            &checked.marker_owners,
        )
        .await;
    }
    // An environment secret may sit in any header or body: a redirect to
    // another host is not followed (see `prepare_request_with`).
    let credentialed = checked.uses_env_secret;

    // Snapshot of the request as executed. Secret auth members are REDACTED —
    // history must never become the plaintext copy that defeats the Keychain.
    let (source, session_id) = match &debug {
        Some(debug_id) => (
            json!({"kind": "agent", "session_id": null, "via": "ide_debug", "debug_session_id": debug_id}),
            None,
        ),
        None => caller_source(headers),
    };
    // url/body are scrubbed against the environment's secret values exactly
    // like the saved-request snapshot (a literal `?api_key=…` would otherwise
    // land in History and the `ApiHistoryAppended` broadcast verbatim).
    let (_, snapshot_secrets) = collect_secrets(&env_blob, secret_keys, &req.auth);
    let mut request_snapshot = adhoc_request_snapshot(&req, &snapshot_secrets);

    // Resolve `$secret` auth markers in-memory, immediately before send. The
    // referenced request must live in this workspace.
    let mut exec_req = match resolve_exec_auth_with_prefetched(
        &repo,
        ctx.secrets(),
        wid,
        &req,
        &checked.marker_owners,
    )
    .await
    {
        Ok(r) => {
            // Resolved `$secret` auth members are secret values too: scrub
            // them from the stored url/body as the saved-request path does.
            let (_, resolved) = collect_secrets(&env_blob, secret_keys, &r.auth);
            request_snapshot = adhoc_request_snapshot(&req, &resolved);
            r
        }
        Err(msg) => {
            let secret_values: Vec<String> = env_blob.values().cloned().collect();
            record_history(
                ctx,
                &repo,
                NewApiHistory {
                    workspace_id: wid.clone(),
                    method: req.method.to_uppercase(),
                    url: api_secrets::scrub_str(&substitute(&req.url, &vars), &secret_values),
                    status: None,
                    duration_ms: None,
                    request: request_snapshot.clone(),
                    response: json!({ "error": msg }),
                },
                &source,
                session_id.clone(),
                None,
            )
            .await;
            return Err(EngineError::Invalid(msg));
        }
    };
    if debug.is_some() {
        exec_req.follow_redirects = Some(false); // a hop could leave this Mac
    }

    // Open the route (SSH tunnel, cluster) and read the workspace allow-local
    // concurrently; a route that fails to open flows through the same
    // error/history path as a network failure below, unless it only asks or
    // refuses. The route stays alive for the entire send.
    let debug_allows_local = debug.is_some() && !is_agent_credential(auth);
    let (route, ws_allow_local) =
        tokio::join!(open_route(ctx, &exec_req, &vars, &user.id, !agent), async {
            if debug_allows_local {
                true
            } else {
                workspace_allows_local(ctx, wid).await
            }
        });
    let capture = if agent {
        BodyCapture::PreviewOnly
    } else {
        BodyCapture::Full
    };
    let send = match route {
        Ok(route) => {
            route.record(&mut request_snapshot);
            build_and_send_captured(
                &jar_scope(wid, &user.id),
                &exec_req,
                &vars,
                route.via(),
                ws_allow_local,
                credentialed,
                capture,
            )
            .await
        }
        Err(error) if is_route_refusal(&error) => return Err(error),
        Err(error) => Err(route_error_text(error)),
    };
    match send {
        Ok((mut resp, raw)) => {
            let (_, secret_values) = collect_secrets(
                &env_blob,
                environment
                    .as_ref()
                    .map(|env| env.secret_keys.as_slice())
                    .unwrap_or(&[]),
                &exec_req.auth,
            );
            // Truncate to HISTORY_BODY_MAX (64 KB) BEFORE to_value + scrubbing
            // so we neither serialize nor scrub up to 512 KB for history.
            let stored_resp = history_response_value(&mut resp, &secret_values, true);
            // Record success in history (best-effort; do not fail the request).
            record_history(
                ctx,
                &repo,
                NewApiHistory {
                    workspace_id: wid.clone(),
                    method: req.method.to_uppercase(),
                    url: api_secrets::scrub_str(&substitute(&req.url, &vars), &secret_values),
                    status: Some(resp.status as i64),
                    duration_ms: Some(resp.duration_ms),
                    request: request_snapshot,
                    response: stored_resp,
                },
                &source,
                session_id,
                None,
            )
            .await;
            if agent {
                // An agent reads the response too: a bound host that echoes
                // the request (a `/debug/headers` endpoint) must not hand it
                // the Keychain value. No raw bytes either — neither inline
                // base64 nor a `body_id` download — since those are unscrubbed.
                api_secrets::scrub_secrets(&mut resp, &secret_values);
                resp.body_base64.clear();
            } else {
                attach_body(
                    &mut resp,
                    raw,
                    Some(&|content_type, raw| ctx.park_body(wid, &user.id, content_type, raw)),
                );
            }
            Ok(resp)
        }
        Err(err) => {
            let (_, secret_values) = collect_secrets(
                &env_blob,
                environment
                    .as_ref()
                    .map(|env| env.secret_keys.as_slice())
                    .unwrap_or(&[]),
                &exec_req.auth,
            );
            let err = api_secrets::scrub_str(&err, &secret_values);
            // Record the failure too, then surface as a 502.
            record_history(
                ctx,
                &repo,
                NewApiHistory {
                    workspace_id: wid.clone(),
                    method: req.method.to_uppercase(),
                    url: api_secrets::scrub_str(&substitute(&req.url, &vars), &secret_values),
                    status: None,
                    duration_ms: None,
                    request: request_snapshot,
                    response: json!({ "error": err }),
                },
                &source,
                session_id,
                None,
            )
            .await;
            Err(EngineError::Upstream(err))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec(over: Value) -> ExecuteApiReq {
        let mut req = json!({
            "method": "GET", "url": "{{base}}/orders", "follow_redirects": true,
        });
        for (key, value) in over.as_object().unwrap() {
            req[key] = value.clone();
        }
        serde_json::from_value(req).unwrap()
    }

    #[test]
    fn a_held_send_is_a_get_to_one_origin_that_follows_nothing() {
        let vars = json!({"base": "https://a.test"});
        let vars = vars.as_object().unwrap();
        let mut ok = exec(json!({}));
        hold_to("https://a.test", &mut ok, vars).unwrap();
        assert_eq!(
            ok.follow_redirects,
            Some(false),
            "its own setting is ignored"
        );

        for over in [
            json!({"method": "POST"}),
            json!({"url": "https://b.test/orders"}),
            json!({"url": "http://a.test/orders"}),
            json!({"url": "https://a.test:8443/orders"}),
            json!({"url": "https://a.test@b.test/orders"}),
            json!({"url": "{{missing}}/orders"}),
            json!({"headers": [{"key": "Host", "value": "b.test"}]}),
            json!({"headers": [{"key": "x-http-method-override", "value": "DELETE"}]}),
        ] {
            let refused = hold_to("https://a.test", &mut exec(over.clone()), vars);
            assert!(matches!(refused, Err(EngineError::Conflict(_))), "{over}");
        }
    }

    #[test]
    fn an_origin_leaves_out_the_schemes_own_port() {
        assert_eq!(
            origin_of("https://A.test:443/x").as_deref(),
            Some("https://a.test")
        );
        assert_eq!(
            origin_of("http://a.test:81").as_deref(),
            Some("http://a.test:81")
        );
        assert_eq!(origin_of("ftp://a.test"), None);
        assert_eq!(origin_of("a.test/x"), None);
    }
}
