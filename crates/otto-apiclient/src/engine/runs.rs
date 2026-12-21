//! Durable, cancellable automation runs (moved out of `otto-server`'s run
//! route so a Thread Flow check can run one too). Inputs are pinned before the
//! run starts; each completed step is saved before the next outbound request.

use std::future::Future;
use std::pin::Pin;

use otto_core::api::{ApiAutomationRun, ApiPlannedRequest, ApiRunResult, StartApiAutomationRunReq};
use otto_core::domain::ApiAutomation;
use otto_core::new_id;
use otto_state::api_runs::ApiRunsRepo;
use otto_state::{NewApiAutomation, NewApiCollection, NewApiRequest};
use tokio::sync::watch;

use super::*;

mod guard;

struct LiveRun {
    cancel: watch::Sender<bool>,
    progress: watch::Sender<usize>,
}

fn live() -> &'static StdMutex<HashMap<Id, LiveRun>> {
    static LIVE: OnceLock<StdMutex<HashMap<Id, LiveRun>>> = OnceLock::new();
    LIVE.get_or_init(|| StdMutex::new(HashMap::new()))
}

struct LiveRunGuard(Option<Id>);

impl LiveRunGuard {
    fn new(id: Id) -> Self {
        Self(Some(id))
    }

    fn release(&mut self) {
        if let Some(id) = self.0.take() {
            live().lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        }
    }
}

impl Drop for LiveRunGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// Progress channel for an in-flight run (`None` once finished or unknown).
pub fn subscribe(run_id: &Id) -> Option<watch::Receiver<usize>> {
    live()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(run_id)
        .map(|r| r.progress.subscribe())
}

/// Ask an in-flight run to stop before its next step.
pub fn cancel_run(run_id: &Id) {
    if let Some(live) = live().lock().unwrap_or_else(|e| e.into_inner()).get(run_id) {
        let _ = live.cancel.send(true);
    }
}

fn publish_progress(ctx: &dyn ApiClientCtx, run: &ApiAutomationRun, steps_done: usize) {
    ctx.broadcast(Event::ApiRunProgress {
        workspace_id: run.workspace_id.clone(),
        automation_id: run.automation_id.clone(),
        run_id: run.id.clone(),
        status: run.status.clone(),
        steps_done,
    });
}

fn db_error(e: impl fmt::Display) -> EngineError {
    EngineError::Internal(e.to_string())
}

/// Zero-allocation byte counter that aborts serialization immediately once
/// `limit` bytes are exceeded.
struct BoundedCounter {
    len: usize,
    limit: usize,
    exceeded: bool,
}

impl std::io::Write for BoundedCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.len = self.len.saturating_add(buf.len());
        if self.len > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::FileTooLarge,
                "Dataset exceeds 1 MiB.",
            ));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn validate_run(options: &StartApiAutomationRunReq, step_count: usize) -> Result<(), String> {
    if step_count == 0 {
        return Err("Add at least one saved request before running.".into());
    }
    if options.dataset.is_empty() {
        return Err("The dataset is empty. Omit dataset to run once without overrides.".into());
    }
    if step_count.saturating_mul(options.dataset.len()) > 1000 {
        return Err("A run supports at most 1000 request executions across dataset rows.".into());
    }
    let mut counter = BoundedCounter {
        len: 0,
        limit: 1024 * 1024,
        exceeded: false,
    };
    if let Err(e) = serde_json::to_writer(&mut counter, &options.dataset) {
        if counter.exceeded {
            return Err("Dataset exceeds 1 MiB.".into());
        }
        return Err(e.to_string());
    }
    Ok(())
}

/// The task that carries a started run to its end.
pub type RunTask = Pin<Box<dyn Future<Output = ()> + Send>>;

fn auth_has_secret_marker(auth: &Value) -> bool {
    auth.as_object()
        .is_some_and(|o| o.values().any(|v| api_secrets::marker_ref(v).is_some()))
}

