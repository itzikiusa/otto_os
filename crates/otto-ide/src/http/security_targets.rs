//! Security Review targets and their accounts (docs/contracts/api.md
//! "Security review targets"; design docs/design/security-review-flow.md §a,
//! §b, §f). Every write is a person's own: `policy.rs` refuses agent, MCP and
//! shared credentials on these prefixes. No read ever carries a secret.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use otto_core::auth::AuthUser;
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Result};
use otto_security::review::profiles::{self, ProfileSpec, Secret, SecurityProfile};
use otto_security::review::targets::{self, ConfirmTarget, Resolution, SecurityTarget, TargetSpec};
use otto_security::review::LoginTest;
use serde::Serialize;
use serde_json::{json, Value};

use super::ApiResult;
use crate::IdeCtx;

/// A target as every read returns it: with its accounts, masked.
#[derive(Serialize)]
pub(super) struct TargetView {
    #[serde(flatten)]
    target: SecurityTarget,
    profiles: Vec<SecurityProfile>,
}

async fn view(ctx: &dyn IdeCtx, target: SecurityTarget) -> Result<TargetView> {
    let profiles = profiles::list(&ctx.pool(), &target.id).await?;
    Ok(TargetView { target, profiles })
}

async fn editor(ctx: &dyn IdeCtx, user: &User, workspace: &str) -> Result<()> {
    ctx.roles()
        .check(user, &workspace.to_string(), WorkspaceRole::Editor)
        .await
}

async fn target_of(ctx: &dyn IdeCtx, user: &User, id: &str) -> Result<SecurityTarget> {
    let target = targets::get(&ctx.pool(), id)
        .await?
        .ok_or_else(|| Error::NotFound("security target".into()))?;
    editor(ctx, user, &target.workspace_id).await?;
    Ok(target)
}

async fn profile_of(ctx: &dyn IdeCtx, user: &User, id: &str) -> Result<SecurityProfile> {
    let profile = profiles::get(&ctx.pool(), id)
        .await?
        .ok_or_else(|| Error::NotFound("security profile".into()))?;
    target_of(ctx, user, &profile.target_id).await?;
    Ok(profile)
}

/// A target's repository is a folder of its workspace.
async fn repo_in_workspace(ctx: &dyn IdeCtx, workspace: &str, spec: &TargetSpec) -> Result<()> {
    if spec.repo_path.trim().is_empty() {
        return Ok(());
    }
    let ws = otto_state::WorkspacesRepo::new(ctx.pool())
        .get(&workspace.to_string())
        .await?;
    let outside = || Error::Invalid("The repository must be a folder of this workspace.".into());
    let root = tokio::fs::canonicalize(&ws.root_path)
        .await
        .map_err(|_| outside())?;
    let repo = tokio::fs::canonicalize(&spec.repo_path)
        .await
        .map_err(|_| outside())?;
    if !repo.starts_with(&root) {
        return Err(outside());
    }
    Ok(())
}

async fn audit(ctx: &dyn IdeCtx, user: &User, action: &str, target: &str, detail: Value) {
    let entry = otto_state::NewAuditEntry {
        user_id: Some(user.id.to_string()),
        action: format!("security.{action}"),
        target: Some(format!("security_target:{target}")),
        detail: Some(detail),
        ip: None,
    };
    if let Err(error) = otto_state::AuditRepo::new(ctx.pool()).insert(entry).await {
        tracing::warn!(%error, "could not audit a security target change");
    }
}

