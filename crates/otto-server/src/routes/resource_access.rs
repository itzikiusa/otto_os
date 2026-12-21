//! Per-resource access management. Resource checks supplement feature/workspace
//! membership; group/role administration is restricted to the instance owner.
use otto_core::access::AccessPolicy;
use otto_core::domain::User;
use otto_core::{Error, Id, Result};

#[cfg(test)]
#[path = "../../tests/unit/resource_access.rs"]
mod tests;

use super::access_groups;
use crate::auth::{require_root, CurrentAuthContext};
use crate::error::ApiResult;
use crate::state::ServerCtx;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use otto_core::access::{
    AccessActor, AccessMode, AccessPreview, EffectiveAccess, ResourceKind, ResourceRef,
};
use otto_core::auth::AuthContext;
use otto_rbac::access_review::{
    analysis, compare, decisions, decisions_batch, group_review, management, own_capabilities,
    page_access, validate_delegation,
};

use otto_rbac::resource_access::ResourceAccess;
use otto_state::resource_access::ResourceAccessRepo;
use otto_state::{ConnectionsRepo, DbPool, UsersRepo};
use serde::Deserialize;
use serde_json::{json, Value};

use std::collections::BTreeSet;

pub trait AccessCtx: Clone + Send + Sync + 'static {
    fn access_pool(&self) -> DbPool;
    fn access_db(&self) -> Option<std::sync::Arc<otto_dbviewer::DbViewerService>> {
        None
    }
    fn retire_mcp<'a>(
        &'a self,
        _id: &'a Id,
        _apply: bool,
    ) -> otto_core::auth::BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}
impl AccessCtx for ServerCtx {
    fn access_pool(&self) -> DbPool {
        self.pool.clone()
    }
    fn access_db(&self) -> Option<std::sync::Arc<otto_dbviewer::DbViewerService>> {
        Some(self.db_explorer.clone())
    }
    fn retire_mcp<'a>(
        &'a self,
        id: &'a Id,
        apply: bool,
    ) -> otto_core::auth::BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let server = self.mcp.registry().get(id).await?;
            let sessions = self.manager.list_by_workspace(&server.workspace_id).await?;
            let mut roots =
                BTreeSet::from([self.workspaces.get(&server.workspace_id).await?.root_path]);
            for session in &sessions {
                roots.insert(session.cwd.clone());
                if self.manager.is_live(&session.id) {
                    if !apply {
                        return Err(Error::Conflict("stop active workspace sessions before switching a direct MCP server to governed access".into()));
                    }
                    // A session raced the preview/save. Stop the direct client
                    // before completing activation, then retire its launcher.
                    self.manager.kill_session(&session.id).await?;
                }
            }
            // Launcher-file IO under the per-cwd std mutex: on ONE blocking
            // thread (as the spawn path's reconcile does), never a runtime
            // worker — W historical cwds are ~3W stats + reads (BP-6-03).
            let name = server.name.clone();
            tokio::task::spawn_blocking(move || {
                roots.iter().try_for_each(|root| {
                    otto_sessions::mcp::retire_user_server(root, &name, apply)
                        .map_err(Error::Conflict)
                })
            })
            .await
            .map_err(|e| Error::Internal(format!("retire launchers: {e}")))?
        })
    }
}

pub(super) fn actor(auth: &AuthContext) -> AccessActor {
    AccessActor {
        real_user_id: auth.real_user.id.clone(),
        effective_user_id: (auth.real_user.id != auth.effective_user.id)
            .then(|| auth.effective_user.id.clone()),
    }
}

