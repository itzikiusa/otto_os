//! API-client saved-request routes (split out of `routes/api_client.rs`).

use otto_apiclient::request_auth::{check_links, stamp_agent, validate_extras, AuthSave};
use otto_apiclient::saved_parts::{self, with_presets};

use super::*;

#[derive(Debug, Deserialize)]
pub struct RequestsFilter {
    pub collection_id: Option<Id>,
}

#[derive(Debug, Deserialize)]
pub struct RequestShape {
    pub shape: Option<String>,
}

/// `GET /workspaces/{wid}/api-client/requests` (?collection_id)
pub async fn list_requests(
    Path(wid): Path<Id>,
    Query(filter): Query<RequestsFilter>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<ApiRequest>>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Viewer).await?;
    Ok(Json(
        scoped(&ctx, &user, WorkspaceRole::Viewer)
            .await?
            .list_requests(&wid, filter.collection_id.as_ref())
            .await?,
    ))
}

/// `GET /workspaces/{wid}/api-client/requests/summaries` (?collection_id) —
/// the scalar projection of `/requests` ([`ApiOverviewRequest`] rows: no
/// body, headers, auth values, scripts or docs).
pub async fn list_request_summaries(
    Path(wid): Path<Id>,
    Query(filter): Query<RequestsFilter>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<ApiOverviewRequest>>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Viewer).await?;
    Ok(Json(
        scoped(&ctx, &user, WorkspaceRole::Viewer)
            .await?
            .list_request_summaries(&wid, filter.collection_id.as_ref())
            .await?,
    ))
}

/// `GET /workspaces/{wid}/api-client/requests/{id}`
pub async fn get_request(
    Path((wid, id)): Path<(Id, Id)>,
    Query(shape): Query<RequestShape>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Value>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Viewer).await?;
    let req = repo(&ctx).get_request(&id).await?;
    require_ws_role(&ctx, &user, &req.workspace_id, WorkspaceRole::Viewer).await?;
    if shape.shape.as_deref() != Some("agent") {
        return Ok(Json(json!(req)));
    }
    let visible = scoped(&ctx, &user, WorkspaceRole::Viewer).await?;
    let presets = saved_parts::named(&visible, &wid, req.extras.as_ref()).await;
    let mut out = json!(shape_request_agent(req));
    out["presets"] = presets;
    Ok(Json(out))
}

/// Apply the bounded, credential-masked request shape used by agents.
/// `ApiRequest` has no `truncated` flag, so a capped body says so in-band —
/// otherwise the model reads a silently clipped payload as the whole thing.
pub(crate) fn shape_request_agent(mut request: ApiRequest) -> ApiRequest {
    request.auth = api_secrets::redact_auth(&request.auth);
    request.headers = api_secrets::mask_kv_rows(&request.headers);
    request.query = api_secrets::mask_kv_rows(&request.query);
    if request.body.len() > AGENT_BODY_MAX {
        truncate_string(&mut request.body, AGENT_BODY_MAX);
        request.body.push_str(AGENT_BODY_TRUNCATED);
    }
    request
}

/// `POST /workspaces/{wid}/api-client/requests`
pub async fn create_request(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    CurrentAuthContext(auth): CurrentAuthContext,
    headers: HeaderMap,
    Json(mut req): Json<UpsertApiRequestReq>,
) -> ApiResult<Json<ApiRequest>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    if req.name.trim().is_empty() {
        return Err(Error::Invalid("request name must not be empty".into()).into());
    }
    req.k8s_route = saved_route(req.k8s_route.take(), req.ssh_connection_id.as_ref())?;
    let editable = scoped(&ctx, &user, WorkspaceRole::Editor).await?;
    let mut extras = validate_extras(req.extras.take())?;
    if let Some(names) = req.presets.take() {
        extras = with_presets(&editable, &wid, extras, &names).await?;
    }
    let links = check_links(&editable, &wid, extras.as_ref(), None).await?;
    // Authorship by CREDENTIAL (header or token), not by header alone.
    let author = agent_author(&headers, &auth);
    if let Some(session_id) = &author {
        extras = Some(stamp_agent(extras, session_id.as_deref()));
    }
    let home = collection_home(&ctx, &user, req.collection_id.as_deref(), &wid).await?;
    let position = scoped(&ctx, &user, WorkspaceRole::Viewer)
        .await?
        .count_requests(&wid, req.collection_id.as_ref())
        .await?;

    // Pre-generate the id so secret members can move to the Keychain BEFORE the
    // row exists (lazy migration on save; plaintext never touches SQLite).
    let id = otto_core::new_id();
    let login = AuthSave {
        repo: &editable,
        secrets: &ctx.secrets,
        wid: &wid,
        id: &id,
        existing: None,
        url: &req.url,
        links: &links,
        agent: author.is_some(),
    };
    let auth_row = login.store(merged_auth_for_update(&req.auth)).await?.row;

    let mut new = req_to_new(&home, req, position, extras);
    new.id = Some(id);
    new.auth = auth_row;
    let created = repo(&ctx).create_request(new).await?;
    notify_changed(
        &ctx,
        &created.workspace_id,
        "request",
        Some(&created.id),
        false,
    );
    Ok(Json(created))
}

