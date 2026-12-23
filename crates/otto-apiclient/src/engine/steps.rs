//! One automation (collection runner) step: load, script, bind, send, assert, extract.

use super::*;

/// What an automation run knows of its environment's Keychain secrets: the
/// environment's own variables (no dataset rows, no chained extractions) and
/// its Keychain blob. Every run's scripts see `{{KEY}}` placeholders, never the
/// values (see [`ScriptSecrets`]); only a run an AGENT started also keeps each
/// secret on its bound host (`enforce`, see [`find_unbound_secret`]) — a
/// person chose the automation, its dataset and its targets themselves.
pub struct StepSecretBinding {
    /// The secret ↔ host binding is checked before each step's send.
    pub enforce: bool,
    pub env_vars: serde_json::Map<String, Value>,
    pub env_blob: BTreeMap<String, String>,
    pub secret_keys: Vec<String>,
    /// [`bound_env_secret_hosts`] for `env_vars`, computed once per run
    /// rather than once per step (perf F3); empty when not `enforce`d.
    pub bound_hosts: BTreeSet<String>,
    /// A Thread Flow check's run ([`run_planned`]): a loopback URL is allowed
    /// without the workspace opt-in, and each step keeps a response excerpt.
    pub flow_check: bool,
    /// Production message connections a person confirmed for this run.
    pub confirmed_messages: Vec<Id>,
    /// The environment's Kubernetes route, for steps that choose none.
    pub k8s_route: Option<otto_core::api::ForwardTarget>,
}

impl StepSecretBinding {
    /// The binding `api_automation_runs::start` gives a run: enforced for an
    /// AGENT caller (every stored secret stays on its bound host, see
    /// [`run_step`]), not for a person (their run is theirs to aim) — either
    /// way the scripts see placeholders. Always `Some`; one constructor, so
    /// the run route and its test share the decision.
    pub async fn for_caller(
        agent: bool,
        api: &ApiClientRepo,
        wid: &Id,
        env_vars: &serde_json::Map<String, Value>,
        environment: Option<&ApiEnvironment>,
        env_blob: &BTreeMap<String, String>,
    ) -> EngineResult<Option<Self>> {
        Ok(Some(Self {
            enforce: agent,
            bound_hosts: if agent {
                bound_env_secret_hosts(api, wid, env_vars).await?
            } else {
                BTreeSet::new()
            },
            env_vars: env_vars.clone(),
            env_blob: env_blob.clone(),
            secret_keys: environment
                .map(|env| env.secret_keys.clone())
                .unwrap_or_default(),
            flow_check: false,
            confirmed_messages: Vec::new(),
            k8s_route: environment.and_then(|env| env.k8s_route.clone()),
        }))
    }
}

