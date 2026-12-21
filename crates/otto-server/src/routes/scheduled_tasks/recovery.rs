use super::*;
pub(super) use otto_automation::recovery::{transition, validate, validate_destination};
use otto_automation::scheduled_delivery::{recipients, send};

pub(super) async fn deliveries(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Value>> {
    let run = ctx.scheduled_tasks.get_run(&id).await?;
    require_ws_role(&ctx, &user, &run.workspace_id, WorkspaceRole::Viewer).await?;
    let mut rows = ctx.scheduled_tasks.receipts(&id).await?;
    if !rows.is_empty() {
        let task = ctx.scheduled_tasks.get_run_task_snapshot(&id).await?;
        let current = ctx.scheduled_tasks.get(&task.id).await?;
        let owner = task.created_by.as_ref() == Some(&user.id)
            && current.created_by == task.created_by
            && current.destination == task.destination
            && !otto_core::auth::request_is_agent();
        for (r, d) in rows.iter_mut().zip(recipients(&task.destination)) {
            r["kind"] = d["type"].clone();
            if owner {
                let target = d
                    .get("chat_id")
                    .or_else(|| d.get("to"))
                    .or_else(|| d.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("workspace default");
                r["target"] = json!(target);
                r["can_retry"] = json!(matches!(r["state"].as_str(), Some("failed" | "unknown")));
            }
        }
    }
    Ok(Json(json!(rows)))
}

pub(super) async fn retry(
    Path((id, index)): Path<(String, i64)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Value>> {
    let run = ctx.scheduled_tasks.get_run(&id).await?;
    require_ws_role(&ctx, &user, &run.workspace_id, WorkspaceRole::Editor).await?;
    let task = ctx.scheduled_tasks.get_run_task_snapshot(&id).await?;
    if otto_core::auth::request_is_agent() || task.created_by.as_ref() != Some(&user.id) {
        return Err(ApiError(Error::Forbidden(
            "Only the task owner can retry a delivery.".into(),
        )));
    }
    send(&ctx, &id, index, true).await?;
    Ok(Json(json!({"ok":true})))
}

pub(super) async fn redactions(
    CurrentUser(_user): CurrentUser,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let sample = body["sample"]
        .as_str()
        .filter(|s| s.len() <= 32768)
        .ok_or_else(|| ApiError(Error::Invalid("Use a sample under 32 KiB.".into())))?;
    let redacted = otto_core::redact::redact_text(sample).value;
    Ok(Json(json!({"text":redacted})))
}

pub(super) async fn stewardship(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<Value>,
) -> ApiResult<Json<ScheduledTask>> {
    if otto_core::auth::request_is_agent() {
        return Err(ApiError(Error::Forbidden(
            "Transfer requires a person.".into(),
        )));
    }
    let task = ctx.scheduled_tasks.get(&id).await?;
    require_ws_role(&ctx, &user, &task.workspace_id, WorkspaceRole::Editor).await?;
    if body["updated_at"].as_str() != Some(task.updated_at.as_str()) {
        return Err(ApiError(Error::Conflict(
            "Refresh the task before accepting changes.".into(),
        )));
    }
    let username = match body["action"].as_str() {
        Some("offer") => Some(body["username"].as_str().unwrap_or("").trim()),
        Some("accept" | "cancel") => None,
        _ => {
            return Err(ApiError(Error::Invalid(
                "Choose offer, accept or cancel.".into(),
            )))
        }
    };
    Ok(Json(
        ctx.scheduled_tasks
            .stewardship(&task, &user.id, username, body["action"] == "accept")
            .await?,
    ))
}
