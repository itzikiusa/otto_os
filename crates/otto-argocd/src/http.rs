//! `/argocd/*` REST router (contract: `docs/contracts/api.md` "Argo CD").
//!
//! Page-level authorization is [`route_capability`], which the server's
//! policy table applies as `Feature::Ci`; connection writes are also
//! person-only there (`route_class` Admin). Every action refuses an agent
//! session's credential here ([`AGENT_REFUSED`]): an agent acts only through
//! the governed `otto.argocd_action`, which replays a call a person (or an
//! auto-approve rule) approved as that person. Writes are audited as
//! `argocd.*`.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::AuthUser;
use otto_core::domain::{Capability, Environment, User};
use otto_core::{Error, Id, Result};
use otto_state::{AuditRepo, NewAuditEntry};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::apps::{self, ArgoCdApp};
use crate::client::{ArgoClient, ArgoError};
use crate::connections::{self, ArgoCdConnection, CreateConnectionReq, PatchConnectionReq};
use crate::ArgoCdCtx;

/// The refusal for an action an agent session's credential asked for.
pub const AGENT_REFUSED: &str = "an agent session's credential cannot change an Argo CD \
     application — a person signed in to Otto must confirm it, or approve the agent's \
     otto.argocd_action call";

/// Problem-details mapper (orphan rule: no IntoResponse for `otto_core::Error` here).
pub struct ApiErr(pub Error);

