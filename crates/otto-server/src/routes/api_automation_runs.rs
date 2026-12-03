//! Durable, cancellable automation execution. Inputs are pinned before spawning;
//! each completed step is saved before starting the next outbound request.
use crate::auth::{require_ws_role, CurrentAuthContext, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::state::ServerCtx;
use axum::extract::{Path, Query, State};
use axum::{http::HeaderMap, Json};
use otto_apiclient::{engine, secrets as api_secrets};
use otto_core::api::{ApiAutomationRun, ApiRunResult, ApiRunStepResult, StartApiAutomationRunReq};
use otto_core::domain::{ApiRequest, WorkspaceRole};
use otto_core::{new_id, Error, Id};
use otto_state::{api_runs::ApiRunsRepo, ApiClientRepo, NewApiHistory};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use tokio::sync::watch;

struct LiveRun {
    cancel: watch::Sender<bool>,
    progress: watch::Sender<usize>,
}

fn live() -> &'static Mutex<HashMap<Id, LiveRun>> {
    static LIVE: OnceLock<Mutex<HashMap<Id, LiveRun>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Progress channel for an in-flight run (`None` once finished or unknown).
pub(crate) fn subscribe(run_id: &Id) -> Option<watch::Receiver<usize>> {
    live()
        .lock()
        .unwrap()
        .get(run_id)
        .map(|r| r.progress.subscribe())
}

fn publish_progress(ctx: &ServerCtx, run: &ApiAutomationRun, steps_done: usize) {
    let _ = ctx.events.send(otto_core::event::Event::ApiRunProgress {
        workspace_id: run.workspace_id.clone(),
        automation_id: run.automation_id.clone(),
        run_id: run.id.clone(),
        status: run.status.clone(),
        steps_done,
    });
}
fn db_error(e: sqlx::Error) -> ApiError {
    ApiError(if matches!(e, sqlx::Error::RowNotFound) {
        Error::NotFound("automation run".into())
    } else {
        Error::Internal(e.to_string())
    })
}
fn validate(options: &StartApiAutomationRunReq, step_count: usize) -> Result<(), String> {
    if step_count == 0 {
        return Err("Add at least one saved request before running.".into());
    }
    if step_count.saturating_mul(options.dataset.len().max(1)) > 1000 {
        return Err("A run supports at most 1000 request executions across dataset rows.".into());
    }
    if serde_json::to_vec(&options.dataset)
        .map_err(|e| e.to_string())?
        .len()
        > 1024 * 1024
    {
        return Err("Dataset exceeds 1 MiB.".into());
    }
    Ok(())
}

pub async fn start(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    CurrentAuthContext(auth): CurrentAuthContext,
    headers: HeaderMap,
    Json(options): Json<StartApiAutomationRunReq>,
) -> ApiResult<Json<ApiAutomationRun>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let api = ApiClientRepo::new(ctx.pool.clone());
    let automation = api.get_automation(&id).await?;
    if automation.workspace_id != wid {
        return Err(ApiError(Error::NotFound("automation".into())));
    }
    let steps = automation.steps.as_array().cloned().unwrap_or_default();
    validate(&options, steps.len()).map_err(|e| ApiError(Error::Invalid(e)))?;
    let (initial_vars, environment, env_secrets) =
        engine::resolve_environment(&ctx, &api, &wid, options.environment_id.as_ref()).await?;
    let mut secret_values: Vec<String> = env_secrets.values().cloned().collect();
    // An agent-started run keeps every stored secret on its bound host (see
    // `run_step`); a person's run is theirs to aim.
    let binding = engine::StepSecretBinding::for_caller(
        engine::is_agent_caller(&headers, &auth),
        &api,
        &wid,
        &initial_vars,
        environment.as_ref(),
        &env_secrets,
    )
    .await?;
    let mut req_cache: HashMap<String, ApiRequest> = HashMap::new();
    let mut requests = Vec::with_capacity(steps.len());
    let mut snapshot = Vec::with_capacity(steps.len());
    for step in &steps {
        let rid = step.get("request_id").and_then(Value::as_str).unwrap_or("");
        let request = match req_cache.get(rid) {
            Some(cached) => cached.clone(),
            None => {
                let loaded = api.get_request(&rid.to_string()).await?;
                if loaded.workspace_id != wid {
                    return Err(ApiError(Error::NotFound("request".into())));
                }
                secret_values.extend(
                    api_secrets::load_blob_async(&ctx.secrets, &api_secrets::request_ref(rid))
                        .await
                        .into_values(),
                );
                req_cache.insert(rid.to_string(), loaded.clone());
                loaded
            }
        };
        snapshot.push(json!({"request_id":rid,"name":request.name,"method":request.method,"url":request.url,"updated_at":request.updated_at,
            "assertions":step.get("assertions"),"extract":step.get("extract")}));
        requests.push(request);
    }
    for row in &options.dataset {
        secret_values.extend(row.values().filter_map(Value::as_str).map(str::to_string));
    }
    let mut snapshot = Value::Array(snapshot);
    api_secrets::scrub_json(&mut snapshot, &secret_values);
    let mut run = ApiAutomationRun {
        id: new_id(),
        workspace_id: wid.clone(),
        automation_id: id.clone(),
        environment_id: environment.map(|e| e.id),
        created_by: user.id.clone(),
        status: "running".into(),
        created_at: chrono::Utc::now().to_rfc3339(),
        finished_at: None,
        stop_on_failure: options.stop_on_failure,
        dataset_rows: options.dataset.len().max(1),
        snapshot,
        report: ApiRunResult {
            automation_id: id,
            steps: vec![],
            passed: false,
        },
        result_rows: vec![],
        result_ids: vec![],
        error: None,
        steps_total: None,
        steps_passed: None,
    };
    let reports = ApiRunsRepo(ctx.pool.clone());
    reports.save_header(&run).await.map_err(db_error)?;
    let initial = run.clone();
    let (cancel, mut cancelled) = watch::channel(false);
    let (progress, _) = watch::channel(0usize);
    live()
        .lock()
        .unwrap()
        .insert(run.id.clone(), LiveRun { cancel, progress });
    otto_core::supervise::spawn_boxed(async move {
        let rows = if options.dataset.is_empty() {
            vec![serde_json::Map::new()]
        } else {
            options.dataset
        };
        let (mut steps_done, mut steps_passed) = (0usize, 0usize);
        'rows: for (row_idx, row) in rows.into_iter().enumerate() {
            let mut vars = initial_vars.clone();
            vars.extend(row);
            for (step, request) in steps.iter().zip(&requests) {
                if *cancelled.borrow() {
                    run.status = "cancelled".into();
                    break 'rows;
                }
                let mut result = tokio::select! {
                    result = engine::run_step(&ctx, &api, &wid, step, &mut vars, Some(request.clone()), &run.created_by, binding.as_ref()) => result,
                    _ = cancelled.changed() => { run.status = "cancelled".into(); break 'rows; }
                };
                let step_id = new_id();
                let failed = !result.ok;
                result.name = api_secrets::scrub_str(&result.name, &secret_values);
                api_secrets::scrub_json(&mut result.assertions, &secret_values);
                if let Some(err) = result.error.as_mut() {
                    *err = api_secrets::scrub_str(err, &secret_values);
                }
                let hist_resp = serde_json::to_value(&result).expect("serializable step");
                let (inserted, appended) = tokio::join!(
                    api.insert_history(NewApiHistory {
                        workspace_id: wid.clone(), method: request.method.clone(), url: api_secrets::scrub_str(&request.url, &secret_values),
                        status: result.status.map(i64::from), duration_ms: Some(result.duration_ms),
                        request: json!({"source":"automation_run","automation_run_id":run.id,"automation_id":run.automation_id,"request_id":request.id,"dataset_row":row_idx,"step_result_id":step_id}),
                        response: hist_resp,
                    }),
                    reports.append_step(&run.id, steps_done, row_idx, &step_id, &result),
                );
                if let Ok(entry) = inserted {
                    let _ = ctx
                        .events
                        .send(otto_core::event::Event::ApiHistoryAppended {
                            workspace_id: entry.workspace_id,
                            entry_id: entry.id,
                            source: "human".into(),
                            session_id: None,
                            request_id: Some(request.id.clone()),
                        });
                }
                if (steps_done + 1).is_multiple_of(PRUNE_EVERY) {
                    prune_history(&ctx, &api, &wid).await;
                }
                if let Err(e) = appended {
                    run.status = "interrupted".into();
                    run.error = Some(format!("Could not persist step result: {e}"));
                    break 'rows;
                }
                steps_done += 1;
                if !failed {
                    steps_passed += 1;
                }
                if let Some(live) = live().lock().unwrap().get(&run.id) {
                    live.progress.send_replace(steps_done);
                }
                publish_progress(&ctx, &run, steps_done);
                if failed && options.stop_on_failure {
                    run.status = "failed".into();
                    break 'rows;
                }
            }
        }
        run.report.passed =
            steps_done == steps.len() * run.dataset_rows && steps_passed == steps_done;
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
                request_id: String::new(),
                name: String::new(),
                status: None,
                duration_ms: 0,
                ok: i < steps_passed,
                assertions: Value::Null,
                error: None,
            })
            .collect();
        if let Err(e) = reports.save_header(&run).await {
            tracing::error!(run_id=%run.id,error=%e,"could not finalize API automation run");
        }
        run.report.steps.clear();
        if steps_done > 0 {
            prune_history(&ctx, &api, &wid).await;
        }
        let keep = runs_keep(&ctx, &wid).await;
        if keep > 0
            && reports
                .prune_runs(&wid, &run.automation_id, keep)
                .await
                .is_ok_and(|n| n > 0)
        {
            engine::invalidate_storage_gauge(&wid);
        }
        live().lock().unwrap().remove(&run.id);
        publish_progress(&ctx, &run, steps_done);
    });
    Ok(Json(initial))
}