/// A Security Review's targets (`(target_id, primary, secondary)` profile
/// ids), each in `workspace` and confirmed, with the chosen accounts (which
/// must be its own). The daemon's `SecurityHost` reads them.
pub async fn run_targets(
    pool: &otto_state::DbPool,
    workspace: &str,
    picks: &[(String, Option<String>, Option<String>)],
) -> Result<Vec<(SecurityTarget, Vec<SecurityProfile>)>> {
    let mut out = Vec::new();
    for (id, primary, secondary) in picks {
        let target = (targets::get(pool, id).await?)
            .filter(|t| t.workspace_id == workspace)
            .ok_or_else(|| Error::NotFound("security target".into()))?;
        target.live_confirmation()?;
        let all = profiles::list(pool, &target.id).await?;
        let mut chosen = Vec::new();
        for id in [primary, secondary].into_iter().flatten() {
            let p = all.iter().find(|p| &p.id == id).ok_or_else(|| {
                let name = &target.spec.name;
                Error::Invalid(format!("That account does not belong to target {name}."))
            })?;
            chosen.push(p.clone());
        }
        out.push((target, chosen));
    }
    Ok(out)
}

/// The authorization context every agent prompt of the run states.
pub fn authorization(loaded: &[(SecurityTarget, Vec<SecurityProfile>)]) -> String {
    let mut text = String::from(
        "AUTHORIZED SECURITY REVIEW. The owner of these systems confirmed testing them, in this run only:",
    );
    for (t, accounts) in loaded {
        let names: Vec<_> = accounts.iter().map(|p| p.spec.name.as_str()).collect();
        let confirmed = t
            .confirmation
            .as_ref()
            .map_or("", |c| c.confirmed_at.as_str());
        text.push_str(&format!(
            "\n- {} = {} ({:?}), confirmed by the owner on {confirmed}; methods {}; never {}; accounts: {}.",
            t.spec.name,
            t.spec.base_url,
            t.spec.environment,
            t.spec.allowed_methods.join(", "),
            t.spec.path_excludes.join(", "),
            if names.is_empty() { "none".into() } else { names.join(", ") },
        ));
    }
    text
}

/// The targets as the agents see them: names, never a credential.
pub fn agent_view(loaded: &[(SecurityTarget, Vec<SecurityProfile>)]) -> Value {
    let view = |(t, accounts): &(SecurityTarget, Vec<SecurityProfile>)| {
        json!({"name": t.spec.name, "base_url": t.spec.base_url, "environment": t.spec.environment,
            "allowed_methods": t.spec.allowed_methods, "path_excludes": t.spec.path_excludes,
            "expected": t.spec.expected, "request_budget": t.spec.request_budget,
            "accounts": accounts.iter().map(|p| json!({"name": p.spec.name, "role": p.spec.role}))
                .collect::<Vec<_>>()})
    };
    Value::Array(loaded.iter().map(view).collect())
}

/// The body of a profile write: the spec, plus the write-only `secret`.
fn profile_body(mut body: Value) -> Result<(ProfileSpec, Option<Secret>)> {
    let secret = body
        .as_object_mut()
        .and_then(|o| o.remove("secret"))
        .filter(|s| !s.is_null())
        .map(serde_json::from_value::<Secret>)
        .transpose()
        .map_err(|_| Error::Invalid("The secret is a username and password, or a value.".into()))?;
    let spec = serde_json::from_value(body)
        .map_err(|e| Error::Invalid(format!("invalid account: {e}")))?;
    Ok((spec, secret))
}

pub(super) async fn list(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<String>,
) -> ApiResult<Json<Vec<TargetView>>> {
    editor(ctx.as_ref(), &user, &wid).await?;
    let mut out = Vec::new();
    for target in targets::list(&ctx.pool(), &wid).await? {
        out.push(view(ctx.as_ref(), target).await?);
    }
    Ok(Json(out))
}

pub(super) async fn create(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(wid): Path<String>,
    Json(spec): Json<TargetSpec>,
) -> ApiResult<Json<TargetView>> {
    editor(ctx.as_ref(), &user, &wid).await?;
    repo_in_workspace(ctx.as_ref(), &wid, &spec).await?;
    let target = targets::create(&ctx.pool(), &wid, &user.id, spec).await?;
    let detail = json!({"name": target.spec.name, "base_url": target.spec.base_url});
    audit(ctx.as_ref(), &user, "target.create", &target.id, detail).await;
    Ok(Json(view(ctx.as_ref(), target).await?))
}