impl<E: Into<Error>> From<E> for ApiErr {
    fn from(e: E) -> Self {
        ApiErr(e.into())
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let problem = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(problem)).into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiErr>;
type Ctx = State<Arc<dyn ArgoCdCtx>>;

/// The `Feature::Ci` capability an `/argocd/*` route template needs (`p`
/// without `/api/v1`), `None` for any other path. View = reads and the
/// test; Edit = the actions; Admin = add / edit / remove connections.
pub fn route_capability(p: &str, get: bool) -> Option<Capability> {
    if let Some(rest) = p.strip_prefix("/argocd/connections/{id}/") {
        return Some(if get || rest == "test" {
            Capability::View
        } else {
            Capability::Edit
        });
    }
    if p == "/argocd/connections" || p == "/argocd/connections/{id}" {
        return Some(if get {
            Capability::View
        } else {
            Capability::Admin
        });
    }
    None
}

/// REST routes; the server nests this under `/api/v1` and supplies the state.
pub fn api_router(ctx: Arc<dyn ArgoCdCtx>) -> Router {
    Router::new()
        .route(
            "/argocd/connections",
            get(list_connections).post(create_connection),
        )
        .route(
            "/argocd/connections/{id}",
            get(get_connection)
                .patch(update_connection)
                .delete(delete_connection),
        )
        .route("/argocd/connections/{id}/test", post(test_connection))
        .route("/argocd/connections/{id}/apps", get(list_apps))
        .route("/argocd/connections/{id}/apps/{app}", get(get_app))
        .route("/argocd/connections/{id}/apps/{app}/tree", get(app_tree))
        .route(
            "/argocd/connections/{id}/apps/{app}/events",
            get(app_events),
        )
        .route("/argocd/connections/{id}/apps/{app}/diff", get(app_diff))
        .route(
            "/argocd/connections/{id}/apps/{app}/manifests",
            get(app_manifests),
        )
        .route("/argocd/connections/{id}/apps/{app}/logs", get(app_logs))
        .route(
            "/argocd/connections/{id}/apps/{app}/rollouts",
            get(app_rollouts),
        )
        .route("/argocd/connections/{id}/apps/{app}/sync", post(sync))
        .route("/argocd/connections/{id}/apps/{app}/refresh", post(refresh))
        .route(
            "/argocd/connections/{id}/apps/{app}/rollback",
            post(rollback),
        )
        .route("/argocd/connections/{id}/apps/{app}/stop", post(stop))
        .route(
            "/argocd/connections/{id}/apps/{app}/resource-action",
            post(resource_action),
        )
        .with_state(ctx)
}

/// Audit a write; a failed audit insert is logged, never fatal.
async fn audit(ctx: &dyn ArgoCdCtx, user: &User, action: &str, target: &Id, detail: Value) {
    if let Err(e) = AuditRepo::new(ctx.pool())
        .insert(NewAuditEntry {
            user_id: Some(user.id.clone()),
            action: format!("argocd.{action}"),
            target: Some(target.clone()),
            detail: Some(detail),
            ip: None,
        })
        .await
    {
        tracing::warn!("argocd audit ({action}): {e}");
    }
}

fn conn_detail(c: &ArgoCdConnection) -> Value {
    json!({ "name": c.name, "url": c.url, "environment": c.environment })
}

async fn list_connections(State(ctx): Ctx) -> ApiResult<Json<Vec<ArgoCdConnection>>> {
    Ok(Json(connections::list(&ctx.pool()).await?))
}

async fn create_connection(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<CreateConnectionReq>,
) -> ApiResult<(StatusCode, Json<ArgoCdConnection>)> {
    let c = connections::create(ctx.as_ref(), &user.id, req).await?;
    audit(
        ctx.as_ref(),
        &user,
        "connection_create",
        &c.id,
        conn_detail(&c),
    )
    .await;
    Ok((StatusCode::CREATED, Json(c)))
}

async fn get_connection(State(ctx): Ctx, Path(id): Path<Id>) -> ApiResult<Json<ArgoCdConnection>> {
    Ok(Json(connections::get(&ctx.pool(), &id).await?))
}

async fn update_connection(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<PatchConnectionReq>,
) -> ApiResult<Json<ArgoCdConnection>> {
    let token_changed = req.token.as_deref().is_some_and(|t| !t.trim().is_empty());
    let c = connections::update(ctx.as_ref(), &id, req).await?;
    let mut detail = conn_detail(&c);
    detail["token_changed"] = token_changed.into();
    audit(ctx.as_ref(), &user, "connection_update", &id, detail).await;
    Ok(Json(c))
}

async fn delete_connection(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let c = connections::get(&ctx.pool(), &id).await?;
    connections::delete(ctx.as_ref(), &id).await?;
    audit(
        ctx.as_ref(),
        &user,
        "connection_delete",
        &id,
        conn_detail(&c),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn test_connection(
    State(ctx): Ctx,
    Path(id): Path<Id>,
) -> ApiResult<Json<connections::ArgoCdTestResp>> {
    let c = connections::get(&ctx.pool(), &id).await?;
    Ok(Json(connections::test(ctx.as_ref(), &c).await))
}

/// The connection and a ready client for it.
async fn open(ctx: &dyn ArgoCdCtx, id: &Id) -> Result<(ArgoCdConnection, ArgoClient)> {
    let c = connections::get(&ctx.pool(), id).await?;
    let client = connections::client_for(ctx, &c).await?;
    Ok((c, client))
}

/// Every per-app read's optional query.
#[derive(Debug, Default, Deserialize)]
pub struct AppQuery {
    app_namespace: Option<String>,
    project: Option<String>,
    q: Option<String>,
    resource_namespace: Option<String>,
    resource_name: Option<String>,
    resource_uid: Option<String>,
    #[serde(default)]
    modified_only: bool,
    revision: Option<String>,
    pod: Option<String>,
    namespace: Option<String>,
    container: Option<String>,
    tail: Option<usize>,
    since_seconds: Option<u64>,
    #[serde(default)]
    previous: bool,
    #[serde(default)]
    inspect: bool,
    #[serde(default)]
    windows: bool,
}

impl AppQuery {
    fn ns(&self) -> Vec<(&'static str, String)> {
        vec![(
            "appNamespace",
            self.app_namespace.clone().unwrap_or_default(),
        )]
    }
}

const APPS: [&str; 3] = ["api", "v1", "applications"];

async fn list_apps(
    State(ctx): Ctx,
    Path(id): Path<Id>,
    Query(q): Query<AppQuery>,
) -> ApiResult<Json<Vec<ArgoCdApp>>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let list = c
        .get(&APPS, &[("projects", q.project.unwrap_or_default())])
        .await?;
    let needle = q.q.as_deref().map(str::to_lowercase).unwrap_or_default();
    let ascii_needle = needle.is_ascii();
    let matches_name = |name: &str| -> bool {
        if needle.is_empty() {
            return true;
        }
        if !ascii_needle {
            return name.to_lowercase().contains(&needle);
        }
        let nb = needle.as_bytes();
        let hb = name.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first = nb[0];
        let first_is_alpha = first.is_ascii_lowercase();
        let tail = &nb[1..];
        for i in 0..=hb.len() - nb.len() {
            let b = hb[i];
            let hit = if first_is_alpha {
                (b | 0x20) == first
            } else {
                b == first
            };
            if hit && hb[i + 1..i + nb.len()].eq_ignore_ascii_case(tail) {
                return true;
            }
        }
        false
    };
    let mut rows: Vec<ArgoCdApp> = list
        .get("items")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|v| {
            matches_name(
                v.pointer("/metadata/name")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            )
        })
        .map(apps::app_row)
        .collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(rows))
}

