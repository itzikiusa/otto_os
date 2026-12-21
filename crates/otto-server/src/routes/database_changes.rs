//! HTTP contract for independently reviewed MySQL/PostgreSQL changes.
use crate::{
    auth::{BearerToken, CurrentAuthContext},
    database_changes as service,
    error::ApiResult,
    fast_routing::{get, post, FastRouter},
    state::ServerCtx,
};
use axum::{
    extract::{Path, Query, State},
    Extension, Json, Router,
};
use otto_core::{Error, Id};
use otto_state::{
    database_changes::{
        ChangeAttempt, ChangeEvent, ChangeInput, DatabaseChange, DatabaseChangesRepo,
    },
    UsersRepo,
};
use serde::{Deserialize, Serialize};

pub fn api_router() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/database-changes", get(list).post(create))
        .route("/database-changes/{id}", get(detail).put(revise))
        .route("/database-changes/{id}/executors", get(executors))
        .route("/database-changes/{id}/validate", post(validate))
        .route("/database-changes/{id}/rehearse", post(rehearse))
        .route("/database-changes/{id}/review", post(review))
        .route("/database-changes/{id}/submit", post(submit))
        .route("/database-changes/{id}/approve", post(approve))
        .route("/database-changes/{id}/reject", post(reject))
        .route("/database-changes/{id}/execute", post(execute))
        .route("/database-changes/{id}/cancel", post(cancel))
        .route("/database-changes/{id}/reconcile", post(reconcile))
        .into_router()
}
#[derive(Deserialize)]
struct ListQuery {
    before: Option<String>,
    connection_id: Option<String>,
}
#[derive(Serialize)]
struct Detail {
    change: DatabaseChange,
    attempts: Vec<ChangeAttempt>,
    history: Vec<ChangeEvent>,
    target_locked: bool,
    overlaps: Vec<service::overlaps::Overlap>,
    /// Display names of the people the change names (author, executor,
    /// approver, attempt executors and history actors), by user id.
    people: std::collections::BTreeMap<String, String>,
}
#[derive(Deserialize)]
struct Revision {
    revision: i64,
    #[serde(default)]
    note: String,
}
#[derive(Deserialize)]
struct Revise {
    revision: i64,
    #[serde(flatten)]
    input: ChangeInput,
}
#[derive(Deserialize)]
struct Validate {
    revision: i64,
    executor_id: Id,
}
#[derive(Deserialize)]
struct Reconcile {
    revision: i64,
    attempt_id: Id,
    outcome: String,
    note: String,
}
fn expected(change: &DatabaseChange, revision: i64) -> otto_core::Result<()> {
    if change.revision != revision {
        Err(Error::Conflict(
            "change revision is stale; refresh before continuing".into(),
        ))
    } else {
        Ok(())
    }
}
async fn list(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Vec<DatabaseChange>>> {
    service::token_gate(&auth)?;
    let changes = DatabaseChangesRepo::new(ctx.pool.clone())
        .list(q.before.as_deref())
        .await?;
    let mut out = Vec::with_capacity(changes.len());
    for change in changes {
        if q.connection_id
            .as_ref()
            .is_none_or(|id| change.targets.iter().any(|t| &t.connection_id == id))
            && service::visible(&ctx, &auth.effective_user, &change).await
        {
            out.push(change)
        }
    }
    Ok(Json(out))
}
async fn detail(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
) -> ApiResult<Json<Detail>> {
    let change = service::load_visible(&ctx, &auth, &id).await?;
    let repo = DatabaseChangesRepo::new(ctx.pool.clone());
    let (items, attempts) = tokio::try_join!(repo.history(&id), repo.attempts(&id))?;
    let mut history = Vec::with_capacity(items.len());
    for item in items {
        // Revision snapshots can contain targets that are no longer in the
        // current revision. Authorize their original scope before returning SQL.
        if let Some(targets) = item.data.get("targets") {
            let old_targets: Vec<otto_state::database_changes::ChangeTarget> =
                serde_json::from_value(targets.clone())
                    .map_err(|_| Error::Internal("invalid revision history".into()))?;
            let mut historical = change.clone();
            historical.targets = old_targets;
            if !service::visible(&ctx, &auth.effective_user, &historical).await {
                continue;
            }
        }
        history.push(item);
    }
    let ids = [&change.author_id, &change.real_author_id]
        .into_iter()
        .chain(change.executor_id.iter())
        .chain(change.approved_by.iter())
        .chain(change.approved_real_by.iter())
        .chain(attempts.iter().map(|a| &a.executor_id))
        .chain(history.iter().flat_map(|e| [&e.actor_id, &e.real_actor_id]));
    let mut seen = std::collections::HashSet::new();
    let unique_ids: Vec<String> = ids
        .filter(|id| seen.insert(id.as_str()))
        .map(ToString::to_string)
        .collect();
    let people: std::collections::BTreeMap<String, String> = UsersRepo::new(ctx.pool.clone())
        .display_names_by_ids(&unique_ids)
        .await?
        .into_iter()
        .collect();
    let target_locked = repo.target_locked(&change).await?;
    let overlaps = service::overlaps::list(&ctx.pool, &auth.effective_user, &change).await?;
    Ok(Json(Detail {
        overlaps,
        target_locked,
        change,
        attempts,
        history,
        people,
    }))
}
async fn create(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Json(input): Json<ChangeInput>,
) -> ApiResult<Json<DatabaseChange>> {
    service::token_gate(&auth)?;
    let input = service::normalize(input)?;
    service::authorize(&ctx, &auth.effective_user, &input.targets, "change_submit").await?;
    Ok(Json(
        DatabaseChangesRepo::new(ctx.pool.clone())
            .create(&input, &auth.effective_user.id, &auth.real_user.id)
            .await?,
    ))
}
async fn revise(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
    Json(req): Json<Revise>,
) -> ApiResult<Json<DatabaseChange>> {
    let old = service::load_visible(&ctx, &auth, &id).await?;
    expected(&old, req.revision)?;
    service::author(&old, &auth)?;
    let input = service::normalize(req.input)?;
    service::authorize(&ctx, &auth.effective_user, &old.targets, "change_submit").await?;
    service::authorize(&ctx, &auth.effective_user, &input.targets, "change_submit").await?;
    Ok(Json(
        DatabaseChangesRepo::new(ctx.pool.clone())
            .revise(&old, &input, &auth.effective_user.id, &auth.real_user.id)
            .await?,
    ))
}
async fn validate(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
    Json(req): Json<Validate>,
) -> ApiResult<Json<DatabaseChange>> {
    let old = service::load_visible(&ctx, &auth, &id).await?;
    expected(&old, req.revision)?;
    service::author(&old, &auth)?;
    service::authorize(&ctx, &auth.effective_user, &old.targets, "change_submit").await?;
    let executor = UsersRepo::new(ctx.pool.clone())
        .get(&req.executor_id)
        .await?;
    if !matches!(old.status.as_str(), "draft" | "validated" | "rejected") {
        return Err(Error::Conflict("Only an editable revision can be validated.".into()).into());
    }
    let snapshots = service::snapshots(&ctx, &old, &executor).await?;
    let mut old = old;
    service::drift::capture(&ctx.db_explorer, &mut old).await?;
    Ok(Json(
        DatabaseChangesRepo::new(ctx.pool.clone())
            .validate(
                &old,
                &executor.id,
                &snapshots,
                &auth.effective_user.id,
                &auth.real_user.id,
            )
            .await?,
    ))
}
async fn submit(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
    Json(req): Json<Revision>,
) -> ApiResult<Json<DatabaseChange>> {
    let old = service::load_visible(&ctx, &auth, &id).await?;
    expected(&old, req.revision)?;
    service::author(&old, &auth)?;
    service::fresh_approval(&ctx, &old).await?;
    Ok(Json(
        DatabaseChangesRepo::new(ctx.pool.clone())
            .transition(
                &old,
                "awaiting_review",
                &auth.effective_user.id,
                &auth.real_user.id,
                &req.note,
            )
            .await?,
    ))
}
async fn approve(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
    Json(req): Json<Revision>,
) -> ApiResult<Json<DatabaseChange>> {
    let old = service::load_visible(&ctx, &auth, &id).await?;
    expected(&old, req.revision)?;
    service::authorize(&ctx, &auth.effective_user, &old.targets, "change_approve").await?;
    service::fresh_approval(&ctx, &old).await?;
    Ok(Json(
        DatabaseChangesRepo::new(ctx.pool.clone())
            .transition(
                &old,
                "approved",
                &auth.effective_user.id,
                &auth.real_user.id,
                &req.note,
            )
            .await?,
    ))
}
async fn reject(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
    Json(req): Json<Revision>,
) -> ApiResult<Json<DatabaseChange>> {
    let old = service::load_visible(&ctx, &auth, &id).await?;
    expected(&old, req.revision)?;
    service::authorize(&ctx, &auth.effective_user, &old.targets, "change_approve").await?;
    if req.note.trim().is_empty() {
        return Err(Error::Invalid("explain why revision is needed".into()).into());
    }
    Ok(Json(
        DatabaseChangesRepo::new(ctx.pool.clone())
            .transition(
                &old,
                "rejected",
                &auth.effective_user.id,
                &auth.real_user.id,
                &req.note,
            )
            .await?,
    ))
}
async fn execute(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Extension(BearerToken(token)): Extension<BearerToken>,
    Path(id): Path<Id>,
    Json(req): Json<Revision>,
) -> ApiResult<Json<DatabaseChange>> {
    let old = service::load_visible(&ctx, &auth, &id).await?;
    expected(&old, req.revision)?;
    service::authorize(&ctx, &auth.effective_user, &old.targets, "change_execute").await?;
    if old.status != "approved" || old.executor_id.as_ref() != Some(&auth.effective_user.id) {
        return Err(Error::Conflict(
            "Only the assigned executor can run the approved revision.".into(),
        )
        .into());
    }
    let snapshots = service::fresh_approval(&ctx, &old).await?;
    let approver = UsersRepo::new(ctx.pool.clone())
        .get(
            old.approved_by
                .as_ref()
                .ok_or_else(|| Error::Conflict("independent approval required".into()))?,
        )
        .await?;
    service::authorize(&ctx, &approver, &old.targets, "change_approve").await?;
    let repo = DatabaseChangesRepo::new(ctx.pool.clone());
    repo.claim(
        &old,
        &snapshots,
        &auth.effective_user.id,
        &auth.real_user.id,
    )
    .await?;
    let current = repo.get(&id).await?;
    otto_core::supervise::spawn_boxed(service::run_claimed(ctx, old, auth, token));
    Ok(Json(current))
}
async fn cancel(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
    Json(req): Json<Revision>,
) -> ApiResult<Json<DatabaseChange>> {
    let old = service::load_visible(&ctx, &auth, &id).await?;
    expected(&old, req.revision)?;
    let op = if old.status == "running" {
        "change_execute"
    } else {
        service::author(&old, &auth)?;
        "change_submit"
    };
    service::authorize(&ctx, &auth.effective_user, &old.targets, op).await?;
    Ok(Json(
        DatabaseChangesRepo::new(ctx.pool.clone())
            .request_cancel(&old, &auth.effective_user.id, &auth.real_user.id)
            .await?,
    ))
}
async fn reconcile(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
    Json(req): Json<Reconcile>,
) -> ApiResult<Json<DatabaseChange>> {
    let old = service::load_visible(&ctx, &auth, &id).await?;
    expected(&old, req.revision)?;
    service::authorize(&ctx, &auth.effective_user, &old.targets, "change_execute").await?;
    let change = DatabaseChangesRepo::new(ctx.pool.clone())
        .reconcile(
            &old,
            &req.attempt_id,
            &req.outcome,
            &req.note,
            &auth.effective_user.id,
            &auth.real_user.id,
        )
        .await?;
    service::notify_unlocked(&ctx, &change).await;
    Ok(Json(change))
}

#[derive(Serialize)]
struct Executor {
    id: Id,
    display_name: String,
    username: String,
}
async fn executors(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<Executor>>> {
    let change = service::load_visible(&ctx, &auth, &id).await?;
    service::authorize(&ctx, &auth.effective_user, &change.targets, "change_submit").await?;
    let users = UsersRepo::new(ctx.pool.clone()).list().await?;
    let checks = futures_util::future::join_all(users.into_iter().map(|user| {
        let ctx = &ctx;
        let targets = &change.targets;
        async move {
            service::authorize(ctx, &user, targets, "change_execute")
                .await
                .is_ok()
                .then_some(Executor {
                    id: user.id,
                    display_name: user.display_name,
                    username: user.username,
                })
        }
    }))
    .await;
    let out: Vec<Executor> = checks.into_iter().flatten().collect();
    Ok(Json(out))
}

#[derive(Deserialize)]
struct Fixture {
    revision: i64,
    tables: Vec<service::rehearsal::Table>,
}

async fn rehearse(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
    Json(req): Json<Fixture>,
) -> ApiResult<Json<Vec<service::rehearsal::Observation>>> {
    let change = service::load_visible(&ctx, &auth, &id).await?;
    expected(&change, req.revision)?;
    let op = if auth.effective_user.id == change.author_id {
        "change_submit"
    } else {
        "change_approve"
    };
    service::authorize(&ctx, &auth.effective_user, &change.targets, op).await?;
    let report = service::rehearsal::rehearse(&change.script, &req.tables).await?;
    expected(
        &service::load_visible(&ctx, &auth, &id).await?,
        req.revision,
    )?;
    DatabaseChangesRepo::new(ctx.pool.clone())
        .review_event(
            &change,
            "rehearsed",
            serde_json::json!({"observations":report}),
            &auth.effective_user.id,
            &auth.real_user.id,
        )
        .await?;
    Ok(Json(report))
}

async fn review(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(id): Path<Id>,
    Json(req): Json<service::annotations::Review>,
) -> ApiResult<Json<DatabaseChange>> {
    let change = service::load_visible(&ctx, &auth, &id).await?;
    Ok(Json(
        service::annotations::record(&ctx.pool, &ctx.db_explorer, &change, &auth, req).await?,
    ))
}
