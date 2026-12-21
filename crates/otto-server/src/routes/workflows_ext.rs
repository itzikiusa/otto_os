//! The workflow routes added on threads (engine.md §10.1, addendum §2.6),
//! mounted beside `protected_routes` as one sub-router:
//!
//! - `POST /workflow-runs/{id}/nodes/{node_id}/skip` — Editor; skips one
//!   running step (the chat `skip` marker); 409 when it is not running or is
//!   the approval gate the run waits on.
//! - `POST /workflows/{id}/optimize` `{change_ids?}` — Viewer; the rule-based
//!   draft for that selection (absent = the pre-selected changes).
//! - `POST /workflows/{id}/optimize/apply` `{base_version, change_ids}` —
//!   Editor and a person's credential (DR-110): the graph is re-derived from
//!   the stored version, never taken from the client, and saved with an
//!   atomic version check (409 when it changed, 422 when a change now fails).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use otto_core::domain::WorkspaceRole;
use otto_core::workflows::{NodeStatus, WorkflowGraph};
use otto_core::{Error, Id};
use otto_state::WorkflowsRepo;
use otto_workflows::optimize::{self, Options};
use otto_workflows::validation::{validate, IssueClass};
use serde::Deserialize;
use serde_json::json;

use crate::auth::{require_ws_role, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::state::ServerCtx;

pub fn routes() -> axum::Router<ServerCtx> {
    use crate::fast_routing::{post, FastRouter};
    FastRouter::new()
        .route("/workflow-runs/{id}/nodes/{node_id}/skip", post(skip_node))
        .route(
            "/workflow-runs/{id}/nodes/{node_id}/steer",
            post(steer_node),
        )
        .route(
            "/workflow-runs/{id}/attention/{attention_id}/answer",
            post(answer_attention),
        )
        .route("/workflows/{id}/optimize", post(draft))
        .route("/workflows/{id}/optimize/apply", post(apply))
        .into_router()
}

async fn skip_node(
    Path((id, node_id)): Path<(Id, String)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<serde_json::Value>> {
    let run = WorkflowsRepo::new(ctx.pool.clone()).get_run(&id).await?;
    require_ws_role(&ctx, &user, &run.workspace_id, WorkspaceRole::Editor).await?;
    let running = run
        .nodes
        .iter()
        .any(|n| n.node_id == node_id && n.status == NodeStatus::Running);
    if !running {
        return Err(ApiError(Error::Conflict(format!(
            "step {node_id} is not running"
        ))));
    }
    if run.waiting_approval && run.approval_node_id.as_deref() == Some(node_id.as_str()) {
        return Err(ApiError(Error::Conflict(
            "an approval step can't be skipped — approve or reject it".into(),
        )));
    }
    otto_workflows::WorkflowCtx::request_skip_current(&ctx, &id, &node_id);
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct SteerStepReq {
    message: String,
}

/// Live steer of a RUNNING step's thread: into the running turn (`now`) or,
/// where the agent cannot take it mid-turn, the thread's queue — sent at
/// the same step's next turn boundary (`queued`). 409: not running, or the
/// step has no open thread (a terminal-runner or non-agent step).
async fn steer_node(
    Path((id, node_id)): Path<(Id, String)>,
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(req): Json<SteerStepReq>,
) -> ApiResult<Json<serde_json::Value>> {
    crate::auth::require_human(&auth.0)?;
    let run = WorkflowsRepo::new(ctx.pool.clone()).get_run(&id).await?;
    require_ws_role(&ctx, &user, &run.workspace_id, WorkspaceRole::Editor).await?;
    let text = otto_workflows::steering::validate(&req.message)?;
    let running = run
        .nodes
        .iter()
        .any(|n| n.node_id == node_id && n.status == NodeStatus::Running);
    if !running {
        return Err(ApiError(Error::Conflict(format!(
            "step {node_id} is not running"
        ))));
    }
    use otto_workflows::reach::{route, steer_entry, Route};
    let (thread, notify) = match route(&id, &node_id) {
        Route::Thread(t, n) => (t, n),
        Route::NotStarted => {
            let msg = "the step has not opened its conversation yet — try again in a moment";
            return Err(ApiError(Error::Conflict(msg.into())));
        }
        Route::None => {
            let msg = "this step has no conversation to steer — add a note for the next step";
            return Err(ApiError(Error::Conflict(msg.into())));
        }
    };
    let mut p = otto_core::agent_runtime::RuntimePromptReq::of(&text);
    p.delivery = Some(otto_core::agent_runtime::PromptDelivery::Steer);
    let resp = ctx.agent_runtime.prompt_with(&thread, &p).await?;
    let delivered = if resp.queued_id.is_some() {
        "queued"
    } else {
        "now"
    };
    notify(steer_entry(&text, &user.display_name, delivered));
    Ok(Json(json!({"delivered": delivered})))
}

#[derive(Deserialize)]
struct AnswerReq {
    answer: String,
}

/// Answer a step's question by its attention id (`Attention::request_id`),
/// as answering it in the step's conversation does. A repeat of the answer
/// it already got is `{already: true}`; a different one, 409.
async fn answer_attention(
    Path((id, attention_id)): Path<(Id, String)>,
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(req): Json<AnswerReq>,
) -> ApiResult<Json<serde_json::Value>> {
    use otto_workflows::reach::{answer_text, answers_from_text};
    crate::auth::require_human(&auth.0)?;
    let run = WorkflowsRepo::new(ctx.pool.clone()).get_run(&id).await?;
    require_ws_role(&ctx, &user, &run.workspace_id, WorkspaceRole::Editor).await?;
    let conflict = |m: &str| ApiError(Error::Conflict(m.into()));
    let same = |a: &str| otto_workflows::reach::same_answer(a, &req.answer);
    let asked = run.nodes.iter().find_map(|n| {
        let a = n.attention.as_ref()?;
        (a.request_id.as_deref() == Some(attention_id.as_str())).then_some((n, a))
    });
    let Some((node, att)) = asked else {
        // Answered already: recognised by the request id on the step's record.
        let done = run.nodes.iter().find_map(|n| {
            let e = n
                .human_log
                .iter()
                .rev()
                .find(|e| e.request_id.as_deref() == Some(&attention_id))?;
            Some((n.node_id.clone(), e.text.clone()))
        });
        return match done {
            Some((n, text)) if same(&text) => Ok(Json(json!({"node_id": n, "already": true}))),
            Some(_) => Err(conflict("the question was already answered")),
            None => Err(ApiError(Error::NotFound(
                "no such question on this run".into(),
            ))),
        };
    };
    if att.kind != otto_core::agent_runtime::AttentionKind::Question {
        return Err(conflict(
            "this wait is not a question — decide it on its card",
        ));
    }
    let thread = att
        .thread_id
        .clone()
        .ok_or_else(|| conflict("the question has no conversation"))?;
    let r = ctx.agent_runtime.request(&thread, &attention_id).await?;
    if r.status != otto_core::agent_runtime::RuntimeRequestStatus::Pending {
        let given = r.answers.as_deref().map(answer_text).unwrap_or_default();
        return match same(&given) {
            true => Ok(Json(json!({"node_id": node.node_id, "already": true}))),
            false => Err(conflict("the question was already answered")),
        };
    }
    let answers =
        answers_from_text(&r.questions, &req.answer).map_err(|m| ApiError(Error::Invalid(m)))?;
    ctx.agent_runtime
        .note_resolver(&thread, &attention_id, &user.id)
        .await;
    ctx.agent_runtime
        .respond_question(&thread, &attention_id, answers)
        .await?;
    Ok(Json(json!({"node_id": node.node_id, "already": false})))
}

#[derive(Deserialize, Default)]
struct DraftReq {
    change_ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct ApplyReq {
    base_version: i64,
    change_ids: Vec<String>,
}

/// A draft must pass everything a run needs (warnings never block).
fn blocking(g: &WorkflowGraph) -> Vec<String> {
    let issues = validate(g).into_iter();
    issues
        .filter(|i| i.class != IssueClass::Warning)
        .map(|i| i.message)
        .collect()
}

/// `wf_max_parallel_steps` as the engine reads it (default 4, 1–100).
async fn max_parallel(ctx: &ServerCtx) -> usize {
    let settings = otto_state::SettingsRepo::new(ctx.pool.clone());
    let v = settings.get("wf_max_parallel_steps").await.ok().flatten();
    let n = v
        .and_then(|v| v.as_u64())
        .unwrap_or(otto_workflows::schedule::DEFAULT_MAX_PARALLEL_STEPS as u64);
    let range = otto_workflows::schedule::MAX_PARALLEL_STEPS_RANGE;
    n.clamp(*range.start() as u64, *range.end() as u64) as usize
}

async fn draft(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<DraftReq>>,
) -> ApiResult<Json<optimize::OptimizeDraft>> {
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    let wf = repo.get(&id).await?;
    require_ws_role(&ctx, &user, &wf.workspace_id, WorkspaceRole::Viewer).await?;
    let history = repo.list_runs(&id).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let opts = Options {
        selection: req.change_ids.as_deref(),
        max_parallel_steps: max_parallel(&ctx).await,
        validate: &blocking,
    };
    Ok(Json(optimize::plan(&wf, &history, &opts)))
}

async fn apply(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(req): Json<ApplyReq>,
) -> Result<Response, ApiError> {
    use crate::routes::workflows::{require_human_for, GRAPH_WRITE_REFUSED};
    require_human_for(&auth, GRAPH_WRITE_REFUSED)?;
    let repo = WorkflowsRepo::new(ctx.pool.clone());
    let wf = repo.get(&id).await?;
    require_ws_role(&ctx, &user, &wf.workspace_id, WorkspaceRole::Editor).await?;
    if wf.version != req.base_version {
        let now = wf.version;
        return Err(ApiError(Error::Conflict(format!(
            "workflow changed elsewhere (now version {now})"
        ))));
    }
    let history = repo.list_runs(&id).await?;
    let max_parallel_steps = max_parallel(&ctx).await;
    // Sync block: the options borrow a non-Sync validator.
    let derived = {
        let opts = Options {
            selection: Some(&req.change_ids),
            max_parallel_steps,
            validate: &blocking,
        };
        optimize::apply(&wf, &history, &req.change_ids, &opts).map(|(g, changes)| {
            let note = optimize::version_note(&user.display_name, &changes, &req.change_ids);
            (g, note)
        })
    };
    let (graph, note) = match derived {
        Ok(v) => v,
        Err(message) => {
            let body = json!({"code": "invalid", "message": message});
            return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response());
        }
    };
    let saved = repo
        .publish(
            &id,
            None,
            None,
            None,
            Some(&graph),
            None,
            &note,
            Some(&user.id),
            None,
            Some(req.base_version),
        )
        .await?;
    Ok(Json(saved).into_response())
}

#[cfg(test)]
#[path = "workflows_ext_tests.rs"]
mod tests;
