//! MCP Control Plane extras owned by the control-plane UI: per-token rotation
//! and the per-workspace session-attach switch. Kept out of `mcp_outward.rs` on
//! purpose.

use axum::extract::{Path, State};
use axum::Json;
use otto_core::domain::{Capability, Feature, User, WorkspaceRole};
use otto_core::{Error, Id};
use otto_rbac::AuthRepo;
use otto_state::{GrantsRepo, NewAuditEntry, SettingsRepo, WorkspacesRepo};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::auth::{require_ws_role, CurrentAuthContext, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::state::ServerCtx;

async fn require_mcp_admin(ctx: &ServerCtx, user: &User) -> ApiResult<()> {
    if user.is_root {
        return Ok(());
    }
    let cap = GrantsRepo::new(ctx.pool.clone())
        .capability_of(user, Feature::Mcp)
        .await?;
    if cap >= Capability::Admin {
        Ok(())
    } else {
        Err(Error::Forbidden("requires mcp:admin".into()).into())
    }
}

/// CP24b searches the same global switches as the settings page, including
/// the disabled ones. Only a human can see this preview. Never supply this
/// catalog to an agent or use it as an authorization check.
pub async fn find_tools(
    CurrentAuthContext(auth): CurrentAuthContext,
    Json(req): Json<otto_mcp::code_mode::FindTools>,
) -> ApiResult<Json<Value>> {
    crate::auth::require_human(&auth)?;
    let page = req
        .search(&crate::mcp_outward::rest::REST)
        .await
        .map_err(Error::Invalid)?;
    Ok(Json(page))
}

/// `POST /api/v1/mcp/tokens/{id}/rotate` — replace one MCP token, preserving
/// its owner, label, and scope while leaving every other token untouched.
///
/// Owner-bound: the new plaintext token authenticates AS the row's owner, so
/// only that owner or root may rotate it — the same rule as minting one for
/// another user (`create_mcp_token`). Otherwise a non-root `mcp:admin` could
/// rotate root's token and walk away with a working root credential. Revoking
/// (`DELETE /mcp/tokens/{id}`) stays open to `mcp:admin`: it only removes access.
pub async fn rotate_mcp_token(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_mcp_admin(&ctx, &user).await?;
    let repo = AuthRepo::with_cache(ctx.pool.clone(), ctx.auth_cache.clone());
    let Some(owner) = repo.mcp_token_owner(&id).await.map_err(ApiError)? else {
        return Err(Error::NotFound("mcp token not found".into()).into());
    };
    if owner != user.id && !user.is_root {
        return Err(Error::Forbidden(
            "only root may rotate an MCP token owned by another user".into(),
        )
        .into());
    }
    let Some((token, info)) = repo.rotate_mcp_token(&id).await.map_err(ApiError)? else {
        return Err(Error::NotFound("mcp token not found".into()).into());
    };
    ctx.audit(NewAuditEntry {
        user_id: Some(user.id.clone()),
        action: "mcp.token.rotate".into(),
        target: Some(id.clone()),
        detail: Some(json!({ "new_id": info.id })),
        ip: None,
    })
    .await;
    Ok(Json(
        json!({ "token": token, "info": info, "revoked_id": id }),
    ))
}

/// `GET /api/v1/workspaces/{wid}/mcp/session-attach` — report whether newly
/// spawned sessions in this workspace receive Otto's built-in MCP server.
pub async fn get_session_attach(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Path(wid): Path<Id>,
) -> ApiResult<Json<Value>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Viewer).await?;
    session_attach_status(&SettingsRepo::new(ctx.pool.clone()), &wid).await
}

async fn session_attach_status(settings: &SettingsRepo, wid: &str) -> ApiResult<Json<Value>> {
    let value = settings.get(otto_state::OTTO_MCP_ENABLED_KEY).await?;
    let (mode, local) = otto_sessions::mcp::session_code_mode(settings, wid).await?;
    Ok(Json(json!({
        "workspace_id": wid,
        "attached": otto_state::otto_mcp_enabled_for(value.as_ref(), wid),
        "code_mode": mode,
        "code_mode_override": local,
    })))
}

#[derive(Deserialize)]
pub struct SessionAttachReq {
    pub enabled: Option<bool>,
    pub code_mode: Option<bool>,
    #[serde(default)]
    pub inherit_code_mode: bool,
}