/// Start `automation` as `actor`: the run's first record (saved) and the task
/// that runs it. `agent`: an agent started it, so every stored secret stays on
/// its bound host. `flow_run`: a Thread Flow check's run (loopback allowed,
/// response excerpts kept, history attributed to that flow run).
pub async fn start_run(
    ctx: Arc<dyn ApiClientCtx>,
    automation: ApiAutomation,
    options: StartApiAutomationRunReq,
    actor: &Id,
    agent: bool,
    flow_run: Option<Id>,
) -> EngineResult<(ApiAutomationRun, RunTask)> {
    let wid = automation.workspace_id.clone();
    let api = ctx.repo_for(actor).await?;
    let steps = automation.steps.as_array().cloned().unwrap_or_default();
    validate_run(&options, steps.len()).map_err(EngineError::Invalid)?;
    let (initial_vars, environment, env_secrets) =
        resolve_environment(ctx.as_ref(), &api, &wid, options.environment_id.as_ref()).await?;
    let mut secret_values: Vec<String> = env_secrets.values().cloned().collect();
    // An agent-started run keeps every stored secret on its bound host (see
    // `run_step`); a person's run is theirs to aim.
    let mut binding = StepSecretBinding::for_caller(
        agent,
        &api,
        &wid,
        &initial_vars,
        environment.as_ref(),
        &env_secrets,
    )
    .await?;
    if let Some(binding) = binding.as_mut() {
        binding.flow_check = flow_run.is_some();
    }
    let unique_rids: std::collections::HashSet<&str> = steps
        .iter()
        .filter_map(|s| s.get("request_id").and_then(Value::as_str))
        .collect();
    // Batch-load all reachable requests in 1 SQL query when multiple distinct
    // steps are present; single-step runs keep the single PK lookup.
    let mut req_cache: HashMap<String, ApiRequest> = if unique_rids.len() > 1 {
        api.list_requests(&wid, None)
            .await?
            .into_iter()
            .filter(|r| unique_rids.contains(r.id.as_str()))
            .map(|r| (r.id.clone(), r))
            .collect()
    } else {
        HashMap::with_capacity(1)
    };
    let mut secrets_loaded: std::collections::HashSet<String> =
        std::collections::HashSet::with_capacity(unique_rids.len());
    let mut secret_rids: Vec<String> = Vec::new();
    let mut requests = Vec::with_capacity(steps.len());
    let mut snapshot = Vec::with_capacity(steps.len());
    for step in &steps {
        let rid = step.get("request_id").and_then(Value::as_str).unwrap_or("");
        let request = match req_cache.get(rid) {
            Some(cached) => cached.clone(),
            None => {
                if unique_rids.len() > 1 {
                    return Err(EngineError::NotFound("request".into()));
                }
                let loaded = api.get_request(&rid.to_string()).await?;
                if !api.reaches(&loaded.workspace_id, &wid) {
                    return Err(EngineError::NotFound("request".into()));
                }
                req_cache.insert(rid.to_string(), loaded.clone());
                loaded
            }
        };
        if auth_has_secret_marker(&request.auth) && secrets_loaded.insert(rid.to_string()) {
            secret_rids.push(rid.to_string());
        }
        snapshot.push(json!({"request_id":rid,"name":request.name,"method":request.method,"url":request.url,"updated_at":request.updated_at,
            "assertions":step.get("assertions"),"extract":step.get("extract"),
            "timeout_ms":step.get("timeout_ms").or_else(||request.extras.as_ref()?.pointer("/settings/timeout_ms"))}));
        requests.push(request);
    }
    guard::check_plan(&steps, &requests, &initial_vars, &options.dataset)?;
    let protected_from = guard::protection_start(&steps);
    let resuming = options.resume_result_id.is_some();
    // Only a human can resume. Never reissue a request after a later step
    // already ran in the same row (including a later mutation).
    let recoverable = !agent
        && flow_run.is_none()
        && !resuming
        && protected_from.is_none()
        && steps.iter().any(|s| guard::extracts(s).next().is_some());
    let revision = if recoverable || resuming {
        Some(guard::fingerprint(
            actor,
            &automation,
            &requests,
            environment.as_ref(),
            &initial_vars,
            &options.dataset,
        )?)
    } else {
        None
    };
    let resume = match &options.resume_result_id {
        Some(_) if agent || flow_run.is_some() => {
            return Err(EngineError::Invalid(
                "Only a person can resume a failed row.".into(),
            ))
        }
        Some(id) => Some(guard::take(
            id,
            revision.expect("resume requires a revision"),
        )?),
        None => None,
    };
    let first_step = resume.as_ref().map_or(0, |c| c.index);
    let resume_row = resume.as_ref().map(|c| c.row);
    let mut identifier_names = HashMap::new();
    if recoverable {
        for (i, entry) in snapshot.iter_mut().enumerate() {
            if options.stop_on_failure || i + 1 == steps.len() {
                if let Some(names) = guard::identifier_names(&steps, &requests, i) {
                    entry["recover_ids"] = json!(names);
                    identifier_names.insert(i, names);
                }
            }
        }
    }
    if let Some(row) = resume_row {
        snapshot.drain(..first_step);
        snapshot[0]["resumed_from_row"] = json!(row);
        snapshot[0]["resume_result_id"] = json!(options.resume_result_id);
    }
    if !secret_rids.is_empty() {
        let secrets = ctx.secrets();
        let blobs = futures_util::future::join_all(secret_rids.into_iter().map(|rid| async move {
            api_secrets::load_blob_async(secrets, &api_secrets::request_ref(&rid)).await
        }))
        .await;
        for blob in blobs {
            secret_values.extend(blob.into_values());
        }
    }
    for row in &options.dataset {
        secret_values.extend(row.values().filter_map(Value::as_str).map(str::to_string));
    }
    let mut snapshot = Value::Array(snapshot);
    api_secrets::scrub_json(&mut snapshot, &secret_values);
    let mut run = ApiAutomationRun {
        id: new_id(),
        workspace_id: wid.clone(),
        automation_id: automation.id.clone(),
        environment_id: environment.map(|e| e.id),
        created_by: actor.clone(),
        status: "running".into(),
        created_at: chrono::Utc::now().to_rfc3339(),
        finished_at: None,
        stop_on_failure: options.stop_on_failure,
        dataset_rows: if resuming { 1 } else { options.dataset.len() },
        snapshot,
        report: ApiRunResult {
            automation_id: automation.id,
            steps: vec![],
            passed: false,
        },
        result_rows: vec![],
        result_ids: vec![],
        error: None,
        steps_total: None,
        steps_passed: None,
    };
    let reports = ApiRunsRepo(api.pool().clone());
    reports.save_header(&run).await.map_err(db_error)?;
    let initial = run.clone();
    let (cancel, mut cancelled) = watch::channel(false);
    let (progress, _) = watch::channel(0usize);
    live()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(run.id.clone(), LiveRun { cancel, progress });
    let mut live_guard = LiveRunGuard::new(run.id.clone());
    let task = async move {
        let _live_guard_anchor = &live_guard;
        let ctx = ctx.as_ref();
        let (mut steps_done, mut steps_passed) = (0usize, 0usize);
        'rows: for (row_idx, row) in options.dataset.into_iter().enumerate() {
            if resume_row.is_some_and(|selected| selected != row_idx) {
                continue;
            }
            let mut vars = initial_vars.clone();
            vars.extend(row);
            if let Some(checkpoint) = &resume {
                vars.extend(checkpoint.ids.clone());
            }
            let mut verified = true;
            let mut protected_origin = None;
            for (index, (step, request)) in steps.iter().zip(&requests).enumerate().skip(first_step)
            {
                if *cancelled.borrow() {
                    run.status = "cancelled".into();
                    break 'rows;
                }
                // Capture only verified identifiers BEFORE a failing step can
                // replace them with unverified data in its response.
                let checkpoint =
                    identifier_names
                        .get(&index)
                        .filter(|_| verified)
                        .and_then(|names| {
                            guard::Checkpoint::verified(row_idx, index, names, &vars, revision?)
                        });
                let protected = protected_from.is_some_and(|start| index >= start);
                let mut pinned = request.clone();
                let mut blocked = false;
                if protected {
                    let origin = guard::origin(request, &vars);
                    if protected_from == Some(index) {
                        protected_origin = origin.clone();
                    }
                    blocked = origin.is_none() || origin != protected_origin;
                    let extras = pinned.extras.get_or_insert_with(|| json!({}));
                    if !extras.is_object() {
                        *extras = json!({});
                    }
                    if !extras["settings"].is_object() {
                        extras["settings"] = json!({});
                    }
                    extras["settings"]["follow_redirects"] = json!(false);
                }
                let mut result = if blocked {
                    let source = protected_from.expect("protected suffix");
                    let names = guard::extracts(&steps[source])
                        .filter(|e| e["protected"] == true)
                        .filter_map(|e| e["var"].as_str())
                        .map(|name| format!("{{{{{name}}}}}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    not_sent(
                        request.id.clone(),
                        request.name.clone(),
                        format!(
                            "Not sent. Step {} protects {names}. Step {} must use the same origin.",
                            source + 1,
                            index + 1
                        ),
                    )
                } else {
                    tokio::select! {
                        result = run_step(ctx, &api, &wid, step, &mut vars, Some(pinned), &run.created_by, binding.as_ref()) => result,
                        _ = cancelled.changed() => { run.status = "cancelled".into(); break 'rows; }
                    }
                };
                if protected && !blocked {
                    guard::hide_evidence(&mut result);
                }
                verified &= result.ok && matches!(result.status, Some(200..=299));
                let step_id = new_id();
                let failed = !result.ok;
                result.name = api_secrets::scrub_str(&result.name, &secret_values);
                api_secrets::scrub_json(&mut result.assertions, &secret_values);
                for text in [result.error.as_mut(), result.response_excerpt.as_mut()]
                    .into_iter()
                    .flatten()
                {
                    *text = api_secrets::scrub_str(text, &secret_values);
                }
                let hist_resp = serde_json::to_value(&result).unwrap_or(Value::Null);
                let (inserted, appended) = tokio::join!(
                    api.insert_history(NewApiHistory {
                        workspace_id: wid.clone(), method: request.method.clone(), url: api_secrets::scrub_str(&request.url, &secret_values),
                        status: result.status.map(i64::from), duration_ms: Some(result.duration_ms),
                        request: json!({"source":"automation_run","automation_run_id":run.id,"automation_id":run.automation_id,"request_id":request.id,"dataset_row":row_idx,"step_result_id":step_id,"flow_run_id":flow_run}),
                        response: hist_resp,
                    }),
                    reports.append_step(&run.id, steps_done, row_idx, &step_id, &result),
                );
                if let Ok(entry) = inserted {
                    ctx.broadcast(Event::ApiHistoryAppended {
                        workspace_id: entry.workspace_id,
                        entry_id: entry.id,
                        source: if flow_run.is_some() { "agent" } else { "human" }.into(),
                        session_id: None,
                        request_id: Some(request.id.clone()),
                    });
                }
                if (steps_done + 1).is_multiple_of(PRUNE_EVERY) {
                    prune_history(ctx, &api, &wid).await;
                }
                if let Err(e) = appended {
                    run.status = "interrupted".into();
                    run.error = Some(format!("Could not persist step result: {e}"));
                    break 'rows;
                }
                if failed {
                    if let Some(checkpoint) = checkpoint {
                        guard::remember(step_id, checkpoint);
                    }
                }
                steps_done += 1;
                if !failed {
                    steps_passed += 1;
                }
                if let Some(live) = live()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&run.id)
                {
                    live.progress.send_replace(steps_done);
                }
                publish_progress(ctx, &run, steps_done);
                if failed && (options.stop_on_failure || protected) {
                    run.status = "failed".into();
                    break 'rows;
                }
            }
        }
        run.report.passed = steps_done == (steps.len() - first_step) * run.dataset_rows
            && steps_passed == steps_done;
        if run.status == "running" {
            run.status = if run.report.passed {
                "passed"
            } else {
                "failed"
            }
            .into();
        }
        if run.status == "cancelled" {
            run.error = Some(
                "Run cancelled. An in-flight request may already have reached its server.".into(),
            );
        }
        run.finished_at = Some(chrono::Utc::now().to_rfc3339());
        // Pass lightweight pass/fail counts to save_header without retaining step payloads in memory.
        run.report.steps = (0..steps_done)
            .map(|i| ApiRunStepResult {
                ok: i < steps_passed,
                ..not_sent(String::new(), String::new(), String::new())
            })
            .collect();
        if let Err(e) = reports.save_header(&run).await {
            tracing::error!(run_id=%run.id,error=%e,"could not finalize API automation run");
        }
        run.report.steps.clear();
        if steps_done > 0 {
            prune_history(ctx, &api, &wid).await;
        }
        let keep = runs_keep(ctx, &wid).await;
        if keep > 0
            && reports
                .prune_runs(&wid, &run.automation_id, keep)
                .await
                .is_ok_and(|n| n > 0)
        {
            invalidate_storage_gauge(&wid);
        }
        live_guard.release();
        publish_progress(ctx, &run, steps_done);
    };
    Ok((initial, Box::pin(task)))
}