async fn get_app(
    State(ctx): Ctx,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
) -> ApiResult<Json<apps::ArgoCdAppDetail>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let v = c.get(&[APPS[0], APPS[1], APPS[2], &app], &q.ns()).await?;
    let mut detail = apps::app_detail(&v);
    if q.windows {
        let w = c
            .get(&[APPS[0], APPS[1], APPS[2], &app, "syncwindows"], &q.ns())
            .await?;
        detail.windows = Some(apps::sync_windows(&w));
    }
    Ok(Json(detail))
}

async fn app_tree(
    State(ctx): Ctx,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
) -> ApiResult<Json<apps::ArgoCdTree>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let v = c
        .get(&[APPS[0], APPS[1], APPS[2], &app, "resource-tree"], &q.ns())
        .await?;
    let mut tree = apps::tree(&v);
    if q.inspect {
        tree.observations = Some(crate::inspection::inspect(&c, &app, &q.ns(), &tree.nodes).await);
    }
    Ok(Json(tree))
}

async fn app_events(
    State(ctx): Ctx,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
) -> ApiResult<Json<Vec<apps::ArgoCdEvent>>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let mut query = q.ns();
    query.extend([
        (
            "resourceNamespace",
            q.resource_namespace.clone().unwrap_or_default(),
        ),
        ("resourceName", q.resource_name.clone().unwrap_or_default()),
        ("resourceUID", q.resource_uid.clone().unwrap_or_default()),
    ]);
    let v = c
        .get(&[APPS[0], APPS[1], APPS[2], &app, "events"], &query)
        .await?;
    Ok(Json(apps::events(&v)))
}

async fn app_diff(
    State(ctx): Ctx,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
) -> ApiResult<Json<Vec<apps::ArgoCdDiffItem>>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let v = c
        .get(
            &[APPS[0], APPS[1], APPS[2], &app, "managed-resources"],
            &q.ns(),
        )
        .await?;
    Ok(Json(apps::diff(&v, q.modified_only)))
}

async fn app_manifests(
    State(ctx): Ctx,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
) -> ApiResult<Json<apps::ArgoCdManifests>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let mut query = q.ns();
    query.push(("revision", q.revision.clone().unwrap_or_default()));
    let v = c
        .get(&[APPS[0], APPS[1], APPS[2], &app, "manifests"], &query)
        .await?;
    Ok(Json(apps::manifests(&v)))
}

async fn app_logs(
    State(ctx): Ctx,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
) -> ApiResult<Json<apps::ArgoCdLogs>> {
    let pod = q
        .pod
        .clone()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| Error::Invalid("pod is required".into()))?;
    let tail = q.tail.unwrap_or(500).clamp(1, 5_000);
    let (_, c) = open(ctx.as_ref(), &id).await?;
    let mut query = q.ns();
    query.extend([
        ("namespace", q.namespace.clone().unwrap_or_default()),
        ("container", q.container.clone().unwrap_or_default()),
        ("tailLines", tail.to_string()),
        (
            "sinceSeconds",
            q.since_seconds.map(|s| s.to_string()).unwrap_or_default(),
        ),
        (
            "previous",
            if q.previous {
                "true".into()
            } else {
                String::new()
            },
        ),
        ("follow", "false".into()),
    ]);
    let url = c.url(
        &[APPS[0], APPS[1], APPS[2], &app, "pods", &pod, "logs"],
        &query,
    );
    let body = c.send(Method::GET, url, None).await?;
    Ok(Json(apps::logs(&body, tail)?))
}

async fn app_rollouts(
    State(ctx): Ctx,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
) -> ApiResult<Json<Vec<apps::ArgoCdRollout>>> {
    let (_, c) = open(ctx.as_ref(), &id).await?;
    Ok(Json(apps::rollouts(&c, &app, &q.ns()).await?))
}

// ---- actions --------------------------------------------------------------

/// Every action answers this.
#[derive(Debug, serde::Serialize)]
pub struct ArgoCdActionResult {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<ArgoCdApp>,
}

/// An agent session's credential never acts here (only a governed call a
/// person or a rule approved, replayed as the person).
fn refuse_agent() -> Result<()> {
    if otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(AGENT_REFUSED.into()));
    }
    Ok(())
}

