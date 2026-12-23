//! API-client environment routes (split out of `routes/api_client.rs`).

use super::*;

/// `GET /workspaces/{wid}/api-client/environments`
pub async fn list_environments(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<ApiEnvironment>>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Viewer).await?;
    let repo = scoped(&ctx, &user, WorkspaceRole::Viewer).await?;
    Ok(Json(repo.list_environments(&wid).await?))
}

/// `POST /workspaces/{wid}/api-client/environments`
pub async fn create_environment(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<UpsertApiEnvironmentReq>,
) -> ApiResult<Json<ApiEnvironment>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    if req.name.trim().is_empty() {
        return Err(Error::Invalid("environment name must not be empty".into()).into());
    }
    // The row never holds a value for a key marked secret; those arrive only
    // via the write-only `secret_values` and go straight to the Keychain.
    let secret_keys = req.secret_keys.clone().unwrap_or_default();
    let variables =
        api_secrets::strip_secret_variables(&normalize_json_object(req.variables), &secret_keys);
    let env = repo(&ctx)
        .create_environment(NewApiEnvironment {
            workspace_id: wid,
            name: req.name.trim().to_string(),
            variables,
            secret_keys: secret_keys.clone(),
            k8s_route: saved_route(req.k8s_route.flatten(), None)?,
        })
        .await?;
    let blob: BTreeMap<String, String> = req
        .secret_values
        .into_iter()
        .filter(|(k, _)| secret_keys.contains(k))
        .collect();
    api_secrets::store_blob_async(&ctx.secrets, &api_secrets::env_ref(&env.id), &blob).await?;
    notify_changed(&ctx, &env.workspace_id, "environment", Some(&env.id), false);
    Ok(Json(env))
}

/// `PATCH /workspaces/{wid}/api-client/environments/{id}`
pub async fn update_environment(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<UpsertApiEnvironmentReq>,
) -> ApiResult<Json<ApiEnvironment>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let repo = repo(&ctx);
    let existing = repo.get_environment(&id).await?;
    require_ws_role(&ctx, &user, &existing.workspace_id, WorkspaceRole::Editor).await?;
    // Omitted `secret_keys` keeps the stored set (a PATCH that leaves it out
    // must not silently delete every Keychain secret).
    let secret_keys: Vec<String> = req
        .secret_keys
        .clone()
        .unwrap_or_else(|| existing.secret_keys.clone());
    let vars =
        api_secrets::strip_secret_variables(&normalize_json_object(req.variables), &secret_keys);
    let sref = api_secrets::env_ref(&id);
    let mut blob = api_secrets::load_blob_async(&ctx.secrets, &sref).await;
    api_secrets::apply_secret_changes(
        &mut blob,
        &secret_keys,
        &req.secret_renames,
        req.secret_values,
    );
    let route = req.k8s_route.map(|route| saved_route(route, None));
    let route = route.transpose()?;
    api_secrets::store_blob_async(&ctx.secrets, &sref, &blob).await?;
    let mut env = repo
        .update_environment(&id, Some(req.name.trim()), Some(&vars), Some(&secret_keys))
        .await?;
    if let Some(route) = route {
        env = repo.set_environment_route(&id, route.as_ref()).await?;
    }
    notify_changed(&ctx, &env.workspace_id, "environment", Some(&id), false);
    Ok(Json(env))
}

/// `DELETE /workspaces/{wid}/api-client/environments/{id}`
pub async fn delete_environment(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<StatusCode> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    let repo = repo(&ctx);
    let ws = repo.get_environment(&id).await?.workspace_id;
    require_ws_role(&ctx, &user, &ws, WorkspaceRole::Editor).await?;
    repo.delete_environment(&id).await?;
    // Best-effort: drop the environment's Keychain blob with it.
    let _ = otto_core::secrets::delete_async(&ctx.secrets, &api_secrets::env_ref(&id)).await;
    notify_changed(&ctx, &ws, "environment", Some(&id), true);
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /workspaces/{wid}/api-client/environments/{id}/activate`
pub async fn activate_environment(
    Path((wid, id)): Path<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<ApiEnvironment>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    // One active environment across everything the caller edits.
    let repo = scoped(&ctx, &user, WorkspaceRole::Editor).await?;
    let ws = repo.get_environment(&id).await?.workspace_id;
    require_ws_role(&ctx, &user, &ws, WorkspaceRole::Editor).await?;
    let env = repo.set_active(&wid, &id).await?;
    notify_changed(&ctx, &ws, "environment", Some(&id), false);
    Ok(Json(env))
}