const PRUNE_EVERY: usize = 50;

/// How many runs per automation to keep (`settings.api_client.automation_runs_keep`).
pub async fn runs_keep(ctx: &dyn ApiClientCtx, wid: &Id) -> i64 {
    ctx.workspace_settings(wid)
        .await
        .and_then(|settings| {
            settings
                .pointer("/api_client/automation_runs_keep")
                .and_then(Value::as_i64)
        })
        .filter(|v| *v > 0)
        .unwrap_or(otto_state::api_runs::RUNS_KEEP_DEFAULT)
}

async fn prune_history(ctx: &dyn ApiClientCtx, api: &ApiClientRepo, wid: &Id) {
    let (max_rows, max_days) = history_retention(ctx, wid).await;
    if api
        .prune_history(wid, max_rows, max_days)
        .await
        .is_ok_and(|n| n > 0)
    {
        invalidate_storage_gauge(wid);
    }
}

/// Run a Thread Flow check's `requests` as the automation `automation` in the
/// top-level collection `collection` (found by name, so unique per flow run),
/// with `{{base_url}}`, as `actor`. The automation is `automation_id`, the
/// check's earlier one, updated in place; never one found by name. Waits for the end and returns
/// the run as it was stored.
#[allow(clippy::too_many_arguments)]
pub async fn run_planned(
    ctx: Arc<dyn ApiClientCtx>,
    wid: &Id,
    actor: &Id,
    flow_run: &Id,
    collection: &str,
    automation: &str,
    automation_id: Option<&Id>,
    requests: &[ApiPlannedRequest],
    base_url: &str,
) -> EngineResult<ApiAutomationRun> {
    let api = ctx.repo();
    let collection_id = match api
        .list_collections(wid)
        .await?
        .into_iter()
        .find(|c| c.name == collection && c.parent_id.is_none())
    {
        Some(c) => c.id,
        None => {
            api.create_collection(NewApiCollection {
                workspace_id: wid.clone(),
                name: collection.into(),
                parent_id: None,
                position: 0,
            })
            .await?
            .id
        }
    };
    let saved = api.list_requests(wid, Some(&collection_id)).await?;
    let mut saved_by_name: HashMap<&str, &ApiRequest> = HashMap::with_capacity(saved.len());
    for req in &saved {
        saved_by_name.entry(req.name.as_str()).or_insert(req);
    }
    let mut steps = Vec::with_capacity(requests.len());
    for (i, planned) in requests.iter().enumerate() {
        let name = format!("{automation} · {}. {}", i + 1, planned.name);
        let (body_mode, body) = match &planned.body {
            None | Some(Value::Null) => ("none", String::new()),
            Some(Value::String(text)) => ("raw", text.clone()),
            Some(json) => ("json", json.to_string()),
        };
        let row = NewApiRequest {
            id: None,
            workspace_id: wid.clone(),
            collection_id: Some(collection_id.clone()),
            name: name.clone(),
            method: planned.method.to_uppercase(),
            url: planned.url.clone(),
            headers: Value::Array(
                planned
                    .headers
                    .iter()
                    .map(|(key, value)| json!({"key": key, "value": value, "enabled": true}))
                    .collect(),
            ),
            query: json!([]),
            body_mode: body_mode.into(),
            body,
            auth: json!({"type": "none"}),
            ssh_connection_id: None,
            // Loopback is allowed for this run only: never a hop beyond it.
            extras: Some(json!({"settings": {"follow_redirects": false}})),
            position: i as i64,
        };
        let request = match saved_by_name.get(name.as_str()) {
            Some(existing) => api.update_request(&existing.id, row).await?,
            None => api.create_request(row).await?,
        };
        steps.push(
            json!({"request_id": request.id, "assertions": planned.assertions,
            "extract": planned.extract}),
        );
    }
    let steps = Value::Array(steps);
    let known = match automation_id {
        Some(id) => (api.get_automation(id).await.ok()).filter(|a| a.workspace_id == *wid),
        None => None,
    };
    let automation = match known {
        Some(existing) => {
            api.update_automation(&existing.id, None, Some(&steps))
                .await?
        }
        None => {
            api.create_automation(NewApiAutomation {
                workspace_id: wid.clone(),
                name: automation.into(),
                steps,
            })
            .await?
        }
    };
    for kind in ["collection", "request", "automation"] {
        ctx.broadcast(Event::ApiClientChanged {
            workspace_id: wid.clone(),
            kind: kind.into(),
            id: None,
            deleted: false,
        });
    }
    let mut vars = serde_json::Map::new();
    vars.insert(
        "base_url".into(),
        Value::from(base_url.trim_end_matches('/')),
    );
    let (run, task) = start_run(
        ctx,
        automation,
        StartApiAutomationRunReq {
            dataset: vec![vars],
            ..Default::default()
        },
        actor,
        true,
        Some(flow_run.clone()),
    )
    .await?;
    // Its own task: a caller that gives up (the self-call's budget) must
    // not cancel the run halfway and leave it "running" forever.
    let _ = otto_core::supervise::spawn_boxed(task).await;
    ApiRunsRepo(api.pool().clone())
        .get(wid, &run.id)
        .await
        .map_err(db_error)
}