/// A person confirmed this action on this application: `confirm_name` is
/// its name (typed by the person on a prod connection).
pub fn check_confirm(
    c: &ArgoCdConnection,
    app: &str,
    verb: &str,
    confirm: Option<&str>,
) -> Result<()> {
    refuse_agent()?;
    if confirm.map(str::trim) == Some(app) {
        return Ok(());
    }
    Err(Error::Invalid(if c.environment == Environment::Prod {
        format!(
            "{} is a production connection: type the application's name \"{app}\" to {verb} it.",
            c.name
        )
    } else {
        format!("Confirm before you {verb} {app}: confirm_name must be the application's name.")
    }))
}

/// Run one action and audit it (ok or not) as `argocd.<action>`.
async fn act(
    ctx: &dyn ArgoCdCtx,
    user: &User,
    c: &ArgoCdConnection,
    action: &str,
    app: &str,
    sent: Value,
    run: impl std::future::Future<Output = std::result::Result<Value, ArgoError>>,
) -> ApiResult<Json<ArgoCdActionResult>> {
    let result = run.await;
    let mut detail = json!({
        "connection": c.name, "environment": c.environment, "app": app, "sent": sent,
        "ok": result.is_ok(),
    });
    if let Err(e) = &result {
        detail["error"] = json!(e.message());
    }
    audit(ctx, user, action, &c.id, detail).await;
    let v = result?;
    let app_row = v
        .pointer("/metadata/name")
        .is_some()
        .then(|| apps::app_row(&v));
    Ok(Json(ArgoCdActionResult {
        message: format!("{} sent for {app} on {}.", action.replace('_', " "), c.name),
        app: app_row,
    }))
}

#[derive(Debug, Deserialize)]
pub struct SyncReq {
    resources: Option<Vec<Selection>>,
    confirm_name: Option<String>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    prune: bool,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Debug, Deserialize, serde::Serialize)]
struct Selection {
    #[serde(default)]
    group: String,
    kind: String,
    name: String,
    #[serde(default)]
    namespace: String,
}

async fn sync(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
    Json(req): Json<SyncReq>,
) -> ApiResult<Json<ArgoCdActionResult>> {
    let conn = connections::get(&ctx.pool(), &id).await?;
    check_confirm(&conn, &app, "sync", req.confirm_name.as_deref())?;
    let c = connections::client_for(ctx.as_ref(), &conn).await?;
    let mut body = json!({ "name": app, "prune": req.prune, "dryRun": req.dry_run });
    if let Some(resources) = req.resources {
        if resources.is_empty()
            || resources.len() > 200
            || resources.iter().any(|r| {
                r.kind.trim().is_empty()
                    || r.name.trim().is_empty()
                    || r.name == "*"
                    || r.kind == "*"
            })
        {
            return Err(Error::Invalid("Select 1 to 200 named resources.".into()).into());
        }
        body["resources"] = json!(resources);
    }
    if let Some(r) = req.revision.filter(|r| !r.trim().is_empty()) {
        body["revision"] = json!(r.trim());
    }
    if let Some(ns) = q.app_namespace.clone().filter(|n| !n.is_empty()) {
        body["appNamespace"] = json!(ns);
    }
    let url = c.url(&[APPS[0], APPS[1], APPS[2], &app, "sync"], &[]);
    let run = c.json(Method::POST, url, Some(&body));
    act(ctx.as_ref(), &user, &conn, "sync", &app, body.clone(), run).await
}

#[derive(Debug, Deserialize)]
pub struct RefreshReq {
    #[serde(default)]
    hard: bool,
}

async fn refresh(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
    Json(req): Json<RefreshReq>,
) -> ApiResult<Json<ArgoCdActionResult>> {
    refuse_agent()?;
    let (conn, c) = open(ctx.as_ref(), &id).await?;
    let kind = if req.hard { "hard" } else { "normal" };
    let mut query = q.ns();
    query.push(("refresh", kind.into()));
    let path = [APPS[0], APPS[1], APPS[2], &app];
    let run = c.get(&path, &query);
    act(
        ctx.as_ref(),
        &user,
        &conn,
        "refresh",
        &app,
        json!({ "refresh": kind }),
        run,
    )
    .await
}

#[derive(Debug, Deserialize)]
pub struct RollbackReq {
    confirm_name: Option<String>,
    id: i64,
    #[serde(default)]
    prune: bool,
    #[serde(default)]
    dry_run: bool,
}

