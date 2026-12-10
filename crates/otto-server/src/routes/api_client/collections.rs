//! API-client collection routes (split out of `routes/api_client.rs`).

use super::*;

/// `GET /workspaces/{wid}/api-client/collections`
pub async fn list_collections(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<ApiCollection>>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Viewer).await?;
    let repo = scoped(&ctx, &user, WorkspaceRole::Viewer).await?;
    Ok(Json(repo.list_collections(&wid).await?))
}

/// Tell the workspace's open API clients a saved object changed (perf N4) —
/// a person's edit, an agent's `api_upsert_request` (it goes through these
/// same routes) or an import. Ids only; the UI drops its 60 s list cache.
pub(crate) fn notify_changed(
    ctx: &ServerCtx,
    wid: &Id,
    kind: &str,
    id: Option<&Id>,
    deleted: bool,
) {
    let _ = ctx.events.send(Event::ApiClientChanged {
        workspace_id: wid.clone(),
        kind: kind.to_string(),
        id: id.cloned(),
        deleted,
    });
}

/// `POST /workspaces/{wid}/api-client/collections`
pub async fn create_collection(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<UpsertApiCollectionReq>,
) -> ApiResult<Json<ApiCollection>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    if req.name.trim().is_empty() {
        return Err(Error::Invalid("collection name must not be empty".into()).into());
    }
    let home = collection_home(&ctx, &user, req.parent_id.as_deref(), &wid).await?;
    let position = scoped(&ctx, &user, WorkspaceRole::Viewer)
        .await?
        .count_collections(&wid)
        .await?;
    let col = repo(&ctx)
        .create_collection(NewApiCollection {
            workspace_id: home,
            name: req.name.trim().to_string(),
            parent_id: req.parent_id,
            position,
        })
        .await?;
    notify_changed(&ctx, &col.workspace_id, "collection", Some(&col.id), false);
    Ok(Json(col))
}

/// `PATCH /workspaces/{wid}/api-client/collections/{id}`
pub async fn update_collection(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<UpsertApiCollectionReq>,
) -> ApiResult<Json<ApiCollection>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let repo = repo(&ctx);
    let existing = repo.get_collection(&id).await?;
    require_ws_role(&ctx, &user, &existing.workspace_id, WorkspaceRole::Editor).await?;
    // Only a CHANGED parent is validated, so a legacy row can still be renamed.
    let mut home = existing.workspace_id.clone();
    if req.parent_id != existing.parent_id {
        home = collection_home(&ctx, &user, req.parent_id.as_deref(), &home).await?;
        if let Some(parent) = req.parent_id.as_deref() {
            if repo.collection_parent_would_cycle(&id, parent).await? {
                return Err(ApiError(Error::Invalid(
                    "a collection can't be moved under itself or one of its sub-collections".into(),
                )));
            }
        }
    }
    let mut col = repo
        .update_collection(&id, Some(req.name.trim()), Some(req.parent_id.as_deref()))
        .await?;
    if home != existing.workspace_id {
        repo.rehome_collection(&id, &home).await?;
        col.workspace_id = home;
    }
    notify_changed(&ctx, &col.workspace_id, "collection", Some(&id), false);
    Ok(Json(col))
}

/// `DELETE /workspaces/{wid}/api-client/collections/{id}`
pub async fn delete_collection(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let repo = repo(&ctx);
    let ws = repo.get_collection(&id).await?.workspace_id;
    require_ws_role(&ctx, &user, &ws, WorkspaceRole::Editor).await?;
    repo.delete_collection(&id).await?;
    notify_changed(&ctx, &ws, "collection", Some(&id), true);
    Ok(StatusCode::NO_CONTENT)
}

/// The workspace a row filed under `collection_id` lives in: that
/// collection's (the caller needs Editor there), else `fallback`. A row and
/// its collection always share a workspace (data-integrity-2-05): an older
/// build shows each workspace only its own tree, and a workspace's delete
/// cascades through it. Agents reach these routes through
/// `otto_api_upsert_request`, so the id may be anything: a missing one is a 400.
pub(crate) async fn collection_home(
    ctx: &ServerCtx,
    user: &User,
    collection_id: Option<&str>,
    fallback: &Id,
) -> Result<Id, ApiError> {
    let Some(cid) = collection_id else {
        return Ok(fallback.clone());
    };
    let Some(ws) = repo(ctx).collection_workspace(cid).await? else {
        return Err(ApiError(Error::Invalid(format!(
            "collection {cid} does not exist"
        ))));
    };
    require_ws_role(ctx, user, &ws, WorkspaceRole::Editor).await?;
    Ok(ws)
}