pub fn api_router<S: AccessCtx>() -> Router<S> {
    Router::new()
        .route("/access/groups/review", get(queue::<S>))
        .route(
            "/access/groups",
            get(access_groups::list_groups::<S>).post(access_groups::create_group::<S>),
        )
        .route(
            "/access/groups/{id}",
            get(team::<S>)
                .put(access_groups::update_group::<S>)
                .delete(access_groups::delete_group::<S>),
        )
        .route(
            "/access/groups/{id}/members",
            get(access_groups::members::<S>),
        )
        .route(
            "/access/groups/{id}/members/{uid}",
            get(membership_preview::<S>)
                .put(access_groups::add_member::<S>)
                .delete(access_groups::remove_member::<S>),
        )
        .route(
            "/access/roles",
            get(access_groups::list_roles::<S>).post(access_groups::create_role::<S>),
        )
        .route(
            "/access/roles/{id}",
            axum::routing::put(access_groups::update_role::<S>)
                .delete(access_groups::delete_role::<S>),
        )
        .route(
            "/access/{kind}/{id}",
            get(get_policy::<S>).put(put_policy::<S>),
        )
        .route("/access/{kind}/{id}/subjects", get(subjects::<S>))
        .route(
            "/access/{kind}/capabilities/batch",
            post(resources_capabilities::<S>),
        )
        .route("/access/{kind}/{id}/capabilities", get(capabilities::<S>))
        .route(
            "/access/{kind}/{id}/capabilities/batch",
            post(capabilities_batch::<S>),
        )
        .route("/access/{kind}/{id}/effective", get(effective::<S>))
        .route("/access/{kind}/{id}/preview", post(preview::<S>))
}

async fn get_policy<S: AccessCtx>(
    State(ctx): State<S>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path((kind, id)): Path<(ResourceKind, Id)>,
) -> ApiResult<Json<AccessPolicy>> {
    Ok(Json(
        management(&ctx.access_pool(), &auth.effective_user, kind, &id).await?,
    ))
}

#[derive(Deserialize)]
pub struct PolicyInput {
    pub policy: AccessPolicy,
    pub preview_token: Option<String>,
}

async fn put_policy<S: AccessCtx>(
    State(ctx): State<S>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path((kind, id)): Path<(ResourceKind, Id)>,
    Json(req): Json<PolicyInput>,
) -> ApiResult<Json<AccessPolicy>> {
    crate::auth::require_human(&auth)?;
    if auth.real_user.id != auth.effective_user.id {
        return Err(
            Error::Forbidden("exit impersonation to change a resource policy".into()).into(),
        );
    }
    let _mcp_activation = if kind == ResourceKind::McpServer {
        Some(otto_sessions::mcp::activation_gate().write().await)
    } else {
        None
    };
    let pool = ctx.access_pool();
    let old = management(&pool, &auth.effective_user, kind, &id).await?;
    if req.policy.kind != kind
        || req.policy.resource_id != id
        || req.policy.revision != old.revision
    {
        return Err(Error::Conflict("access changed; reload before saving".into()).into());
    }
    otto_core::access::validate_policy(&req.policy)?;
    validate_resource_policy(&req.policy)?;
    let repo = ResourceAccessRepo::new(pool.clone());
    let groups = repo.groups_for_user(&auth.effective_user.id).await?;
    validate_delegation(&auth.effective_user, &groups, &old, &req.policy)?;
    if old.mode != req.policy.mode {
        require_root(&auth.effective_user)?;
    }
    let token = req
        .preview_token
        .as_deref()
        .ok_or_else(|| Error::Conflict("review the current policy before saving".into()))?;
    let preview = build_preview(&ctx, &auth.effective_user, &old, &req.policy, Some(token)).await?;
    if !preview.issues.is_empty() {
        return Err(Error::Invalid(preview.issues.join("; ")).into());
    }
    // Validate profiles even for already-enforced policies: delegation cannot
    // silently swap to a stronger credential through an ordinary rule edit.
    for rule in &req.policy.rules {
        if let Some(profile) = &rule.credential_connection_id {
            if !auth.effective_user.is_root
                && old
                    .rules
                    .iter()
                    .find(|r| r.id == rule.id)
                    .and_then(|r| r.credential_connection_id.as_ref())
                    != Some(profile)
            {
                return Err(
                    Error::Forbidden("only root can assign execution credentials".into()).into(),
                );
            }
            ConnectionsRepo::new(pool.clone()).get(profile).await?;
        }
    }
    if analysis::destination(&pool, &req.policy, auth.effective_user.is_root).await?
        != preview.destination
    {
        return Err(Error::Conflict("destination changed, review again".into()).into());
    }
    if kind == ResourceKind::McpServer
        && old.mode == AccessMode::Legacy
        && req.policy.mode == AccessMode::Enforced
    {
        // Cleanup failure leaves the policy in legacy mode. The exclusive
        // activation guard prevents stale pending launches on every provider.
        ctx.retire_mcp(&id, true).await?;
    }
    let policy = repo
        .put_policy(&req.policy, old.revision, &actor(&auth))
        .await?;
    Ok(Json(policy))
}