const PRUNE_EVERY: usize = 50;

pub(crate) async fn runs_keep(ctx: &ServerCtx, wid: &Id) -> i64 {
    ctx.workspaces
        .get(wid)
        .await
        .ok()
        .and_then(|ws| {
            ws.settings
                .pointer("/api_client/automation_runs_keep")
                .and_then(Value::as_i64)
        })
        .filter(|v| *v > 0)
        .unwrap_or(otto_state::api_runs::RUNS_KEEP_DEFAULT)
}

async fn prune_history(ctx: &ServerCtx, api: &ApiClientRepo, wid: &Id) {
    let (max_rows, max_days) = engine::history_retention(ctx, wid).await;
    if api
        .prune_history(wid, max_rows, max_days)
        .await
        .is_ok_and(|n| n > 0)
    {
        engine::invalidate_storage_gauge(wid);
    }
}

#[derive(Deserialize)]
pub struct ListQuery {
    pub automation_id: Option<String>,
    pub before: Option<String>,
}
pub async fn list(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Vec<ApiAutomationRun>>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let rows = ApiRunsRepo(ctx.pool.clone())
        .list(&wid, q.automation_id.as_deref(), q.before.as_deref())
        .await
        .map_err(db_error)?;
    Ok(Json(rows))
}
#[derive(Deserialize)]
pub struct GetQuery {
    pub after: Option<usize>,
}
pub async fn get(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<GetQuery>,
) -> ApiResult<Json<ApiAutomationRun>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let repo = ApiRunsRepo(ctx.pool.clone());
    let run = match q.after {
        Some(after) => repo.get_after(&wid, &id, after).await,
        None => repo.get(&wid, &id).await,
    }
    .map_err(db_error)?;
    Ok(Json(run))
}
pub async fn cancel(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<ApiAutomationRun>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let run = ApiRunsRepo(ctx.pool.clone())
        .get(&wid, &id)
        .await
        .map_err(db_error)?;
    if let Some(live) = live().lock().unwrap().get(&id) {
        let _ = live.cancel.send(true);
    }
    Ok(Json(run))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_dataset_work_and_rejects_empty_automation() {
        assert!(validate(&StartApiAutomationRunReq::default(), 0).is_err());
        let options = StartApiAutomationRunReq {
            dataset: vec![serde_json::Map::new(); 11],
            ..Default::default()
        };
        assert!(validate(&options, 100).is_err());
        assert!(validate(&options, 90).is_ok());
    }
}