#[cfg(test)]
mod batch_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::api::{ApiStepAssertion, ApiStepExtract};
    use otto_core::domain::Connection;
    use otto_core::secrets::SecretStore;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

    #[derive(Clone)]
    struct TestCtx(ApiClientRepo, Arc<dyn SecretStore>);

    #[async_trait::async_trait]
    impl ApiClientCtx for TestCtx {
        fn clone_arc(&self) -> Arc<dyn ApiClientCtx> {
            Arc::new(self.clone())
        }
        fn repo(&self) -> ApiClientRepo {
            self.0.clone()
        }
        fn secrets(&self) -> &Arc<dyn SecretStore> {
            &self.1
        }
        async fn workspace_settings(&self, _: &Id) -> Option<Value> {
            None
        }
        async fn require_editor(&self, _: &User, _: &Id) -> otto_core::Result<()> {
            Ok(())
        }
        async fn tunnel_connection(&self, _: &Id, _: &Id) -> Result<Connection, String> {
            Err("no tunnels here".into())
        }
        fn broadcast(&self, _: Event) {}
        fn park_body(&self, _: &Id, _: &Id, _: Option<String>, _: Vec<u8>) -> Id {
            String::new()
        }
    }

    pub(super) async fn ctx() -> Arc<dyn ApiClientCtx> {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .in_memory(true)
                    .foreign_keys(false),
            )
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        Arc::new(TestCtx(ApiClientRepo::new(pool), Arc::new(NoSecrets)))
    }

    /// A loopback service answering every request with `{"ok":true,"id":7}`.
    async fn service() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = r#"{"ok":true,"id":7}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        format!("http://{addr}")
    }

    fn planned(name: &str, url: &str) -> ApiPlannedRequest {
        ApiPlannedRequest {
            name: name.into(),
            method: "GET".into(),
            url: url.into(),
            headers: Default::default(),
            body: None,
            assertions: vec![
                ApiStepAssertion {
                    kind: "status".into(),
                    path: None,
                    op: "eq".into(),
                    value: json!(200),
                },
                ApiStepAssertion {
                    kind: "json_path".into(),
                    path: Some("$.ok".into()),
                    op: "eq".into(),
                    value: json!(true),
                },
            ],
            extract: vec![ApiStepExtract {
                path: "$.id".into(),
                var: "item".into(),
            }],
        }
    }

    async fn run(
        ctx: &Arc<dyn ApiClientCtx>,
        base_url: &str,
        requests: &[ApiPlannedRequest],
    ) -> ApiAutomationRun {
        run_known(ctx, None, base_url, requests).await
    }

    async fn run_known(
        ctx: &Arc<dyn ApiClientCtx>,
        known: Option<&Id>,
        base_url: &str,
        requests: &[ApiPlannedRequest],
    ) -> ApiAutomationRun {
        let (wid, actor, flow) = ("w".to_string(), "u".to_string(), "flow-1".to_string());
        run_planned(
            ctx.clone(),
            &wid,
            &actor,
            &flow,
            "Flow · Health",
            "1. Health",
            known,
            requests,
            base_url,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_flow_check_reaches_its_loopback_service_and_is_stored_as_a_run() {
        let ctx = ctx().await;
        let base = service().await;
        let requests = [
            planned("health", "{{base_url}}/health"),
            planned("item", "{{base_url}}/items/{{item}}"),
        ];
        let first = run(&ctx, &format!("{base}/"), &requests).await;
        assert_eq!(first.status, "passed", "{:?}", first.report.steps);
        assert_eq!(first.report.steps.len(), 2);
        let excerpt = first.report.steps[0].response_excerpt.as_deref().unwrap();
        assert!(excerpt.contains("\"ok\":true"), "{excerpt}");
        // Run again: the same collection, requests and automation are reused.
        let second = run_known(&ctx, Some(&first.automation_id), &base, &requests).await;
        assert_eq!(second.automation_id, first.automation_id);
        let repo = ctx.repo();
        let wid = "w".to_string();
        assert_eq!(repo.list_collections(&wid).await.unwrap().len(), 1);
        assert_eq!(repo.list_automations(&wid).await.unwrap().len(), 1);
        assert_eq!(repo.list_requests(&wid, None).await.unwrap().len(), 2);
        // A person's run of the same automation has no loopback allowance.
        let automation = repo.get_automation(&first.automation_id).await.unwrap();
        let mut vars = serde_json::Map::new();
        vars.insert("base_url".into(), json!(base));
        let options = StartApiAutomationRunReq {
            dataset: vec![vars],
            ..Default::default()
        };
        let (person, task) = start_run(ctx.clone(), automation, options, &"u".into(), false, None)
            .await
            .unwrap();
        task.await;
        let person = ApiRunsRepo(repo.pool().clone())
            .get(&wid, &person.id)
            .await
            .unwrap();
        assert_eq!(person.status, "failed");
        assert!(person.report.steps[0].response_excerpt.is_none());
        assert!(person.report.steps[0].error.is_some());
    }

    #[tokio::test]
    async fn a_flow_check_run_ends_even_when_its_caller_gives_up() {
        let ctx = ctx().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                let body = r#"{"ok":true,"id":7}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        let requests = [planned("health", "{{base_url}}/health")];
        let dropped = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            run(&ctx, &base, &requests),
        )
        .await;
        assert!(dropped.is_err(), "the caller gave up first");
        let runs = ApiRunsRepo(ctx.repo().pool().clone());
        let id = runs.list(&["w".into()], None, None).await.unwrap()[0]
            .id
            .clone();
        let stored = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let stored = runs.get("w", &id).await.unwrap();
                if stored.status != "running" {
                    return stored;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the run reaches a final state");
        assert_eq!(stored.status, "passed", "{:?}", stored.report.steps);
        assert!(subscribe(&id).is_none(), "its live entry is gone");
    }

    #[tokio::test]
    async fn a_flow_check_follows_no_redirect_and_keeps_out_of_the_persons_cookies() {
        let ctx = ctx().await;
        let beyond = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = format!("http://{}/", beyond.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = hits.clone();
        tokio::spawn(async move {
            while let Ok((_socket, _)) = beyond.accept().await {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let reply = format!("HTTP/1.1 302 Found\r\nlocation: {target}\r\nset-cookie: sid=agent\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        let run = run(&ctx, &base, &[planned("health", "{{base_url}}/health")]).await;
        assert_eq!(
            run.report.steps[0].status,
            Some(302),
            "{:?}",
            run.report.steps
        );
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no second hop"
        );
        let person = crate::engine::client::cookie_jar(&crate::engine::client::jar_scope(
            &"w".into(),
            &"u".into(),
        ));
        assert_eq!(
            person.lock().unwrap().iter_any().count(),
            0,
            "the person's jar is untouched"
        );
    }

    #[tokio::test]
    async fn a_flow_check_never_rewrites_an_automation_found_by_name() {
        let ctx = ctx().await;
        let base = service().await;
        let repo = ctx.repo();
        let mine = repo
            .create_automation(NewApiAutomation {
                workspace_id: "w".into(),
                name: "1. Health".into(),
                steps: json!([]),
            })
            .await
            .unwrap();
        let requests = [planned("health", "{{base_url}}/health")];
        let first = run(&ctx, &base, &requests).await;
        let other = run(&ctx, &base, &requests).await;
        assert_eq!(
            repo.get_automation(&mine.id).await.unwrap().steps,
            json!([])
        );
        assert_ne!(first.automation_id, mine.id);
        assert_ne!(
            first.automation_id, other.automation_id,
            "each check keeps its own"
        );
    }

    #[tokio::test]
    async fn the_daemon_port_and_metadata_stay_blocked_for_a_flow_check() {
        let ctx = ctx().await;
        let own = run(
            &ctx,
            "http://127.0.0.1:7700",
            &[planned("own", "{{base_url}}/api/v1/health")],
        )
        .await;
        let error = own.report.steps[0].error.clone().unwrap_or_default();
        assert!(error.contains("Otto's own daemon"), "{error}");
        let metadata = [planned(
            "metadata",
            "http://169.254.169.254/latest/meta-data",
        )];
        let metadata = run(&ctx, "http://127.0.0.1:1", &metadata).await;
        assert_eq!(metadata.status, "failed");
        let error = metadata.report.steps[0].error.clone().unwrap_or_default();
        assert!(error.contains("blocked"), "{error}");
    }

    #[test]
    fn bounds_dataset_work_and_rejects_empty_automation() {
        assert!(validate_run(&StartApiAutomationRunReq::default(), 0).is_err());
        let options = StartApiAutomationRunReq {
            dataset: vec![serde_json::Map::new(); 11],
            ..Default::default()
        };
        assert!(validate_run(&options, 100).is_err());
        assert!(validate_run(&options, 90).is_ok());
    }

    #[tokio::test]
    async fn perf_guard_start_run_batches_steps_and_skips_unmarked_keychain_reads() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingSecrets(AtomicUsize);
        impl SecretStore for CountingSecrets {
            fn put(&self, _: &str, _: &str) -> otto_core::Result<()> {
                Ok(())
            }
            fn get(&self, _: &str) -> otto_core::Result<Option<String>> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(None)
            }
            fn delete(&self, _: &str) -> otto_core::Result<()> {
                Ok(())
            }
        }

        let pool = otto_state::DbPool::from(
            sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(
                    sqlx::sqlite::SqliteConnectOptions::new()
                        .in_memory(true)
                        .foreign_keys(false),
                )
                .await
                .unwrap(),
        );
        otto_state::migrator().run(&pool).await.unwrap();
        let secrets = Arc::new(CountingSecrets(AtomicUsize::new(0)));
        let repo = ApiClientRepo::new(pool.clone());
        let ctx: Arc<dyn ApiClientCtx> = Arc::new(TestCtx(repo.clone(), secrets.clone()));

        let mut steps = Vec::with_capacity(20);
        for i in 0..20 {
            let req = repo
                .create_request(NewApiRequest {
                    id: None,
                    workspace_id: "w".into(),
                    collection_id: None,
                    name: format!("step-{i}"),
                    method: "GET".into(),
                    url: format!("https://example.test/{i}"),
                    headers: json!([]),
                    query: json!([]),
                    body_mode: "none".into(),
                    body: String::new(),
                    auth: json!({"type": "none"}),
                    ssh_connection_id: None,
                    extras: None,
                    position: i,
                })
                .await
                .unwrap();
            steps.push(json!({"request_id": req.id}));
        }
        let automation = repo
            .create_automation(NewApiAutomation {
                workspace_id: "w".into(),
                name: "twenty-steps".into(),
                steps: Value::Array(steps),
            })
            .await
            .unwrap();

        let ops_before = pool.op_count();
        let (run, task) = start_run(
            ctx,
            automation,
            StartApiAutomationRunReq::default(),
            &"u".into(),
            false,
            None,
        )
        .await
        .unwrap();
        let ops_after = pool.op_count() - ops_before;
        assert!(subscribe(&run.id).is_some(), "live while task exists");
        cancel_run(&run.id);
        drop(task);
        assert!(
            subscribe(&run.id).is_none(),
            "dropping unpolled task must clean up static LIVE map"
        );
        let xpcs = secrets.0.load(Ordering::SeqCst);
        assert_eq!(
            xpcs, 0,
            "20 non-secret steps must perform 0 Keychain reads during start_run"
        );
        // 1 batch list_requests + 1 save_header = 2 SQLite ops total (vs 20 get_request + 1 save_header = 21 before).
        assert!(
            ops_after <= 3,
            "20-step start_run should batch request loads into 1 SQL query (used {ops_after} total DB ops)"
        );
        assert_eq!(run.snapshot.as_array().map(Vec::len), Some(20));
        eprintln!(
            "I4C-4 start_run (20 steps): BEFORE 20 XPCs + 21 DB ops -> AFTER {xpcs} XPCs + {ops_after} DB ops"
        );
    }

    #[test]
    fn validate_run_enforces_dataset_cap_without_panic() {
        let mut big = serde_json::Map::new();
        big.insert("blob".into(), Value::String("a".repeat(1_100_000)));
        let req = StartApiAutomationRunReq {
            dataset: vec![big],
            ..Default::default()
        };
        let err = validate_run(&req, 1).unwrap_err();
        assert!(err.contains("1 MiB"), "unexpected error: {err}");

        let mut small = serde_json::Map::new();
        small.insert("k".into(), Value::String("v".into()));
        let req = StartApiAutomationRunReq {
            dataset: vec![small],
            ..Default::default()
        };
        assert!(validate_run(&req, 1).is_ok());
    }
}
