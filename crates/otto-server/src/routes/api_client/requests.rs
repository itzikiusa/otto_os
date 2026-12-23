//! API-client saved-request routes (split out of `routes/api_client.rs`).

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
) -> ApiResult<Json<ApiRequest>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Viewer).await?;
    let req = repo(&ctx).get_request(&id).await?;
    require_ws_role(&ctx, &user, &req.workspace_id, WorkspaceRole::Viewer).await?;
    Ok(Json(if shape.shape.as_deref() == Some("agent") {
        shape_request_agent(req)
    } else {
        req
    }))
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
    let mut extras = validate_extras(req.extras.clone())?;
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
    let own_ref = api_secrets::request_ref(&id);
    let (auth_row, blob) = api_secrets::split_auth_secrets_for_save(
        &normalize_json_object(req.auth.clone()),
        &own_ref,
        &BTreeMap::new(),
        &req.url,
        author.is_none(),
    )
    .map_err(|m| ApiError(Error::Invalid(m)))?;
    // A brand-new id has no Keychain item: an empty blob would only issue a
    // synchronous Keychain delete per created request (3k on an import).
    if !blob.is_empty() {
        api_secrets::store_blob_async(&ctx.secrets, &own_ref, &blob).await?;
    }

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
    let incoming_extras = validate_extras(req.extras.clone())?;
    let mut extras = if req.extras.is_none() {
        existing.extras.clone()
    } else {
        incoming_extras
    };
    let author = agent_author(&headers, &auth);
    if let Some(session_id) = &author {
        extras = Some(stamp_agent(extras, session_id.as_deref()));
    }

    // Lazy secret migration: plaintext secret members move to the Keychain;
    // markers sent back unchanged keep their stored values. A person's save
    // binds them to the saved url; an agent's keeps the recorded one.
    let own_ref = api_secrets::request_ref(&id);
    let is_none_auth = |v: &Value| {
        v.as_object().is_none_or(|m| {
            m.is_empty() || (m.len() == 1 && m.get("type").and_then(Value::as_str) == Some("none"))
        })
    };
    let mut rollback_blob = None;
    let auth_row = match merged_auth_for_update(&req.auth) {
        None => existing.auth.clone(),
        Some(incoming) => {
            let normalized = normalize_json_object(incoming);
            if is_none_auth(&normalized) && is_none_auth(&existing.auth) {
                normalized
            } else {
                let previous_blob =
                    api_secrets::load_blob_checked_async(&ctx.secrets, &own_ref).await?;
                let (auth_row, blob) = api_secrets::split_auth_secrets_for_save(
                    &normalized,
                    &own_ref,
                    &previous_blob,
                    &req.url,
                    author.is_none(),
                )
                .map_err(|m| ApiError(Error::Invalid(m)))?;
                if blob != previous_blob {
                    api_secrets::store_blob_async(&ctx.secrets, &own_ref, &blob).await?;
                    rollback_blob = Some(previous_blob);
                }
                auth_row
            }
        }
    };

    req.auth = auth_row.clone();
    let mut new = req_to_new(&home, req, existing.position, extras);
    new.auth = auth_row;
    let updated = match repo.update_request_from(&id, new, expected).await {
        Ok(updated) => updated,
        Err(error) => {
            if let Some(prev) = rollback_blob {
                api_secrets::store_blob_async(&ctx.secrets, &own_ref, &prev).await?;
            }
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

/// Enforce the `extras` contract: JSON object, ≤ 256 KiB serialized. The UI
/// owns the inner shape (like `auth`).
pub(super) fn validate_extras(extras: Option<Value>) -> Result<Option<Value>, ApiError> {
    match extras {
        None | Some(Value::Null) => Ok(None),
        Some(v) if !v.is_object() => Err(ApiError(Error::Invalid(
            "extras must be a JSON object".into(),
        ))),
        Some(v) => {
            if v.to_string().len() > EXTRAS_MAX_BYTES {
                return Err(ApiError(Error::Invalid(format!(
                    "extras exceeds the {} KiB cap",
                    EXTRAS_MAX_BYTES / 1024
                ))));
            }
            Ok(Some(v))
        }
    }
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