/// Run one automation step against its saved request, evaluating assertions and
/// applying extractions into `vars` for later steps. Resilient: any error is
/// captured into the returned [`ApiRunStepResult`] rather than propagated.
#[allow(clippy::too_many_arguments)]
pub async fn run_step(
    ctx: &dyn ApiClientCtx,
    repo: &ApiClientRepo,
    wid: &Id,
    step: &Value,
    vars: &mut serde_json::Map<String, Value>,
    pinned: Option<ApiRequest>,
    actor: &Id,
    binding: Option<&StepSecretBinding>,
) -> ApiRunStepResult {
    let request_id = step
        .get("request_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    // Load the saved request (must belong to this workspace), its saved parts
    // put in; a pinned one has them already.
    let request = match match pinned {
        Some(request) => Ok(request),
        None => match load_step_request(repo, wid, &request_id).await {
            Ok(request) => with_saved_parts(repo, wid, request)
                .await
                .map_err(|error| error.to_string()),
            Err(error) => Err(error),
        },
    } {
        Ok(r) => r,
        Err(msg) => {
            return not_sent(request_id, String::new(), msg);
        }
    };

    // Honour the saved request's SSH tunnel choice, if any. Keep the leased
    // tunnel alive across the send. A cluster route opens right before it: what
    // it may do depends on the method and path the scripts leave.
    let ssh = match resolve_socks_proxy_leased(ctx, request.ssh_connection_id.as_ref(), actor).await
    {
        Ok(p) => p,
        Err(msg) => {
            return not_sent(request_id, request.name, msg);
        }
    };

    // The persisted `extras` unlock scripts / settings / GraphQL variables for
    // stored-request replay (this is what automations previously lost).
    let extras = request.extras.clone().unwrap_or(Value::Null);
    let transport = extras
        .get("transport")
        .and_then(Value::as_str)
        .unwrap_or("http");
    if transport == MESSAGE_TRANSPORT {
        return run_message_step(ctx, wid, step, vars, request, actor, binding).await;
    }
    if transport != "http" {
        return not_sent(
            request_id,
            request.name,
            format!("'{transport}' requests are not runnable in automations (HTTP only)"),
        );
    }

    let mut exec = request_to_execute(&request);
    if let Err(error) =
        put_saved_login(repo, wid, &mut exec, binding.is_some_and(|b| b.enforce)).await
    {
        return not_sent(request_id, request.name, error.to_string());
    }
    apply_extras_settings(&extras, &mut exec);
    // A Thread Flow check targets the app it started, never the cluster the
    // environment names.
    let environment_route = binding
        .filter(|b| !b.flow_check)
        .and_then(|b| b.k8s_route.as_ref());
    if let Err(error) = choose_route(&mut exec, environment_route) {
        return not_sent(request_id, request.name, error.to_string());
    }
    let graphql_vars = if exec.body_mode == "graphql" {
        match parse_graphql_variables(&extras) {
            Ok(vars) => Some(vars),
            Err(error) => {
                return not_sent(request_id, request.name, error);
            }
        }
    } else {
        None
    };
    let mut script_asserts: Vec<Value> = Vec::new();
    let mut scripts_ok = true;
    let none = (BTreeMap::new(), Vec::new());
    let (env_blob, secret_keys) =
        binding.map_or((&none.0, &none.1), |b| (&b.env_blob, &b.secret_keys));

    // Scripts before sending: may mutate method/url/headers/body and set vars.
    let scripts = scripts_of(&extras, "pre");
    let runner = ScriptRunner::new(ctx, wid, actor);
    let ready = run_pre_scripts(&runner, &scripts, &mut exec, vars, env_blob, secret_keys).await;
    if let Err(error) = ready {
        return not_sent(request_id, request.name, error);
    }

    // GraphQL: combine the query body + stored variables into the standard
    // JSON payload, exactly like the interactive runner.
    if let Some(gql_vars) = graphql_vars {
        exec.body = json!({ "query": exec.body, "variables": gql_vars }).to_string();
    }

    // Agent-started run: a stored secret must not leave its bound host (a
    // rewritten request, a dataset row or a chained value can retarget the
    // URL). The step fails instead of sending; a person can run it from the UI.
    if let Some(binding) = binding.filter(|b| b.enforce) {
        let unbound = find_unbound_secret_as(
            true,
            repo,
            Some(ctx.secrets()),
            wid,
            &exec,
            vars,
            &binding.env_vars,
            &binding.env_blob,
            &binding.secret_keys,
            Some(&binding.bound_hosts),
        )
        .await;
        let error = match unbound {
            Ok(None) => None,
            Ok(Some(unbound)) => Some(unbound_secret_conflict(&unbound, true).to_string()),
            Err(error) => Some(error.to_string()),
        };
        if let Some(error) = error {
            return not_sent(request_id, request.name, error);
        }
    }

    // A saved login goes only to the hosts a person let it go to, also when a
    // person starts the run: many requests share it, and nobody is asked here.
    if exec.saved_auth.is_some() {
        if let Err(error) = login_stays_home(ctx, repo, wid, &exec, vars).await {
            return not_sent(request_id, request.name, error);
        }
    }

    // A `{{var}}` nothing defines (an earlier extraction missed, a dataset
    // column is absent) fails the step — never send the literal placeholder.
    let unresolved = unresolved_placeholders(&exec, vars);
    if !unresolved.is_empty() {
        let names: Vec<String> = unresolved.iter().map(|n| format!("{{{{{n}}}}}")).collect();
        return not_sent(request_id, request.name, format!(
                "Not sent: no value for {} (set it in the environment, the dataset or an earlier step's extraction)",
                names.join(", ")
            ));
    }

    // Resolve `$secret` auth markers (this stored request's own ref, or its
    // saved login's) and sign the token of a login that has one.
    let resolved = match exec.saved_auth {
        Some(_) => match login_with_blob(ctx, repo, wid, &exec).await {
            Ok(owners) => resolve_exec_auth_with_prefetched(repo, wid, &exec, &owners).await,
            Err(error) => Err(error.to_string()),
        },
        None => api_secrets::resolve_auth_markers_async(
            ctx.secrets(),
            &mut exec.auth,
            std::slice::from_ref(&request.id),
        )
        .await
        .map(|()| exec.clone()),
    };
    let ready = resolved.and_then(|mut exec| {
        let credentialed = carries_env_secret(&exec, vars, binding)?;
        Ok((sign_login(&mut exec, vars)?, credentialed, exec))
    });
    let (signed_values, credentialed, exec) = match ready {
        Ok(ready) => ready,
        Err(msg) => return not_sent(request_id, request.name, msg),
    };

    let post_scripts = scripts_of(&extras, "post");
    // Select body capture based on what assertions, extractions, and scripts
    // actually read: status/header/duration-only steps drain bounded bytes
    // without buffering; body-inspecting steps keep only the text preview
    // (never buffering up to 25 MiB of unused raw bytes).
    let flow_check = binding.is_some_and(|b| b.flow_check);
    let capture = if flow_check {
        BodyCapture::PreviewComplete
    } else {
        step_body_capture(step, !post_scripts.is_empty())
    };

    // Send via the shared single-request path (same reqwest logic as /execute).
    // A Thread Flow check may reach this Mac's loopback; the daemon's own port
    // and metadata addresses stay refused by the allow-local guard.
    let allow_local = (flow_check && is_loopback_url(&substitute(&exec.url, vars)))
        || workspace_allows_local(ctx, wid).await;
    // A flow check's cookies stay out of the person's own jar.
    let jar = if flow_check {
        jar_scope(wid, &format!("{actor}\u{1f}flow"))
    } else {
        jar_scope(wid, actor)
    };
    // Nobody is there to confirm a change on a production cluster: such a step
    // is refused, whoever started the run.
    let person = binding.is_some_and(|b| !b.enforce);
    let route = match (&exec.k8s_route, ssh) {
        (Some(route), _) => match open_route(ctx, &exec, vars, actor, person).await {
            Ok(route) => route,
            Err(error) if is_route_refusal(&error) && person => {
                let mut error = route_error_text(error);
                if error.contains(otto_core::k8s_route::NEEDS_CONFIRM) {
                    error = format!(
                        "Not sent: {} is on a production cluster, and an automation can't confirm a change there. Send this request on its own from the API page",
                        route.label()
                    );
                }
                return not_sent(request_id, request.name, error);
            }
            Err(error) => return not_sent(request_id, request.name, route_error_text(error)),
        },
        (None, ssh) => ssh.map_or(Route::Direct, Route::Ssh),
    };
    match build_and_send_captured(
        &jar,
        &exec,
        vars,
        route.via(),
        allow_local,
        credentialed,
        capture,
    )
    .await
    {
        // Steps only read status/body/timing — raw bytes are never retained.
        Ok((resp, _raw)) => {
            // Lazily parse the body as JSON only when assertions or extractions
            // actually read JSON paths (skips parsing 512 KB on status/header steps).
            let body_cell: std::cell::OnceCell<Value> = std::cell::OnceCell::new();
            let body_json = if step_needs_json_body(step) {
                body_cell.get_or_init(|| {
                    serde_json::from_str::<Value>(&resp.body).unwrap_or(Value::Null)
                })
            } else {
                &Value::Null
            };

            // Evaluate assertions.
            let outcome = StepOutcome {
                status: Some(resp.status),
                duration_ms: resp.duration_ms,
                body: body_json,
                body_text: &resp.body,
                headers: &resp.headers,
            };
            let (assertions_value, mut all_passed) = eval_step_assertions(step, &outcome);

            // Apply extractions into the chained variable map. A miss is a
            // failed line in the report and fails the step — otherwise the
            // next step would silently send a literal `{{token}}`.
            let misses = apply_extractions(step, &outcome, vars);
            if !misses.is_empty() {
                all_passed = false;
            }
            script_asserts.extend(
                misses
                    .into_iter()
                    .map(|desc| json!({ "desc": desc, "passed": false, "actual": Value::Null })),
            );

            // Post-response script: chaining (set vars) + pm.test results,
            // reported alongside the step's declarative assertions.
            let done = run_post_scripts(&runner, &post_scripts, &resp, vars, env_blob, secret_keys);
            for done in done.await {
                for t in &done.tests {
                    scripts_ok &= t.passed;
                    script_asserts.push(json!({
                        "desc": format!("script: {}", t.name),
                        "passed": t.passed,
                    }));
                }
                if let Some(desc) = done.failure("post-response script error") {
                    scripts_ok = false;
                    script_asserts.push(json!({"desc": desc, "passed": false}));
                }
            }

            let mut all_asserts = assertions_value.as_array().cloned().unwrap_or_default();
            all_asserts.extend(script_asserts);

            let mut result = ApiRunStepResult {
                request_id,
                name: request.name,
                status: Some(resp.status),
                duration_ms: resp.duration_ms,
                // request succeeded; ok iff every assertion AND script test held
                ok: all_passed && scripts_ok,
                assertions: Value::Array(all_asserts),
                error: None,
                response_excerpt: flow_check.then(|| {
                    let mut body = resp.body.clone();
                    truncate_string(&mut body, 2048);
                    body
                }),
            };
            // A server that echoes the request must not put its token there.
            api_secrets::scrub_json(&mut result.assertions, &signed_values);
            if let Some(excerpt) = &mut result.response_excerpt {
                api_secrets::scrub_string_in_place(excerpt, &signed_values);
            }
            result
        }
        Err(err) => {
            // Request failed: still evaluate assertions (against a null body and
            // unknown status) so the report is complete, but ok is false.
            let (assertions_value, _) = eval_step_assertions(
                step,
                &StepOutcome {
                    status: None,
                    duration_ms: 0,
                    body: &Value::Null,
                    body_text: "",
                    headers: &Value::Null,
                },
            );
            ApiRunStepResult {
                request_id,
                name: request.name,
                status: None,
                duration_ms: 0,
                ok: false,
                assertions: assertions_value,
                error: Some(api_secrets::scrub_str(&err, &signed_values)),
                response_excerpt: None,
            }
        }
    }
}

/// Whether `exec`, its login resolved, carries an environment secret: such a
/// step never follows a redirect off its host (see [`prepare_request_with`]),
/// whoever started the run, as on an interactive send. In an agent's run it is
/// an error when the host is not one of that secret's: what is sent decides,
/// also when the login changed since the check above.
fn carries_env_secret(
    exec: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
    binding: Option<&StepSecretBinding>,
) -> Result<bool, String> {
    let Some(b) = binding else {
        return Ok(false);
    };
    let carries = uses_env_secret(exec, vars, &b.env_blob, &b.secret_keys);
    match host_of(&substitute(&exec.url, vars)) {
        Some(host) if carries && b.enforce && !b.bound_hosts.contains(&host) => {
            Err(new_host_conflict(&host, true).to_string())
        }
        _ => Ok(carries),
    }
}

/// The saved login `exec` uses with what the Keychain holds of it.
async fn login_with_blob(
    ctx: &dyn ApiClientCtx,
    repo: &ApiClientRepo,
    wid: &Id,
    exec: &ExecuteApiReq,
) -> EngineResult<Vec<OwnerBlob>> {
    let mut out = Vec::new();
    for owner in marker_owners(repo, wid, exec).await {
        let blob = api_secrets::load_blob_checked_async(ctx.secrets(), &owner.entry()).await?;
        out.push((owner, Some(blob)));
    }
    Ok(out)
}

/// Why the saved login of a step may not go where the step does, if so.
async fn login_stays_home(
    ctx: &dyn ApiClientCtx,
    repo: &ApiClientRepo,
    wid: &Id,
    exec: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    let owners = login_with_blob(ctx, repo, wid, exec).await;
    let owners = owners.map_err(|error| error.to_string())?;
    let Some(host) = host_of(&substitute(&exec.url, vars)) else {
        return Ok(());
    };
    for (owner, blob) in &owners {
        if let (SecretOwner::Login(part), Some(blob)) = (owner, blob) {
            if !api_secrets::sent_hosts(blob).contains(&host) {
                return Err(format!(
                    "Not sent: the preset “{}” may not go to host '{host}' yet. Send this request once from the API page and confirm the host",
                    part.name
                ));
            }
        }
    }
    Ok(())
}

/// A step that never reached its send.
pub(crate) fn not_sent(request_id: String, name: String, error: String) -> ApiRunStepResult {
    ApiRunStepResult {
        request_id,
        name,
        status: None,
        duration_ms: 0,
        ok: false,
        assertions: Value::Array(Vec::new()),
        error: Some(error),
        response_excerpt: None,
    }
}

/// Map `extras.settings` onto the per-request execution settings.
pub fn apply_extras_settings(extras: &Value, exec: &mut ExecuteApiReq) {
    let Some(settings) = extras.get("settings") else {
        return;
    };
    if let Some(ms) = settings.get("timeout_ms").and_then(Value::as_u64) {
        exec.timeout_ms = Some(ms);
    }
    if let Some(b) = settings.get("follow_redirects").and_then(Value::as_bool) {
        exec.follow_redirects = Some(b);
    }
    if let Some(b) = settings.get("tls_verify").and_then(Value::as_bool) {
        exec.verify_ssl = Some(b);
    }
    if let Some(b) = settings.get("send_direct").and_then(Value::as_bool) {
        exec.send_direct = b;
    }
}

/// Match interactive execution: missing/blank variables mean {}, but malformed
/// JSON and non-object values must fail before scripts or outbound execution.
pub fn parse_graphql_variables(extras: &Value) -> Result<Value, String> {
    let text = extras
        .get("graphql_variables")
        .and_then(Value::as_str)
        .unwrap_or("");
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    let value: Value = serde_json::from_str(text)
        .map_err(|error| format!("GraphQL variables must be a valid JSON object: {error}"))?;
    if !value.is_object() {
        return Err("GraphQL variables must be a JSON object".into());
    }
    Ok(value)
}

/// Load a step's saved request, validating presence and workspace ownership.
/// Returns a descriptive error string on any miss.
pub async fn load_step_request(
    repo: &ApiClientRepo,
    wid: &Id,
    request_id: &str,
) -> Result<ApiRequest, String> {
    if request_id.is_empty() {
        return Err("step is missing request_id".to_string());
    }
    let request = repo
        .get_request(&request_id.to_string())
        .await
        .map_err(|_| format!("request '{request_id}' not found"))?;
    if !repo.reaches(&request.workspace_id, wid) {
        return Err(format!("request '{request_id}' not in your API client"));
    }
    Ok(request)
}

/// Build an [`ExecuteApiReq`] from a saved request so the runner can reuse the
/// single-request execute path verbatim.
pub fn request_to_execute(request: &ApiRequest) -> ExecuteApiReq {
    ExecuteApiReq {
        method: request.method.clone(),
        url: request.url.clone(),
        headers: request.headers.clone(),
        query: request.query.clone(),
        body_mode: request.body_mode.clone(),
        body: request.body.clone(),
        auth: request.auth.clone(),
        saved_auth: SavedLinks::of(request.extras.as_ref())
            .ok()
            .and_then(|links| links.auth),
        // Variables are supplied by the runner's chained map, not an env id.
        environment_id: None,
        timeout_ms: None,
        follow_redirects: None,
        verify_ssl: None,
        vars: None,
        ssh_connection_id: request.ssh_connection_id.clone(),
        k8s_route: request.k8s_route.clone(),
        send_direct: false,
        confirm_target: None,
        confirm_new_host: false,
        debug_session_id: None,
    }
}

/// Select the minimal [`BodyCapture`] needed for an automation step.
fn step_body_capture(step: &Value, scripts: bool) -> BodyCapture {
    let needs_body = scripts || step_needs_json_body(step) || step_needs_text_body(step);
    let needs_duration = step
        .get("assertions")
        .and_then(Value::as_array)
        .is_some_and(|assertions| {
            assertions
                .iter()
                .any(|assertion| assertion["kind"] == "duration_ms")
        });
    match (needs_body, needs_duration) {
        (true, true) => BodyCapture::PreviewComplete,
        (true, false) => BodyCapture::PreviewOnly,
        (false, true) => BodyCapture::DrainComplete,
        (false, false) => BodyCapture::DrainOnly,
    }
}

/// Whether any assertion on `step` inspects raw response body text.
fn step_needs_text_body(step: &Value) -> bool {
    step.get("assertions")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|a| a.get("kind").and_then(Value::as_str) == Some("body_text"))
        })
}