async fn rollback(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
    Json(req): Json<RollbackReq>,
) -> ApiResult<Json<ArgoCdActionResult>> {
    let conn = connections::get(&ctx.pool(), &id).await?;
    check_confirm(&conn, &app, "roll back", req.confirm_name.as_deref())?;
    let c = connections::client_for(ctx.as_ref(), &conn).await?;
    let mut body = json!({ "name": app, "id": req.id, "prune": req.prune, "dryRun": req.dry_run });
    if let Some(ns) = q.app_namespace.clone().filter(|n| !n.is_empty()) {
        body["appNamespace"] = json!(ns);
    }
    let url = c.url(&[APPS[0], APPS[1], APPS[2], &app, "rollback"], &[]);
    let run = c.json(Method::POST, url, Some(&body));
    act(
        ctx.as_ref(),
        &user,
        &conn,
        "rollback",
        &app,
        body.clone(),
        run,
    )
    .await
}

#[derive(Debug, Deserialize)]
pub struct StopReq {
    confirm_name: Option<String>,
}

async fn stop(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
    Json(req): Json<StopReq>,
) -> ApiResult<Json<ArgoCdActionResult>> {
    let conn = connections::get(&ctx.pool(), &id).await?;
    check_confirm(&conn, &app, "stop the sync of", req.confirm_name.as_deref())?;
    let c = connections::client_for(ctx.as_ref(), &conn).await?;
    let url = c.url(&[APPS[0], APPS[1], APPS[2], &app, "operation"], &q.ns());
    let run = c.json(Method::DELETE, url, None);
    act(ctx.as_ref(), &user, &conn, "stop", &app, json!({}), run).await
}

#[derive(Debug, Deserialize)]
pub struct ResourceActionReq {
    confirm_name: Option<String>,
    action: String,
    kind: String,
    name: String,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    version: Option<String>,
}

/// `group` / `version` of a kind a resource action names, from the request
/// or the kinds whose API group Otto knows.
fn group_version(r: &ResourceActionReq) -> Result<(String, String)> {
    let known = match r.kind.as_str() {
        "Rollout" => Some(("argoproj.io", "v1alpha1")),
        "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet" => Some(("apps", "v1")),
        _ => None,
    };
    match (r.version.as_deref().filter(|v| !v.is_empty()), known) {
        (Some(v), k) => Ok((
            r.group
                .clone()
                .or(k.map(|(g, _)| g.to_string()))
                .unwrap_or_default(),
            v.to_string(),
        )),
        (None, Some((g, v))) => Ok((r.group.clone().unwrap_or_else(|| g.into()), v.into())),
        (None, None) => Err(Error::Invalid(format!(
            "give group and version for a {} resource",
            r.kind
        ))),
    }
}

async fn resource_action(
    State(ctx): Ctx,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, app)): Path<(Id, String)>,
    Query(q): Query<AppQuery>,
    Json(req): Json<ResourceActionReq>,
) -> ApiResult<Json<ArgoCdActionResult>> {
    let conn = connections::get(&ctx.pool(), &id).await?;
    check_confirm(
        &conn,
        &app,
        &format!("run {} on", req.action),
        req.confirm_name.as_deref(),
    )?;
    if req.action.trim().is_empty() || req.name.trim().is_empty() {
        return Err(Error::Invalid("action and name are required".into()).into());
    }
    let (group, version) = group_version(&req)?;
    let c = connections::client_for(ctx.as_ref(), &conn).await?;
    let namespace = req.namespace.clone().unwrap_or_default();
    let mut body = json!({
        "name": app, "action": req.action, "kind": req.kind, "group": group,
        "version": version, "namespace": namespace, "resourceName": req.name,
    });
    if let Some(ns) = q.app_namespace.clone().filter(|n| !n.is_empty()) {
        body["appNamespace"] = json!(ns);
    }
    let run = async {
        let v2 = c.url(
            &[APPS[0], APPS[1], APPS[2], &app, "resource", "actions", "v2"],
            &[],
        );
        match c.json(Method::POST, v2, Some(&body)).await {
            // A server older than v2 (Argo CD < 3.1): the deprecated route,
            // the action name as the JSON body, the resource in the query.
            Err(ArgoError::NotFound(_)) => {
                let mut query = q.ns();
                query.extend([
                    ("namespace", namespace.clone()),
                    ("resourceName", req.name.clone()),
                    ("version", version.clone()),
                    ("group", group.clone()),
                    ("kind", req.kind.clone()),
                ]);
                let v1 = c.url(
                    &[APPS[0], APPS[1], APPS[2], &app, "resource", "actions"],
                    &query,
                );
                c.json(Method::POST, v1, Some(&json!(req.action))).await
            }
            other => other,
        }
    };
    act(
        ctx.as_ref(),
        &user,
        &conn,
        "resource_action",
        &app,
        body.clone(),
        run,
    )
    .await
}