/// `PATCH /api/v1/workspaces/{wid}/mcp/session-attach` — persist a workspace
/// override in map form without changing any other workspace's effective value.
pub async fn set_session_attach(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Path(wid): Path<Id>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Json(req): Json<SessionAttachReq>,
) -> ApiResult<Json<Value>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    require_mcp_admin(&ctx, &user).await?;

    let settings = SettingsRepo::new(ctx.pool.clone());
    let mut changes = Map::new();
    if req.code_mode.is_some() || req.inherit_code_mode {
        crate::auth::require_human(&auth)?;
        if req.code_mode.is_some() && req.inherit_code_mode {
            return Err(Error::Invalid("Choose a mode or inherit the default".into()).into());
        }
        // A JSON null clears the override. Commit it together with any
        // attachment change, without rewriting attachment on mode-only saves.
        changes.insert(
            otto_sessions::mcp::code_mode_key(&wid),
            json!(req.code_mode),
        );
    }
    if let Some(enabled) = req.enabled {
        let current = settings.get(otto_state::OTTO_MCP_ENABLED_KEY).await?;
        let all_ids: Vec<String> = WorkspacesRepo::new(ctx.pool.clone())
            .list_all()
            .await?
            .into_iter()
            .map(|workspace| workspace.id)
            .collect();
        let next = next_otto_mcp_enabled(current.as_ref(), &wid, enabled, &all_ids);
        changes.insert(otto_state::OTTO_MCP_ENABLED_KEY.into(), next);
    }
    if changes.is_empty() {
        return Err(Error::Invalid("Missing attachment or mode change".into()).into());
    }
    settings.put_many(&changes).await?;
    let status = session_attach_status(&settings, &wid).await?;
    if req.code_mode.is_some() || req.inherit_code_mode {
        let msg = format!("Changed Code Mode setting for workspace '{wid}'");
        ctx.mcp
            .config_revisions()
            .record_config_change("code_mode_default", msg.clone());
        let _ = ctx.mcp.mark_external_clients_needing_update(&msg).await;
    }
    if req.enabled.is_some() {
        let msg = format!("Changed MCP session attach setting for workspace '{wid}'");
        ctx.mcp
            .config_revisions()
            .record_config_change("session_attach", msg.clone());
        let _ = ctx.mcp.mark_external_clients_needing_update(&msg).await;
    }
    ctx.audit(NewAuditEntry {
        user_id: Some(user.id.clone()),
        action: "mcp.session_attach.toggle".into(),
        target: Some(wid),
        detail: Some(json!({
            "enabled": status["attached"],
            "code_mode": status["code_mode"],
            "code_mode_override": status["code_mode_override"],
        })),
        ip: None,
    })
    .await;
    Ok(status)
}

/// Convert the session-attach setting to its per-workspace map form while
/// preserving every known workspace's effective value.
pub fn next_otto_mcp_enabled(
    current: Option<&Value>,
    wid: &str,
    enabled: bool,
    all_ws_ids: &[String],
) -> Value {
    let mut next = match current {
        Some(Value::Bool(false)) => all_ws_ids
            .iter()
            .map(|id| (id.clone(), Value::Bool(false)))
            .collect::<Map<String, Value>>(),
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    next.insert(wid.to_owned(), Value::Bool(enabled));
    Value::Object(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_setting_from_absent_is_a_single_override() {
        assert_eq!(
            next_otto_mcp_enabled(None, "a", false, &["a".into(), "b".into()]),
            json!({ "a": false })
        );
    }

    #[test]
    fn next_setting_from_true_is_a_single_override() {
        assert_eq!(
            next_otto_mcp_enabled(Some(&json!(true)), "a", false, &["a".into(), "b".into()],),
            json!({ "a": false })
        );
    }

    #[test]
    fn next_setting_from_false_preserves_known_workspaces_as_false() {
        assert_eq!(
            next_otto_mcp_enabled(Some(&json!(false)), "a", true, &["a".into(), "b".into()],),
            json!({ "a": true, "b": false })
        );
    }

    #[test]
    fn next_setting_from_object_preserves_other_overrides() {
        assert_eq!(
            next_otto_mcp_enabled(
                Some(&json!({ "a": false, "b": false })),
                "a",
                true,
                &["a".into(), "b".into()],
            ),
            json!({ "a": true, "b": false })
        );
    }
}