/// `PATCH /workspaces/{wid}/api-client/requests/{id}`
pub async fn update_request(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    CurrentAuthContext(auth): CurrentAuthContext,
    headers: HeaderMap,
    Json(mut req): Json<UpsertApiRequestReq>,
) -> ApiResult<Json<ApiRequest>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let _credential_guard = api_secrets::request_guard(&id).await;
    let repo = repo(&ctx);
    let existing = repo.get_request(&id).await?;
    require_ws_role(&ctx, &user, &existing.workspace_id, WorkspaceRole::Editor).await?;
    // An edit of an older version stops here, before a Keychain write; the
    // UPDATE checks once more, against a writer that doesn't take the guard.
    let expected = req.expected_updated_at;
    if expected.is_some_and(|v| v != existing.updated_at) {
        return Err(otto_state::stale_request().into());
    }
    // Only a CHANGED collection is validated, so an unrelated edit of a
    // legacy row still saves; filed into another workspace's collection,
    // the request moves to that workspace with it.
    let home = if req.collection_id != existing.collection_id {
        let to = existing.workspace_id.clone();
        collection_home(&ctx, &user, req.collection_id.as_deref(), &to).await?
    } else {
        existing.workspace_id.clone()
    };
    req.k8s_route = saved_route(req.k8s_route.take(), req.ssh_connection_id.as_ref())?;
    let editable = scoped(&ctx, &user, WorkspaceRole::Editor).await?;
    let author = agent_author(&headers, &auth);
    let mut extras = match req.extras.take() {
        None => existing.extras.clone(),
        incoming => validate_extras(incoming)?,
    };
    if author.is_some() {
        saved_parts::keep_links(&mut extras, existing.extras.as_ref());
    }
    if let Some(names) = req.presets.take() {
        extras = with_presets(&editable, &wid, extras, &names).await?;
    }
    let links = check_links(&editable, &wid, extras.as_ref(), existing.extras.as_ref()).await?;
    if let Some(session_id) = &author {
        extras = Some(stamp_agent(extras, session_id.as_deref()));
    }

    // Lazy secret migration: plaintext secret members move to the Keychain;
    // markers sent back unchanged keep their stored values. A person's save
    // binds them to the saved url; an agent's keeps the recorded one.
    let login = AuthSave {
        repo: &editable,
        secrets: &ctx.secrets,
        wid: &wid,
        id: &id,
        existing: Some(&existing),
        url: &req.url,
        links: &links,
        agent: author.is_some(),
    };
    let stored = login.store(merged_auth_for_update(&req.auth)).await?;
    let mut new = req_to_new(&home, req, existing.position, extras);
    new.auth = stored.row.clone();
    let updated = match repo.update_request_from(&id, new, expected).await {
        Ok(updated) => updated,
        Err(error) => {
            stored.undo(&ctx.secrets, &id).await?;
            return Err(error.into());
        }
    };
    notify_changed(&ctx, &updated.workspace_id, "request", Some(&id), false);
    Ok(Json(updated))
}

/// `None` means an absent/null PATCH auth keeps the stored row and Keychain blob.
pub(crate) fn merged_auth_for_update(incoming: &Value) -> Option<Value> {
    (!incoming.is_null()).then(|| incoming.clone())
}

/// `DELETE /workspaces/{wid}/api-client/requests/{id}`
pub async fn delete_request(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let _credential_guard = api_secrets::request_guard(&id).await;
    let repo = repo(&ctx);
    let ws = repo.get_request(&id).await?.workspace_id;
    require_ws_role(&ctx, &user, &ws, WorkspaceRole::Editor).await?;
    repo.delete_request(&id).await?;
    // Best-effort: drop the request's Keychain blob with it.
    let _ = otto_core::secrets::delete_async(&ctx.secrets, &api_secrets::request_ref(&id)).await;
    notify_changed(&ctx, &ws, "request", Some(&id), true);
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn req_to_new(
    wid: &Id,
    req: UpsertApiRequestReq,
    position: i64,
    extras: Option<Value>,
) -> NewApiRequest {
    NewApiRequest {
        id: None,
        workspace_id: wid.clone(),
        collection_id: req.collection_id,
        name: req.name.trim().to_string(),
        method: req.method.to_uppercase(),
        url: req.url,
        headers: normalize_json_array(req.headers),
        query: normalize_json_array(req.query),
        body_mode: req.body_mode,
        body: req.body,
        auth: normalize_json_object(req.auth),
        ssh_connection_id: req.ssh_connection_id,
        k8s_route: req.k8s_route,
        extras,
        position,
    }
}