#[derive(Default, Deserialize)]
pub struct EffectiveQuery {
    pub user_id: Option<Id>,
    pub child: Option<String>,
}
#[derive(Deserialize)]
struct CapabilitiesBatchRequest {
    children: Vec<String>,
}

async fn capabilities_batch<S: AccessCtx>(
    State(ctx): State<S>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path((kind, id)): Path<(ResourceKind, Id)>,
    Json(req): Json<CapabilitiesBatchRequest>,
) -> ApiResult<Json<Vec<EffectiveAccess>>> {
    if req.children.len() > 1000 || req.children.iter().any(|child| child.len() > 4096) {
        return Err(
            Error::Invalid("at most 1000 children of at most 4096 bytes each".into()).into(),
        );
    }
    let pool = ctx.access_pool();
    let user = &auth.effective_user;
    page_access(&pool, user, kind, &id, "discover").await?;
    let repo = ResourceAccessRepo::new(pool.clone());
    let policy = repo.get_live_policy(kind, &id).await?;
    let groups = repo.groups_for_user(&user.id).await?;
    let resource = ResourceRef {
        kind,
        id,
        child: None,
    };
    if !ResourceAccess::evaluate_policy(
        &user.id,
        user.is_root,
        user.disabled,
        &groups,
        &policy,
        &resource,
        "discover",
    )?
    .allowed
    {
        return Err(Error::NotFound("resource".into()).into());
    }
    let children = req.children.into_iter().map(Some).collect::<Vec<_>>();
    let mut response = decisions_batch(&pool, user, &policy, &children, &groups).await?;
    for entry in &mut response {
        for decision in entry.operations.values_mut() {
            decision.matched_rule_ids.clear();
        }
    }
    Ok(Json(response))
}

#[derive(Deserialize)]
struct ResourcesCapabilitiesRequest {
    ids: Vec<Id>,
}

/// Bound of [`resources_capabilities`]: the same 1,000 as a child batch.
const MAX_BATCH_RESOURCES: usize = 1000;

/// `POST /access/{kind}/capabilities/batch` — the caller's own top-level
/// capabilities for many resources of one kind in one request, in input
/// order; `null` for a resource the caller cannot see (the single route's
/// 403/404). The Database page re-checks every connection row on its safety
/// net, which was one GET (and one CORS preflight) per row. Membership is
/// loaded once; each resource keeps its own page/workspace/policy gates.
async fn resources_capabilities<S: AccessCtx>(
    State(ctx): State<S>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(kind): Path<ResourceKind>,
    Json(req): Json<ResourcesCapabilitiesRequest>,
) -> ApiResult<Json<Vec<Option<EffectiveAccess>>>> {
    if req.ids.len() > MAX_BATCH_RESOURCES {
        return Err(Error::Invalid(format!(
            "at most {MAX_BATCH_RESOURCES} resources per request"
        ))
        .into());
    }
    let user = &auth.effective_user;
    if user.disabled {
        return Err(Error::Forbidden("account disabled".into()).into());
    }
    let pool = ctx.access_pool();
    let groups = ResourceAccessRepo::new(pool.clone())
        .groups_for_user(&user.id)
        .await?;
    let mut out = Vec::with_capacity(req.ids.len());
    for id in req.ids {
        out.push(own_capabilities(&pool, user, &groups, kind, id).await?);
    }
    Ok(Json(out))
}