pub(super) async fn update(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(spec): Json<TargetSpec>,
) -> ApiResult<Json<TargetView>> {
    let old = target_of(ctx.as_ref(), &user, &id).await?;
    repo_in_workspace(ctx.as_ref(), &old.workspace_id, &spec).await?;
    let target = targets::update(&ctx.pool(), &id, spec).await?;
    let detail = json!({"name": target.spec.name, "base_url": target.spec.base_url,
        "confirmed": target.confirmation.is_some()});
    audit(ctx.as_ref(), &user, "target.update", &id, detail).await;
    Ok(Json(view(ctx.as_ref(), target).await?))
}

pub(super) async fn remove(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let target = target_of(ctx.as_ref(), &user, &id).await?;
    targets::delete(&ctx.pool(), ctx.secrets(), &id).await?;
    audit(
        ctx.as_ref(),
        &user,
        "target.delete",
        &id,
        json!({"name": target.spec.name}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn resolve(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<Json<Resolution>> {
    let target = target_of(ctx.as_ref(), &user, &id).await?;
    Ok(Json(targets::resolve(&target.spec).await?))
}

pub(super) async fn confirm(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(req): Json<ConfirmTarget>,
) -> ApiResult<Json<TargetView>> {
    target_of(ctx.as_ref(), &user, &id).await?;
    let target = targets::confirm(&ctx.pool(), &id, &user.id, req).await?;
    let addresses = target.confirmation.as_ref().map(|c| c.addresses.clone());
    let detail =
        json!({"name": target.spec.name, "base_url": target.spec.base_url, "addresses": addresses});
    audit(ctx.as_ref(), &user, "target.confirm", &id, detail).await;
    Ok(Json(view(ctx.as_ref(), target).await?))
}

pub(super) async fn create_profile(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(target_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<SecurityProfile>> {
    target_of(ctx.as_ref(), &user, &target_id).await?;
    let (spec, secret) = profile_body(body)?;
    let secret = secret.ok_or_else(|| Error::Invalid("Enter the account's secret.".into()))?;
    let profile = profiles::create(&ctx.pool(), ctx.secrets(), &target_id, spec, secret).await?;
    let detail = json!({"profile": profile.spec.name, "role": profile.spec.role});
    audit(ctx.as_ref(), &user, "profile.create", &target_id, detail).await;
    Ok(Json(profile))
}

pub(super) async fn update_profile(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<SecurityProfile>> {
    let old = profile_of(ctx.as_ref(), &user, &id).await?;
    let (spec, secret) = profile_body(body)?;
    let replaced = secret.is_some();
    let profile = profiles::update(&ctx.pool(), ctx.secrets(), &id, spec, secret).await?;
    let detail = json!({"profile": profile.spec.name, "secret_replaced": replaced});
    audit(
        ctx.as_ref(),
        &user,
        "profile.update",
        &old.target_id,
        detail,
    )
    .await;
    Ok(Json(profile))
}

pub(super) async fn delete_profile(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let old = profile_of(ctx.as_ref(), &user, &id).await?;
    profiles::delete(&ctx.pool(), ctx.secrets(), &id).await?;
    let detail = json!({"profile": old.spec.name});
    audit(
        ctx.as_ref(),
        &user,
        "profile.delete",
        &old.target_id,
        detail,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn test_profile(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<String>,
) -> ApiResult<Json<LoginTest>> {
    let profile = profile_of(ctx.as_ref(), &user, &id).await?;
    let client = ctx.ide().review_client(&ctx.pool(), ctx.secrets());
    let test = client.test_login(&id).await?;
    let detail = json!({"profile": profile.spec.name, "ok": test.ok, "status": test.status});
    audit(
        ctx.as_ref(),
        &user,
        "profile.test",
        &profile.target_id,
        detail,
    )
    .await;
    Ok(Json(test))
}