/// Whether any assertion or extraction on `step` inspects the parsed JSON body.
fn step_needs_json_body(step: &Value) -> bool {
    let assertion_needs = step
        .get("assertions")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|a| a.get("kind").and_then(Value::as_str) == Some("json_path"))
        });
    if assertion_needs {
        return true;
    }
    step.get("extract")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|e| {
                let var = e.get("var").and_then(Value::as_str).unwrap_or("");
                if var.is_empty() {
                    return false;
                }
                let path = e.get("path").and_then(Value::as_str).unwrap_or("").trim();
                path != "status" && !path.starts_with("header:")
            })
        })
}

/// Evaluate a step's `assertions` array, returning the
/// `[{desc,passed,actual}]` JSON and whether every assertion passed
/// (vacuously true when none).
pub fn eval_step_assertions(step: &Value, outcome: &StepOutcome<'_>) -> (Value, bool) {
    let mut out: Vec<Value> = Vec::new();
    let mut all = true;
    if let Some(arr) = step.get("assertions").and_then(Value::as_array) {
        for assertion in arr {
            let r = eval_assertion_with(assertion, outcome);
            if !r.passed {
                all = false;
            }
            out.push(json!({ "desc": r.desc, "passed": r.passed, "actual": r.actual }));
        }
    }
    (Value::Array(out), all)
}