async fn capabilities<S: AccessCtx>(
    State(ctx): State<S>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path((kind, id)): Path<(ResourceKind, Id)>,
    Query(q): Query<EffectiveQuery>,
) -> ApiResult<Json<EffectiveAccess>> {
    let pool = ctx.access_pool();
    let user = &auth.effective_user;
    page_access(&pool, user, kind, &id, "discover").await?;
    let policy = ResourceAccessRepo::new(pool.clone())
        .get_policy(kind, &id)
        .await?;
    let resource = ResourceRef {
        kind,
        id: id.clone(),
        child: None,
    };
    if !ResourceAccess::new(pool.clone())
        .evaluate(user, &resource, "discover")
        .await?
        .allowed
    {
        return Err(Error::NotFound("resource".into()).into());
    }
    let mut response = decisions(&pool, user, &policy, q.child).await?;
    // Self view does not disclose identities or IDs of administrative rules.
    for decision in response.operations.values_mut() {
        decision.matched_rule_ids.clear();
    }
    Ok(Json(response))
}
async fn effective<S: AccessCtx>(
    State(ctx): State<S>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path((kind, id)): Path<(ResourceKind, Id)>,
    Query(q): Query<EffectiveQuery>,
) -> ApiResult<Json<EffectiveAccess>> {
    let pool = ctx.access_pool();
    let policy = management(&pool, &auth.effective_user, kind, &id).await?;
    let target = UsersRepo::new(pool.clone())
        .get(&q.user_id.unwrap_or_else(|| auth.effective_user.id.clone()))
        .await?;
    let mut access = decisions(&pool, &target, &policy, q.child).await?;
    access.membership =
        analysis::membership(&pool, &target, &policy, auth.effective_user.is_root).await?;
    Ok(Json(access))
}
async fn subjects<S: AccessCtx>(
    State(ctx): State<S>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path((kind, id)): Path<(ResourceKind, Id)>,
) -> ApiResult<Json<Value>> {
    let pool = ctx.access_pool();
    let policy = management(&pool, &auth.effective_user, kind, &id).await?;
    let mut missing_profiles = BTreeSet::new();
    if kind == ResourceKind::Connection && auth.effective_user.is_root {
        let connections = ConnectionsRepo::new(pool.clone());
        for profile in policy
            .rules
            .iter()
            .filter_map(|r| r.credential_connection_id.as_ref())
        {
            match connections.get(profile).await {
                Ok(_) => (),
                Err(Error::NotFound(_)) => {
                    missing_profiles.insert(profile.clone());
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    let users: Vec<Value> = UsersRepo::new(pool.clone())
        .list()
        .await?
        .into_iter()
        .filter(|u| !u.disabled)
        .map(|u| json!({"id":u.id,"display_name":u.display_name,"username":u.username}))
        .collect();
    let repo = ResourceAccessRepo::new(pool);
    Ok(Json(
        json!({"users":users,"groups":repo.list_groups().await?,"roles":repo.list_roles().await?,"missing_profiles":missing_profiles}),
    ))
}
fn validate_resource_policy(policy: &AccessPolicy) -> Result<()> {
    match policy.kind {
        ResourceKind::AwsAccount => otto_aws::access::validate_policy(policy),
        ResourceKind::K8sCluster => otto_k8s::access::validate_policy(policy),
        _ => Ok(()),
    }
}
async fn build_preview<S: AccessCtx>(
    ctx: &S,
    actor: &User,
    old: &AccessPolicy,
    new: &AccessPolicy,
    expected: Option<&str>,
) -> Result<AccessPreview> {
    let pool = &ctx.access_pool();
    otto_core::access::validate_policy(new)?;
    let issues = validate_resource_policy(new)
        .err()
        .map(|e| vec![e.to_string()])
        .unwrap_or_default();
    // Reject stale routes before native readiness checks can open a connection.
    let mut preview = compare(pool, actor, old, new, issues).await?;
    if expected.is_some_and(|token| token != preview.token) {
        return Err(Error::Conflict(
            "access changed, review the current policy before saving".into(),
        ));
    }
    if new.kind == ResourceKind::Connection && new.mode == AccessMode::Enforced && actor.is_root {
        if let Some(db) = ctx.access_db() {
            match db.review_access_policy(new, &actor.id).await {
                Ok(proof) => preview.credential_scope = proof,
                Err(e) => preview.issues.push(credential_issue(&e)),
            }
        }
    }
    if new.kind == ResourceKind::McpServer
        && old.mode == AccessMode::Legacy
        && new.mode == AccessMode::Enforced
    {
        if let Err(e) = ctx.retire_mcp(&new.resource_id, false).await {
            preview.issues.push(e.to_string());
        }
    }
    Ok(preview)
}

fn credential_issue(error: &Error) -> String {
    if error.is_credential_store_locked() {
        return error.public_message();
    }
    if matches!(error,Error::Internal(detail) if detail.to_ascii_lowercase().contains("keychain")) {
        return "Couldn’t read the credential store. Check Keychain access before changing grants."
            .into();
    }
    match error {
        Error::Forbidden(detail) if detail.starts_with("native_scope_required:") => detail.clone(),
        Error::NotFound(_) => "A referenced credential profile is missing. Choose another profile.".into(),
        _ => "Couldn’t verify native permissions. Check the profile and its connection, then review again.".into()
    }
}
async fn preview<S: AccessCtx>(
    State(ctx): State<S>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path((kind, id)): Path<(ResourceKind, Id)>,
    Json(req): Json<PolicyInput>,
) -> ApiResult<Json<AccessPreview>> {
    let pool = ctx.access_pool();
    let old = management(&pool, &auth.effective_user, kind, &id).await?;
    if req.policy.kind != kind
        || req.policy.resource_id != id
        || req.policy.revision != old.revision
    {
        return Err(Error::Conflict("access changed; reload before preview".into()).into());
    }
    let groups = ResourceAccessRepo::new(pool.clone())
        .groups_for_user(&auth.effective_user.id)
        .await?;
    validate_delegation(&auth.effective_user, &groups, &old, &req.policy)?;
    Ok(Json(
        build_preview(&ctx, &auth.effective_user, &old, &req.policy, None).await?,
    ))
}

#[derive(Deserialize)]
struct MembershipQuery {
    add: bool,
}

async fn membership_preview<S: AccessCtx>(
    State(ctx): State<S>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path((group, uid)): Path<(Id, Id)>,
    Query(query): Query<MembershipQuery>,
) -> ApiResult<Json<Value>> {
    require_root(&auth.effective_user)?;
    crate::auth::require_human(&auth)?;
    Ok(Json(
        group_review::impact(&ctx.access_pool(), &group, &uid, query.add).await?,
    ))
}

#[derive(Deserialize)]
struct TeamQuery {
    deletion: Option<bool>,
}
async fn team<S: AccessCtx>(
    State(ctx): State<S>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Path(group): Path<Id>,
    Query(query): Query<TeamQuery>,
) -> ApiResult<Json<Value>> {
    require_root(&auth.effective_user)?;
    crate::auth::require_human(&auth)?;
    let pool = ctx.access_pool();
    Ok(Json(if query.deletion == Some(true) {
        group_review::deletion(&pool, &group).await?
    } else {
        group_review::team(&pool, &group).await?
    }))
}

#[derive(Deserialize)]
struct ApprovalQuery {
    cursor: Option<String>,
}
async fn queue<S: AccessCtx>(
    State(ctx): State<S>,
    Query(query): Query<ApprovalQuery>,
    CurrentAuthContext(auth): CurrentAuthContext,
) -> ApiResult<Json<Value>> {
    require_root(&auth.effective_user)?;
    crate::auth::require_human(&auth)?;
    let pool = ctx.access_pool();
    let (pending, next) =
        otto_dbviewer::review::queue::pending(&pool, query.cursor.as_deref()).await?;
    let direct = group_review::direct_integrations(&pool).await?;
    let reconnect = group_review::reconnects(&pool).await?;
    Ok(Json(
        json!({"pending":pending,"more":next.is_some(),"next":next,"direct":direct,"reconnect":reconnect}),
    ))
}