/// Apply a step's `extract` list into the chained variable map. `path` is a
/// JSON path into the body, `header:<name>` for a response header, or
/// `status` for the status code. Returns one worded line per MISS ("Save
/// {{token}} from $.data.token: not found") — the caller fails the step.
pub fn apply_extractions(
    step: &Value,
    outcome: &StepOutcome<'_>,
    vars: &mut serde_json::Map<String, Value>,
) -> Vec<String> {
    let mut misses = Vec::new();
    if let Some(arr) = step.get("extract").and_then(Value::as_array) {
        for entry in arr {
            let var = entry.get("var").and_then(Value::as_str).unwrap_or("");
            let path = entry.get("path").and_then(Value::as_str).unwrap_or("");
            if var.is_empty() {
                continue;
            }
            let found = if path.trim() == "status" {
                outcome.status.map(Value::from)
            } else if let Some(name) = path.trim().strip_prefix("header:") {
                header_value(outcome.headers, name).map(Value::String)
            } else {
                json_path(outcome.body, path).cloned()
            };
            match found {
                Some(v) => {
                    vars.insert(var.to_string(), v);
                }
                None => misses.push(format!("Save {{{{{var}}}}} from {path}: not found")),
            }
        }
    }
    misses
}

/// `{{name}}` placeholders still unresolved in what an automation step is
/// about to send (URL, enabled query/headers, body, auth strings) — no value in
/// `vars` and not a built-in dynamic (`$guid` & co). Sorted, deduplicated.
pub fn unresolved_placeholders(
    exec: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
) -> Vec<String> {
    fn scan(text: &str, vars: &serde_json::Map<String, Value>, out: &mut BTreeSet<String>) {
        let resolved = substitute(text, vars);
        let mut rest = resolved.as_str();
        while let Some(i) = rest.find("{{") {
            let after = &rest[i + 2..];
            let Some(end) = after.find("}}") else { break };
            let name = after[..end].trim();
            // Only identifier-shaped names — `{{ }}` or prose isn't a variable.
            let ident = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$'));
            if ident {
                out.insert(name.to_string());
            }
            rest = &after[end + 2..];
        }
    }
    fn scan_value(v: &Value, vars: &serde_json::Map<String, Value>, out: &mut BTreeSet<String>) {
        match v {
            Value::String(s) => scan(s, vars, out),
            Value::Array(a) => a.iter().for_each(|x| scan_value(x, vars, out)),
            Value::Object(m) => m.values().for_each(|x| scan_value(x, vars, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    scan(&exec.url, vars, &mut out);
    for (k, v) in enabled_kv(&exec.query)
        .iter()
        .chain(enabled_kv(&exec.headers).iter())
    {
        scan(k, vars, &mut out);
        scan(v, vars, &mut out);
    }
    if !matches!(exec.body_mode.as_str(), "none" | "") {
        if exec.body_mode == "form" {
            scan(&percent_decode(&exec.body), vars, &mut out);
        } else {
            scan(&exec.body, vars, &mut out);
        }
    }
    scan_value(&exec.auth, vars, &mut out);
    out.into_iter().collect()
}
