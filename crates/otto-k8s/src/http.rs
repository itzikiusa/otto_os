//! Kubernetes console REST router — every `/k8s/*` route of contract §3.
//!
//! Feature/workspace/token ceilings are enforced by the server. Every cluster
//! handler additionally checks the resource and operation before invoking
//! kubectl, and child lists and streams honor namespace-specific decisions.

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::AuthUser;
use otto_core::domain::User;
use otto_core::{Error, Id};
use otto_state::{AuditRepo, NewAuditEntry};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::actions::{self, K8sActionReq};
use crate::cli::Kubectl;
use crate::clusters::{
    self, Clusters, ImportK8sClusterReq, K8sCapabilities, PatchK8sClusterReq, UpsertK8sClusterReq,
};
use crate::install::{self, InstallJob, Tool, ToolStatus};
use crate::list_cache;
use crate::logs::{self, LogTarget, LogsQuery, SelectorLogsQuery};
use crate::monitor::gateway::KubeProxy;
use crate::resources::{self, K8sRow, Kind, ListPage};
use crate::sessions::{self, ExecReq, K9sReq};
use crate::K8sCtx;

/// Local problem-details mapper (orphan rule — mirrors otto-connections).
pub(crate) struct ApiErr(pub Error);

impl From<Error> for ApiErr {
    fn from(e: Error) -> Self {
        ApiErr(e)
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

/// `GET /k8s/status` response (contract §3.1).
#[derive(Debug, Serialize)]
pub struct K8sStatus {
    pub kubectl: ToolStatus,
    pub k9s: ToolStatus,
    pub install: InstallJobs,
}

#[derive(Debug, Serialize)]
pub struct InstallJobs {
    pub kubectl: InstallJob,
    pub k9s: InstallJob,
}

#[derive(Debug, Deserialize)]
pub struct InstallReq {
    pub tool: Tool,
}

#[derive(Debug, Default, Deserialize)]
pub struct RefreshQuery {
    #[serde(default)]
    pub refresh: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ResourcesQuery {
    pub kind: String,
    pub ns: Option<String>,
    pub label: Option<String>,
    pub q: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default, rename = "continue")]
    pub continue_token: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ResourceQuery {
    pub kind: String,
    pub ns: Option<String>,
    pub name: String,
    #[serde(default)]
    pub sections: Option<String>,
    #[serde(default)]
    pub uid: Option<String>,
}

/// `GET …/metrics?ns=&pod=` — `pod` (with `ns`) narrows to one pod.
#[derive(Debug, Deserialize)]
pub struct MetricsQuery {
    pub ns: Option<String>,
    pub pod: Option<String>,
}

/// REST routes; the server nests this under `/api/v1` and supplies the state.
pub fn api_router(ctx: Arc<dyn K8sCtx>) -> Router {
    Router::new()
        .route("/k8s/status", get(status))
        .route("/k8s/install", post(install_tool))
        .route("/k8s/discover", get(discover).post(preview_kubeconfig))
        .route("/k8s/clusters", get(list_clusters).post(create_cluster))
        .route("/k8s/clusters/import", post(import_cluster))
        .route(
            "/k8s/clusters/{id}",
            get(get_cluster)
                .patch(update_cluster)
                .delete(delete_cluster),
        )
        .route(
            "/k8s/clusters/{id}/refresh-kubeconfig",
            post(refresh_kubeconfig),
        )
        .route("/k8s/clusters/{id}/test", post(test_cluster))
        .route("/k8s/clusters/{id}/capabilities", get(capabilities))
        .route("/k8s/clusters/{id}/namespaces", get(namespaces))
        .route("/k8s/clusters/{id}/nodes", get(nodes))
        .route("/k8s/clusters/{id}/resources", get(list_resources))
        .route("/k8s/clusters/{id}/resource", get(resource_detail))
        .route(
            "/k8s/clusters/{id}/pods/{ns}/{name}/containers",
            get(pod_containers),
        )
        .route("/k8s/clusters/{id}/pods/{ns}/{name}/logs", get(pod_logs))
        .route("/k8s/clusters/{id}/logs", get(selector_logs))
        .route("/k8s/clusters/{id}/metrics", get(metrics))
        .route("/k8s/clusters/{id}/exec", post(exec))
        .route("/k8s/clusters/{id}/k9s", post(k9s))
        .route("/k8s/clusters/{id}/actions", post(run_action))
        .route("/k8s/clusters/{id}/pod-http", post(pod_http))
        .route(
            "/k8s/clusters/{id}/pod-actions",
            get(list_pod_actions).put(save_pod_action),
        )
        .route(
            "/k8s/clusters/{id}/pod-actions/{action_id}",
            axum::routing::delete(delete_pod_action),
        )
        .merge(crate::monitor::http::routes())
        .merge(crate::monitor::fleet::routes())
        .with_state(ctx)
}

/// Best-effort audit row (failure is logged, never propagated).
pub(crate) async fn audit(ctx: &dyn K8sCtx, user: &User, action: &str, target: &Id, detail: Value) {
    if let Err(e) = AuditRepo::new(ctx.pool())
        .insert(NewAuditEntry {
            user_id: Some(user.id.clone()),
            action: action.to_string(),
            target: Some(target.clone()),
            detail: Some(detail),
            ip: None,
        })
        .await
    {
        tracing::warn!("k8s audit ({action}): {e}");
    }
}

// ---------------------------------------------------------------------------
// Plumbing
// ---------------------------------------------------------------------------

async fn status(State(ctx): State<Arc<dyn K8sCtx>>) -> Json<K8sStatus> {
    let data_dir = ctx.data_dir();
    let (kubectl, k9s) = tokio::join!(
        install::tool_status(Tool::Kubectl, data_dir),
        install::tool_status(Tool::K9s, data_dir)
    );
    let inst = install::installer();
    Json(K8sStatus {
        kubectl,
        k9s,
        install: InstallJobs {
            kubectl: inst.job(Tool::Kubectl),
            k9s: inst.job(Tool::K9s),
        },
    })
}

async fn install_tool(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<InstallReq>,
) -> (StatusCode, Json<InstallJob>) {
    let job =
        install::installer().start(req.tool, ctx.data_dir().to_path_buf(), ctx.events().clone());
    audit(
        &ctx,
        &user,
        "k8s.install",
        &req.tool.as_str().to_string(),
        json!({"state": job.state}),
    )
    .await;
    (StatusCode::ACCEPTED, Json(job))
}

async fn discover(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    crate::access::require_setup_authority(&user)?;
    let contexts = clusters::discover(ctx.data_dir()).await?;
    Ok(Json(json!({ "contexts": contexts })))
}

/// `POST /k8s/discover` — contexts of a kubeconfig that is not saved yet.
async fn preview_kubeconfig(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<clusters::PreviewKubeconfigReq>,
) -> ApiResult<Json<Value>> {
    crate::access::require_setup_authority(&user)?;
    let contexts = clusters::preview_contexts(ctx.data_dir(), req).await?;
    Ok(Json(json!({ "contexts": contexts })))
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

fn redact_configuration(cluster: &mut otto_state::K8sCluster) {
    cluster.kubeconfig_path = None;
    cluster.context_name.clear();
    cluster.default_namespace = None;
    cluster.aws_account_id = None;
    cluster.params = json!({});
    cluster.capabilities = None;
    cluster.created_by = None;
}

async fn list_clusters(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
) -> ApiResult<Json<Vec<otto_state::K8sCluster>>> {
    let pool = ctx.pool();
    let k8s_cap = otto_state::GrantsRepo::new(pool.clone())
        .capability_of(&user, otto_core::domain::Feature::Kubernetes)
        .await?;
    if k8s_cap < otto_core::domain::Capability::View {
        return Ok(Json(Vec::new()));
    }
    let clusters = Clusters::new(&ctx).list().await?;
    if clusters.is_empty() {
        return Ok(Json(Vec::new()));
    }
    // Load every enforced K8s cluster policy once (1 SQLite query instead of 2×N).
    let ra = otto_state::resource_access::ResourceAccessRepo::new(pool);
    let enforced = ra
        .enforced_policies(otto_core::access::ResourceKind::K8sCluster)
        .await?;
    let groups = if !user.disabled && !user.is_root && !enforced.is_empty() {
        ra.groups_for_user(&user.id).await?
    } else {
        Vec::new()
    };
    let mut visible = Vec::with_capacity(clusters.len());
    for mut cluster in clusters {
        let legacy;
        let policy = match enforced.get(&cluster.id) {
            Some(p) => p,
            None => {
                legacy = otto_core::access::AccessPolicy::legacy(
                    otto_core::access::ResourceKind::K8sCluster,
                    cluster.id.clone(),
                );
                &legacy
            }
        };
        let resource = otto_core::access::ResourceRef {
            kind: otto_core::access::ResourceKind::K8sCluster,
            id: cluster.id.clone(),
            child: None,
        };
        let can_discover = otto_rbac::resource_access::ResourceAccess::evaluate_policy(
            &user.id,
            user.is_root,
            user.disabled,
            &groups,
            policy,
            &resource,
            "discover",
        )?
        .allowed;
        if can_discover {
            let can_cfg = otto_rbac::resource_access::ResourceAccess::evaluate_policy(
                &user.id,
                user.is_root,
                user.disabled,
                &groups,
                policy,
                &resource,
                "configure",
            )?
            .allowed
                && (policy.mode != otto_core::access::AccessMode::Legacy
                    || k8s_cap >= otto_core::domain::Capability::Admin);
            if !can_cfg {
                redact_configuration(&mut cluster);
            }
            visible.push(cluster);
        }
    }
    Ok(Json(visible))
}

async fn create_cluster(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<UpsertK8sClusterReq>,
) -> ApiResult<(StatusCode, Json<otto_state::K8sCluster>)> {
    let c = Clusters::new(&ctx).create(&user, req).await?;
    Ok((StatusCode::CREATED, Json(c)))
}

async fn import_cluster(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<ImportK8sClusterReq>,
) -> ApiResult<(StatusCode, Json<otto_state::K8sCluster>)> {
    let c = Clusters::new(&ctx).import(&user, req).await?;
    Ok((StatusCode::CREATED, Json(c)))
}

async fn get_cluster(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<otto_state::K8sCluster>> {
    crate::access::check(&ctx.pool(), &user, &id, "discover", None).await?;
    let mut cluster = Clusters::new(&ctx).get(&id).await?;
    if !crate::access::can_configure(&ctx.pool(), &user, &id).await? {
        redact_configuration(&mut cluster);
    }
    Ok(Json(cluster))
}

async fn update_cluster(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<PatchK8sClusterReq>,
) -> ApiResult<Json<otto_state::K8sCluster>> {
    crate::access::check(&ctx.pool(), &user, &id, "configure", None).await?;
    // A replaced kubeconfig is a credential change: audited like the EKS
    // refresh (the YAML itself is never logged).
    let replacing = req
        .kubeconfig_yaml
        .as_deref()
        .is_some_and(|y| !y.trim().is_empty());
    let updated = Clusters::new(&ctx).update(&id, &user, req).await?;
    if replacing {
        audit(
            &ctx,
            &user,
            "k8s.replace_kubeconfig",
            &id,
            json!({ "context_name": updated.context_name }),
        )
        .await;
    }
    Ok(Json(updated))
}

async fn delete_cluster(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    crate::access::check(&ctx.pool(), &user, &id, "configure", None).await?;
    Clusters::new(&ctx).delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RefreshKubeconfig {
    expected_updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

async fn refresh_kubeconfig(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RefreshKubeconfig>,
) -> ApiResult<Json<otto_state::K8sCluster>> {
    crate::access::require_setup_authority(&user)?;
    crate::access::check(&ctx.pool(), &user, &id, "configure", None).await?;
    let updated = Clusters::new(&ctx)
        .refresh_eks(&id, &user, req.expected_updated_at)
        .await?;
    audit(&ctx, &user, "k8s.refresh_kubeconfig", &id, json!({})).await;
    Ok(Json(updated))
}

async fn test_cluster(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<clusters::K8sTestResp>> {
    crate::access::check(&ctx.pool(), &user, &id, "discover", None).await?;
    let svc = Clusters::new(&ctx);
    let c = svc.get(&id).await?;
    let mut result = svc.test(&c).await?;
    if !crate::access::can_configure(&ctx.pool(), &user, &id).await? {
        result.message = if result.ok {
            "Connection succeeded"
        } else {
            "Connection failed"
        }
        .into();
    }
    Ok(Json(result))
}

async fn capabilities(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<RefreshQuery>,
) -> ApiResult<Json<clusters::K8sCapabilities>> {
    crate::access::check(&ctx.pool(), &user, &id, "discover", None).await?;
    let svc = Clusters::new(&ctx);
    let c = svc.get(&id).await?;
    Ok(Json(
        svc.capabilities(&c, q.refresh.unwrap_or(false)).await?,
    ))
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

async fn namespaces(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Value>> {
    crate::access::check(&ctx.pool(), &user, &id, "discover", None).await?;
    let svc = Clusters::new(&ctx);
    let c = svc.get(&id).await?;
    let k = clusters::kubectl_for(&ctx, &c).await?;
    // Cluster-scope listing is often forbidden (Rancher project users); the
    // persisted `known_namespaces` fill in, and are appended even when the
    // list succeeds but is partial.
    // `partial`: the cluster-scope list was refused, so the answer is only the
    // known namespaces — the picker must say so, not pass it off as complete.
    let gw = crate::list_gateway::get(c.id.as_str(), &k).await;
    let (mut listed, partial) = match resources::namespaces_via(&k, gw.as_deref()).await {
        Ok(l) => (l, false),
        Err(e) if !c.known_namespaces.is_empty() => {
            tracing::debug!("k8s namespaces: list failed ({e}); using known namespaces");
            (Vec::new(), true)
        }
        Err(e) => return Err(e.into()),
    };
    let mut seen_ns: std::collections::HashSet<&str> =
        listed.iter().map(|n| n.name.as_str()).collect();
    let missing_ns: Vec<resources::NamespaceRow> = c
        .known_namespaces
        .iter()
        .filter(|known| seen_ns.insert(known.as_str()))
        .map(|known| resources::NamespaceRow {
            name: known.clone(),
            status: String::new(),
            age_seconds: 0,
        })
        .collect();
    listed.extend(missing_ns);
    let names: Vec<String> = listed.iter().map(|n| n.name.clone()).collect();
    let visible = crate::access::namespaces_allowing_any(
        &ctx.pool(),
        &user,
        &id,
        &[
            "workloads_view",
            "resources_view",
            "secrets_view",
            "logs",
            "metrics",
            "exec",
            "apply",
            "scale",
            "restart",
            "delete",
        ],
        &names,
    )
    .await?;
    let ns: Vec<_> = listed
        .into_iter()
        .zip(visible)
        .filter_map(|(row, ok)| ok.then_some(row))
        .collect();
    Ok(Json(json!({ "namespaces": ns, "partial": partial })))
}

async fn nodes(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Value>> {
    crate::access::check(&ctx.pool(), &user, &id, "resources_view", None).await?;
    let svc = Clusters::new(&ctx);
    let c = svc.get(&id).await?;
    let caps = svc.cached_capabilities(&c).await;
    let k = clusters::kubectl_for(&ctx, &c).await?;
    let with_metrics = caps.metrics_server
        && crate::access::allowed(&ctx.pool(), &user, &id, "metrics", None).await?;
    let gw = crate::list_gateway::get(c.id.as_str(), &k).await;
    let rows = resources::nodes(&k, gw.as_deref(), with_metrics).await?;
    Ok(Json(json!({ "nodes": rows })))
}

async fn list_resources(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<ResourcesQuery>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Response> {
    let kind =
        Kind::parse(&q.kind).ok_or_else(|| Error::Invalid(format!("unknown kind '{}'", q.kind)))?;
    crate::access::check(
        &ctx.pool(),
        &user,
        &id,
        crate::access::read_operation(kind),
        if kind.namespaced() {
            q.ns.as_deref()
        } else {
            None
        },
    )
    .await?;
    let svc = Clusters::new(&ctx);
    let c = svc.get(&id).await?;
    let caps = svc.cached_capabilities(&c).await;
    let with_metrics = caps.metrics_server
        && crate::access::allowed(&ctx.pool(), &user, &id, "metrics", q.ns.as_deref()).await?;
    // 10 s cache + single-flight: concurrent viewers / agents share one
    // kubectl list (perf K2). Access was checked above, per caller.
    let ck = list_cache::key_paged(
        id.as_str(),
        kind.as_str(),
        if kind.namespaced() {
            q.ns.as_deref()
        } else {
            None
        },
        q.label.as_deref(),
        q.q.as_deref(),
        with_metrics,
        q.limit,
        q.continue_token.as_deref(),
    );
    let listed = match list_cache::get(&ck) {
        Some(l) => l,
        None => {
            let _flight = crate::monitor::cache::flight(&ck).await;
            match list_cache::get(&ck) {
                Some(l) => l,
                None => {
                    let k = clusters::kubectl_for(&ctx, &c).await?;
                    // The cluster's GET-only list gateway while a console
                    // polls (perf R3); `None` ⇒ kubectl.
                    let gw = crate::list_gateway::get(c.id.as_str(), &k).await;
                    let mut page = resources::list_page(
                        &k,
                        gw.as_deref(),
                        kind,
                        q.ns.as_deref(),
                        q.label.as_deref(),
                        q.q.as_deref(),
                        with_metrics,
                        q.limit,
                        q.continue_token.as_deref(),
                    )
                    .await?;
                    let enrichment_missed = enrich_resource_list(
                        c.id.as_str(),
                        kind,
                        &q,
                        &caps,
                        &k,
                        gw.as_deref(),
                        &mut page,
                    )
                    .await;
                    encode_resource_list(ck, kind, page, enrichment_missed).await?
                }
            }
        }
    };
    list_cache::touch_throttled(svc.repo(), &c.id).await;
    let etag = format!("\"{}\"", listed.version);
    let unchanged = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| list_cache::matches(v, &listed.version));
    if unchanged {
        return Ok((StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response());
    }
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (header::ETAG, etag),
        ],
        listed.body.clone(),
    )
        .into_response())
}

/// Warm complete Rollout inventories and overlay them on scaled-down
/// workloadRef Deployments. Return whether the overlay was needed but unavailable.
async fn enrich_resource_list(
    cluster: &str,
    kind: Kind,
    q: &ResourcesQuery,
    caps: &K8sCapabilities,
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    page: &mut ListPage,
) -> bool {
    let ns = q.ns.as_deref();
    if kind == Kind::Rollouts {
        // A filtered or partial page cannot attest that missing Rollouts don't exist.
        if [&q.label, &q.q, &q.continue_token]
            .into_iter()
            .all(|v| v.as_deref().is_none_or(|s| s.trim().is_empty()))
            && complete_rollout_page(page)
        {
            remember_rollout_attempt(
                rollout_key(cluster, ns),
                Instant::now(),
                Some(page.items.clone()),
            );
            // A Deployment list may have been cached under a negative capability probe.
            list_cache::forget_kind(cluster, Kind::Deployments.as_str());
        }
    } else if kind == Kind::Deployments
        && page.items.iter().any(resources::is_scaled_down_deployment)
        && (caps.argo_rollouts
            || rollout_snapshot(&rollout_key(cluster, ns)).0.is_some()
            // The stored discovery result can predate installation or a failed probe.
            || chrono::Utc::now() - caps.checked_at >= chrono::TimeDelta::minutes(2))
    {
        if let Some(rollouts) = cached_rollouts_for_enrichment(cluster, ns, k, gw).await {
            resources::enrich_deployments_with_rollouts(&mut page.items, &rollouts);
        } else {
            return true;
        }
    }
    false
}

async fn encode_resource_list(
    key: String,
    kind: Kind,
    page: ListPage,
    enrichment_missed: bool,
) -> otto_core::Result<Arc<list_cache::Listed>> {
    let listed = tokio::task::spawn_blocking(move || {
        list_cache::build_paged(
            kind.as_str(),
            &page.items,
            page.has_metrics,
            page.continue_token.as_deref(),
            page.truncated,
        )
    })
    .await
    .map(Arc::new)
    .map_err(|e| Error::Internal(format!("k8s list task: {e}")))?;
    if !enrichment_missed {
        list_cache::put(key, listed.clone());
    }
    Ok(listed)
}

const ROLLOUT_OK_TTL: Duration = Duration::from_secs(15);
const ROLLOUT_ERR_TTL: Duration = Duration::from_secs(5);
const ROLLOUT_STALE_TTL: Duration = Duration::from_secs(120);
const ROLLOUT_BUDGET: Duration = Duration::from_secs(10);
const ROLLOUT_CACHE_CAP: usize = 64;

type RolloutKey = (String, String);
type RolloutRows = Arc<Vec<K8sRow>>;
type RolloutSnapshot = (Instant, RolloutRows);

#[derive(Default)]
struct RolloutEntry {
    last_good: Option<RolloutSnapshot>,
    failed_at: Option<Instant>,
}

fn rollout_cache() -> &'static Mutex<HashMap<RolloutKey, RolloutEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<RolloutKey, RolloutEntry>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn rollout_key(cluster: &str, ns: Option<&str>) -> RolloutKey {
    (cluster.to_string(), ns.unwrap_or("").trim().to_string())
}

fn complete_rollout_page(page: &ListPage) -> bool {
    !page.truncated && page.continue_token.is_none()
}

fn rollout_snapshot(key: &RolloutKey) -> (Option<RolloutSnapshot>, bool) {
    let Ok(cache) = rollout_cache().lock() else {
        return (None, false);
    };
    let scoped = cache.get(key);
    // An all-namespace list also covers a namespace request. The workloadRef
    // join uses each Deployment's namespace, so it cannot match another one.
    let all = (!key.1.is_empty())
        .then(|| cache.get(&(key.0.clone(), String::new())))
        .flatten();
    let last_good = scoped
        .into_iter()
        .chain(all)
        .filter_map(|entry| entry.last_good.as_ref())
        .filter(|(at, _)| at.elapsed() < ROLLOUT_STALE_TTL)
        .max_by_key(|(at, _)| *at)
        .cloned();
    let cooling_down = scoped
        .and_then(|entry| entry.failed_at)
        .is_some_and(|at| at.elapsed() < ROLLOUT_ERR_TTL);
    (last_good, cooling_down)
}

fn remember_rollout_attempt(key: RolloutKey, started: Instant, rows: Option<Vec<K8sRow>>) {
    let Ok(mut cache) = rollout_cache().lock() else {
        return;
    };
    if cache.len() >= ROLLOUT_CACHE_CAP && !cache.contains_key(&key) {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, entry)| {
                entry
                    .failed_at
                    .or_else(|| entry.last_good.as_ref().map(|(at, _)| *at))
            })
            .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest);
        }
    }
    let entry = cache.entry(key).or_default();
    // A direct Rollouts list may have warmed this scope during the refresh.
    if entry
        .last_good
        .as_ref()
        .is_some_and(|(at, _)| *at >= started)
    {
        return;
    }
    let now = Instant::now();
    if let Some(rows) = rows {
        entry.last_good = Some((now, Arc::new(rows)));
        entry.failed_at = None;
    } else {
        entry.failed_at = Some(now);
    }
}

async fn cached_rollouts_for_enrichment(
    cluster_id: &str,
    ns: Option<&str>,
    k: &Kubectl,
    gw: Option<&KubeProxy>,
) -> Option<RolloutRows> {
    cached_rollout_rows(rollout_key(cluster_id, ns), ROLLOUT_BUDGET, async {
        resources::list_page(k, gw, Kind::Rollouts, ns, None, None, false, None, None)
            .await
            .ok()
            .filter(complete_rollout_page)
            .map(|page| page.items)
    })
    .await
}

/// Keep the last successful snapshot while a single request revalidates it.
/// The deadline bounds both waiting for the flight and fetching the list.
async fn cached_rollout_rows(
    key: RolloutKey,
    budget: Duration,
    fetch: impl Future<Output = Option<Vec<K8sRow>>>,
) -> Option<RolloutRows> {
    let (last_good, cooling_down) = rollout_snapshot(&key);
    if cooling_down
        || last_good
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < ROLLOUT_OK_TTL)
    {
        return last_good.map(|(_, rows)| rows);
    }
    let deadline = tokio::time::Instant::now() + budget;
    let flight_key = format!("rollout-enrich:{}:{}", key.0, key.1);
    let Ok(_flight) =
        tokio::time::timeout_at(deadline, crate::monitor::cache::flight(&flight_key)).await
    else {
        // Only the flight owner records failures. A waiter's timeout says
        // nothing about the list already running.
        return rollout_snapshot(&key).0.map(|(_, rows)| rows);
    };
    let (last_good, cooling_down) = rollout_snapshot(&key);
    if cooling_down
        || last_good
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < ROLLOUT_OK_TTL)
    {
        return last_good.map(|(_, rows)| rows);
    }
    let started = Instant::now();
    let rows = tokio::time::timeout_at(deadline, fetch)
        .await
        .ok()
        .flatten();
    remember_rollout_attempt(key.clone(), started, rows);
    rollout_snapshot(&key).0.map(|(_, rows)| rows)
}

#[cfg(test)]
mod rollout_tests {
    use super::*;

    fn kubectl_script(script: &str) -> (tempfile::TempDir, crate::cli::Kubectl) {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("kubectl");
        std::fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let k = crate::cli::Kubectl {
            program: executable.to_str().unwrap().to_string(),
            base: vec![],
            base_stream: vec![],
            env: vec![],
            api_prefix: String::new(),
            reauth: None,
        };
        (dir, k)
    }

    fn caps(argo_rollouts: bool) -> K8sCapabilities {
        K8sCapabilities {
            server_version: None,
            metrics_server: false,
            argo_rollouts,
            argocd: false,
            checked_at: chrono::Utc::now(),
        }
    }

    fn inventory_item(kind: Kind) -> Value {
        let mut item = json!({
            "metadata": {"name": "api", "namespace": "prod"},
            "spec": {"replicas": 0}
        });
        if kind == Kind::Rollouts {
            item["metadata"]["name"] = json!("api-rollout");
            item["spec"] = json!({
                "replicas": 4,
                "workloadRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": "api"}
            });
            item["status"] = json!({
                "phase": "Healthy", "readyReplicas": 4, "updatedReplicas": 4, "availableReplicas": 4
            });
        }
        item
    }

    fn page(kind: Kind) -> ListPage {
        ListPage {
            items: vec![resources::normalize(
                kind,
                &inventory_item(kind),
                chrono::Utc::now(),
            )],
            has_metrics: false,
            continue_token: None,
            truncated: false,
        }
    }

    #[tokio::test]
    async fn cold_rollouts_list_can_take_more_than_three_seconds() {
        let (_dir, k) = kubectl_script("sleep 4\nprintf '%s\\n' '{\"items\":[]}'");
        assert!(
            cached_rollouts_for_enrichment("slow-rollouts", Some("prod"), &k, None)
                .await
                .is_some()
        );
    }

    #[tokio::test]
    async fn rollout_refresh_keeps_last_good_on_timeout_and_error_until_it_expires() {
        let key = rollout_key("stale-rollouts", Some("prod"));
        let rows = page(Kind::Rollouts).items;
        remember_rollout_attempt(key.clone(), Instant::now(), Some(rows));
        let (_dir, failing) = kubectl_script("exit 1");
        let initial = cached_rollouts_for_enrichment(&key.0, Some("prod"), &failing, None)
            .await
            .unwrap();
        let stale_at = Instant::now() - ROLLOUT_OK_TTL;
        rollout_cache()
            .lock()
            .unwrap()
            .get_mut(&key)
            .unwrap()
            .last_good = Some((stale_at, initial.clone()));

        let timed_out = cached_rollout_rows(key.clone(), Duration::ZERO, std::future::pending())
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&initial, &timed_out));
        {
            let mut cache = rollout_cache().lock().unwrap();
            let entry = cache.get_mut(&key).unwrap();
            assert_eq!(entry.last_good.as_ref().unwrap().0, stale_at);
            assert!(entry.failed_at.is_some());
            entry.failed_at = Some(Instant::now() - ROLLOUT_ERR_TTL);
        }
        let errored = cached_rollouts_for_enrichment(&key.0, Some("prod"), &failing, None)
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&initial, &errored));
        {
            let mut cache = rollout_cache().lock().unwrap();
            let entry = cache.get_mut(&key).unwrap();
            assert_eq!(entry.last_good.as_ref().unwrap().0, stale_at);
            let expired_at = Instant::now() - ROLLOUT_STALE_TTL;
            entry.last_good = Some((expired_at, initial));
            entry.failed_at = Some(Instant::now() - ROLLOUT_ERR_TTL);
        }
        assert!(
            cached_rollouts_for_enrichment(&key.0, Some("prod"), &failing, None)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn direct_rollouts_listing_warms_deployments_even_with_a_negative_probe() {
        let cluster = "direct-rollouts";
        let (_dir, failing) = kubectl_script("exit 1");
        let q = ResourcesQuery {
            ns: Some("prod".into()),
            ..Default::default()
        };
        let key = list_cache::key(cluster, "deployments", Some("prod"), None, None, false);
        let negative_probe = caps(false);
        let mut deployments = page(Kind::Deployments);
        let missed = enrich_resource_list(
            cluster,
            Kind::Deployments,
            &q,
            &negative_probe,
            &failing,
            None,
            &mut deployments,
        )
        .await;
        encode_resource_list(key.clone(), Kind::Deployments, deployments, missed)
            .await
            .unwrap();
        assert!(list_cache::get(&key).is_some());

        // An all-namespace inventory warms both scopes, while a filtered or
        // continued request must not replace its snapshot.
        let mut rollouts = page(Kind::Rollouts);
        let all = ResourcesQuery::default();
        assert!(
            !enrich_resource_list(
                cluster,
                Kind::Rollouts,
                &all,
                &negative_probe,
                &failing,
                None,
                &mut rollouts
            )
            .await
        );
        assert!(list_cache::get(&key).is_none());
        rollouts.items.clear();
        for query in [
            ResourcesQuery {
                label: Some("app=other".into()),
                ..Default::default()
            },
            ResourcesQuery {
                q: Some("other".into()),
                ..Default::default()
            },
            ResourcesQuery {
                continue_token: Some("offset".into()),
                ..Default::default()
            },
        ] {
            enrich_resource_list(
                cluster,
                Kind::Rollouts,
                &query,
                &negative_probe,
                &failing,
                None,
                &mut rollouts,
            )
            .await;
        }

        for query in [q, all] {
            let mut deployments = page(Kind::Deployments);
            assert!(
                !enrich_resource_list(
                    cluster,
                    Kind::Deployments,
                    &query,
                    &negative_probe,
                    &failing,
                    None,
                    &mut deployments
                )
                .await
            );
            assert_eq!(deployments.items[0].status, "Rollout (Healthy)");
            assert_eq!(deployments.items[0].ready.as_deref(), Some("4/4"));
        }
    }

    #[tokio::test]
    async fn stale_negative_capability_allows_namespaced_rollout_discovery() {
        let rollout_list = json!({"items": [inventory_item(Kind::Rollouts)]});
        let (_dir, k) = kubectl_script(&format!(
            r#"[ "$*" = 'get rollouts.argoproj.io -o json -n prod' ] || exit 1
printf '%s\n' '{rollout_list}'"#
        ));
        let q = ResourcesQuery {
            ns: Some("prod".into()),
            ..Default::default()
        };
        let mut negative_probe = caps(false);
        negative_probe.checked_at -= chrono::TimeDelta::minutes(3);
        let mut deployments = page(Kind::Deployments);

        let missed = enrich_resource_list(
            "stale-negative-capability",
            Kind::Deployments,
            &q,
            &negative_probe,
            &k,
            None,
            &mut deployments,
        )
        .await;
        assert!(!missed);
        assert_eq!(deployments.items[0].status, "Rollout (Healthy)");
    }

    #[tokio::test]
    async fn deployment_list_with_an_enrichment_miss_is_returned_uncached() {
        let cluster = "failed-rollouts";
        let (_dir, failing) = kubectl_script("exit 1");
        let q = ResourcesQuery {
            ns: Some("prod".into()),
            ..Default::default()
        };
        let key = list_cache::key(cluster, "deployments", Some("prod"), None, None, false);
        let mut deployments = page(Kind::Deployments);
        let caps = caps(true);
        let missed = enrich_resource_list(
            cluster,
            Kind::Deployments,
            &q,
            &caps,
            &failing,
            None,
            &mut deployments,
        )
        .await;
        let listed = encode_resource_list(key.clone(), Kind::Deployments, deployments, missed)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&listed.body).unwrap();
        assert_eq!(body["items"][0]["status"], "ScaledDown");
        assert_eq!(body["items"][0]["ready"], "0/0");
        assert!(list_cache::get(&key).is_none());

        let mut rollouts = page(Kind::Rollouts);
        enrich_resource_list(
            cluster,
            Kind::Rollouts,
            &q,
            &caps,
            &failing,
            None,
            &mut rollouts,
        )
        .await;
        let mut deployments = page(Kind::Deployments);
        let missed = enrich_resource_list(
            cluster,
            Kind::Deployments,
            &q,
            &caps,
            &failing,
            None,
            &mut deployments,
        )
        .await;
        let listed = encode_resource_list(key.clone(), Kind::Deployments, deployments, missed)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&listed.body).unwrap();
        assert_eq!(body["items"][0]["status"], "Rollout (Healthy)");
        assert!(list_cache::get(&key).is_some());
    }
}

async fn resource_detail(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<ResourceQuery>,
) -> ApiResult<Json<Value>> {
    let kind =
        Kind::parse(&q.kind).ok_or_else(|| Error::Invalid(format!("unknown kind '{}'", q.kind)))?;
    crate::access::check(
        &ctx.pool(),
        &user,
        &id,
        crate::access::read_operation(kind),
        if kind.namespaced() {
            q.ns.as_deref()
        } else {
            None
        },
    )
    .await?;
    if q.name.trim().is_empty() {
        return Err(Error::Invalid("name is required".into()).into());
    }
    // A flag-shaped name (`--context=…`) would re-target kubectl past the grant.
    resources::validate_name("object", q.name.trim())?;
    if kind.namespaced() && q.ns.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(Error::Invalid("ns is required for namespaced kinds".into()).into());
    }
    let sections = resources::DetailSections::parse(q.sections.as_deref())?;
    let c = Clusters::new(&ctx).get(&id).await?;
    let k = clusters::kubectl_for(&ctx, &c).await?;
    let gw = crate::list_gateway::get(c.id.as_str(), &k).await;
    Ok(Json(
        resources::detail_sections(
            &k,
            gw.as_deref(),
            kind,
            q.ns.as_deref(),
            q.name.trim(),
            sections,
            q.uid.as_deref(),
        )
        .await?,
    ))
}

async fn pod_containers(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, ns, name)): Path<(Id, String, String)>,
) -> ApiResult<Json<Value>> {
    resources::validate_name("namespace", &ns)?;
    resources::validate_name("pod", &name)?;
    let mut allowed = false;
    for operation in ["logs", "exec", "workloads_view"] {
        if crate::access::allowed(&ctx.pool(), &user, &id, operation, Some(&ns)).await? {
            allowed = true;
            break;
        }
    }
    if !allowed {
        return Err(Error::Forbidden("pod container access is not granted".into()).into());
    }
    let c = Clusters::new(&ctx).get(&id).await?;
    let k = clusters::kubectl_for(&ctx, &c).await?;
    let gw = crate::list_gateway::get(c.id.as_str(), &k).await;
    let containers = resources::containers_via(&k, gw.as_deref(), &ns, &name).await?;
    Ok(Json(json!({ "containers": containers })))
}

async fn pod_logs(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, ns, name)): Path<(Id, String, String)>,
    Query(q): Query<LogsQuery>,
) -> ApiResult<Response> {
    logs::validate_target(&ns, &LogTarget::Pod(&name), &q)?;
    crate::access::check(&ctx.pool(), &user, &id, "logs", Some(&ns)).await?;
    let c = Clusters::new(&ctx).get(&id).await?;
    let k = clusters::kubectl_for(&ctx, &c).await?;
    let headers = [
        (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
        (header::CACHE_CONTROL, "no-cache"),
        (header::HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    if q.follow == Some(true) {
        let body = logs::follow(&k, &ns, &name, &q)?;
        let body = crate::access::guard_body(body, ctx.pool(), user, id, ns.to_string());
        return Ok((headers, body).into_response());
    }
    let gw = crate::list_gateway::get(c.id.as_str(), &k).await;
    let text = logs::fetch_via(&k, gw.as_deref(), &ns, &name, &q).await?;
    Ok((headers, Body::from(text)).into_response())
}

/// Workload-level logs: every pod matching `selector` in `ns`, each line
/// prefixed `[pod/<pod>/<container>] `. Same one-shot / follow semantics as
/// the per-pod route.
async fn selector_logs(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SelectorLogsQuery>,
) -> ApiResult<Response> {
    crate::access::check(&ctx.pool(), &user, &id, "logs", Some(&q.ns)).await?;
    let ns = q.ns.trim();
    let sel = q.selector.trim();
    if ns.is_empty() || sel.is_empty() {
        return Err(Error::Invalid("ns and selector are required".into()).into());
    }
    let c = Clusters::new(&ctx).get(&id).await?;
    let k = clusters::kubectl_for(&ctx, &c).await?;
    let headers = [
        (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
        (header::CACHE_CONTROL, "no-cache"),
        (header::HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    let lq = q.logs();
    if lq.follow == Some(true) {
        let body = logs::follow_target(&k, ns, LogTarget::Selector(sel), &lq)?;
        let body = crate::access::guard_body(body, ctx.pool(), user, id, ns.to_string());
        return Ok((headers, body).into_response());
    }
    let text = logs::fetch_target(&k, ns, LogTarget::Selector(sel), &lq).await?;
    Ok((headers, Body::from(text)).into_response())
}

async fn metrics(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<MetricsQuery>,
) -> ApiResult<Json<Value>> {
    crate::access::check(&ctx.pool(), &user, &id, "metrics", q.ns.as_deref()).await?;
    let c = Clusters::new(&ctx).get(&id).await?;
    let k = clusters::kubectl_for(&ctx, &c).await?;
    let gw = crate::list_gateway::get(c.id.as_str(), &k).await;
    let res = resources::metrics_detailed_via(&k, gw.as_deref(), q.ns.as_deref(), q.pod.as_deref())
        .await?;
    Ok(Json(serde_json::to_value(res).map_err(|e| {
        Error::Internal(format!("k8s metrics json: {e}"))
    })?))
}

// ---------------------------------------------------------------------------
// Writes
// ---------------------------------------------------------------------------

async fn exec(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<ExecReq>,
) -> ApiResult<(StatusCode, Json<otto_core::domain::Session>)> {
    let svc = Clusters::new(&ctx);
    let c = svc.get(&id).await?;
    let result = sessions::exec(&ctx, &user, &c, &req).await;
    list_cache::touch_throttled(svc.repo(), &c.id).await;
    // Refusals too (an agent credential, a missing prod confirm, RBAC): an
    // attempted shell into a pod is as interesting as an opened one.
    let (ok, err) = match &result {
        Ok(_) => (true, None),
        Err(e) => (false, Some(e.to_string())),
    };
    audit(
        &ctx,
        &user,
        "k8s.exec",
        &c.id,
        json!({
            "cluster": c.name, "context": c.context_name, "environment": c.environment,
            "ns": req.ns, "pod": req.pod, "container": req.container, "command": req.command,
            "session_id": result.as_ref().ok().map(|s| &s.id), "ok": ok, "error": err,
        }),
    )
    .await;
    Ok((StatusCode::CREATED, Json(result?)))
}

async fn k9s(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<K9sReq>,
) -> ApiResult<(StatusCode, Json<otto_core::domain::Session>)> {
    let svc = Clusters::new(&ctx);
    let c = svc.get(&id).await?;
    let result = sessions::k9s(&ctx, &user, &c, &req).await;
    list_cache::touch_throttled(svc.repo(), &c.id).await;
    // Refusals too, like exec.
    let (ok, err) = match &result {
        Ok(_) => (true, None),
        Err(e) => (false, Some(e.to_string())),
    };
    audit(
        &ctx,
        &user,
        "k8s.k9s",
        &c.id,
        json!({
            "cluster": c.name, "context": c.context_name, "environment": c.environment,
            "ns": req.ns, "write": req.write, "session_id": result.as_ref().ok().map(|s| &s.id),
            "ok": ok, "error": err,
        }),
    )
    .await;
    Ok((StatusCode::CREATED, Json(result?)))
}

async fn run_action(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<K8sActionReq>,
) -> ApiResult<Json<actions::K8sActionResp>> {
    let action = req.action.trim().to_string();
    if action.is_empty() {
        return Err(Error::Invalid("action is required".into()).into());
    }
    let svc = Clusters::new(&ctx);
    let c = svc.get(&id).await?;
    let k = clusters::kubectl_for(&ctx, &c).await?;
    let result =
        actions::execute_authorized(&k, &req, &ctx.pool(), &user, &id, c.environment).await;
    list_cache::touch_throttled(svc.repo(), &c.id).await;
    // Audit both outcomes: a denied/failed mutation attempt is as interesting
    // as a successful one. Params are logged verbatim (they carry no secrets:
    // replicas / revision / confirm_name / flags). A plan that stopped
    // partway records which steps were applied.
    let (ok, err, steps) = match &result {
        Ok(r) => (
            r.ok,
            (!r.steps.is_empty()).then(|| r.message.clone()),
            r.steps.clone(),
        ),
        Err(e) => (false, Some(e.to_string()), Vec::new()),
    };
    // The next list must show the action's effect, not a cached answer.
    list_cache::forget_cluster(c.id.as_str());
    audit(
        &ctx,
        &user,
        &format!("k8s.action.{action}"),
        &c.id,
        json!({
            "cluster": c.name, "context": c.context_name, "environment": c.environment,
            "kind": req.kind, "ns": req.ns, "name": req.name, "params": req.params,
            "ok": ok, "error": err, "steps": steps,
        }),
    )
    .await;
    Ok(Json(result?))
}

// ---------------------------------------------------------------------------
// Pod HTTP actions (K-3)
// ---------------------------------------------------------------------------

/// RBAC operation for a pod HTTP call: a GET reads (`workloads_view`); any
/// mutating method can change the app's runtime state, and a GET of a
/// secret-bearing endpoint (`/actuator/env`, `heapdump`, … — see
/// [`crate::pod_http::is_sensitive_path`]) reads what `exec` could, so both
/// need the same Edit-level grant as running a command in the pod (`exec`).
fn pod_http_operation(mutating: bool, sensitive: bool) -> &'static str {
    if mutating || sensitive {
        "exec"
    } else {
        "workloads_view"
    }
}

async fn pod_http(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<crate::pod_http::PodHttpReq>,
) -> ApiResult<Response> {
    use crate::pod_http;
    let v = pod_http::validate(&req)?;
    let mutating = v.mutating();
    crate::access::check(
        &ctx.pool(),
        &user,
        &id,
        pod_http_operation(mutating, pod_http::is_sensitive_path(&v.path)),
        Some(&v.namespace),
    )
    .await?;
    let svc = Clusters::new(&ctx);
    let c = svc.get(&id).await?;
    let base_detail = json!({
        "cluster": c.name, "context": c.context_name, "environment": c.environment,
        "ns": v.namespace, "pod": req.pod, "workload": req.workload,
        "method": v.method.as_str(), "port": v.port, "path": v.path,
        "headers": pod_http::redact_headers(req.headers.iter().flatten()),
        "body_sha256": pod_http::body_sha256(v.body.as_deref()),
    });
    if pod_http::needs_confirm(
        c.environment,
        mutating,
        req.confirm_name.as_deref(),
        v.target_name(),
    ) {
        let mut detail = base_detail;
        detail["ok"] = json!(false);
        detail["error"] = json!("confirm_required");
        audit(&ctx, &user, "k8s.pod_http", &c.id, detail).await;
        let problem = Problem {
            code: "confirm_required".into(),
            message: format!(
                "confirmation required: {} {} on a prod cluster — set confirm_name to \"{}\"",
                v.method,
                v.path,
                v.target_name()
            ),
        };
        return Ok((StatusCode::CONFLICT, Json(problem)).into_response());
    }
    if let Err(e) = pod_http::refuse_agent_confirm(req.confirm_name.as_deref()) {
        if matches!(e, Error::Internal(_)) {
            tracing::error!(cluster_id = %c.id, error = %e, "k8s pod_http confirm internal error");
        }
        let mut detail = base_detail;
        detail["ok"] = json!(false);
        detail["error"] = json!(e.public_message());
        audit(&ctx, &user, "k8s.pod_http", &c.id, detail).await;
        return Err(e.into());
    }
    let k = clusters::kubectl_for(&ctx, &c).await?;
    let result = pod_http::run(&k, c.id.as_str(), &v).await;
    list_cache::touch_throttled(svc.repo(), &c.id).await;
    let mut detail = base_detail;
    match &result {
        Ok(r) => {
            detail["ok"] = json!(true);
            detail["pods"] = json!(r.results.iter().map(|x| &x.pod).collect::<Vec<_>>());
            detail["statuses"] = json!(r
                .results
                .iter()
                .map(|x| json!({"pod": x.pod, "status": x.status, "via": x.via, "error": x.error}))
                .collect::<Vec<_>>());
        }
        Err(e) => {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(cluster_id = %c.id, error = %e, "k8s pod_http execution internal error");
            }
            detail["ok"] = json!(false);
            detail["error"] = json!(e.public_message());
        }
    }
    audit(&ctx, &user, "k8s.pod_http", &c.id, detail).await;
    Ok(Json(result?).into_response())
}

#[derive(Debug, Default, Deserialize)]
pub struct PodActionsQuery {
    pub namespace: Option<String>,
    pub workload_kind: Option<String>,
    pub workload: Option<String>,
}

/// `PUT …/pod-actions` body.
#[derive(Debug, Deserialize)]
pub struct SavePodActionReq {
    #[serde(default)]
    pub id: Option<String>,
    pub namespace: String,
    pub workload_kind: String,
    pub workload: String,
    pub name: String,
    pub method: String,
    pub port: u32,
    pub path: String,
    #[serde(default)]
    pub headers: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    pub body_template: Option<String>,
}

fn opt_trim(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

async fn list_pod_actions(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<PodActionsQuery>,
) -> ApiResult<Json<Value>> {
    let namespace = opt_trim(q.namespace);
    crate::access::check(&ctx.pool(), &user, &id, "discover", None).await?;
    let filter = otto_state::PodActionFilter {
        namespace: namespace.clone(),
        workload_kind: opt_trim(q.workload_kind)
            .map(|k| crate::pod_http::workload_kind(&k).map(|k| k.as_str().to_string()))
            .transpose()?,
        workload: opt_trim(q.workload),
    };
    let rows = otto_state::K8sPodActionsRepo::new(ctx.pool())
        .list(&id, &filter)
        .await?;
    // Namespace-scoped grants: only actions in namespaces the user may view.
    let mut visible = Vec::with_capacity(rows.len());
    let mut seen: std::collections::HashMap<String, bool> = Default::default();
    for a in rows {
        let ok = match seen.get(&a.namespace) {
            Some(ok) => *ok,
            None => {
                let ok = crate::access::allowed(
                    &ctx.pool(),
                    &user,
                    &id,
                    "workloads_view",
                    Some(&a.namespace),
                )
                .await?;
                seen.insert(a.namespace.clone(), ok);
                ok
            }
        };
        if ok {
            visible.push(a);
        }
    }
    Ok(Json(json!({ "actions": visible })))
}

async fn save_pod_action(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SavePodActionReq>,
) -> ApiResult<Json<otto_state::PodAction>> {
    use crate::pod_http;
    let namespace = req.namespace.trim().to_string();
    if crate::access::namespace(Some(namespace.as_str()))?.is_none() {
        return Err(Error::Invalid("namespace is required".into()).into());
    }
    let kind = pod_http::workload_kind(&req.workload_kind)?;
    let workload = req.workload.trim().to_string();
    if workload.is_empty() || workload.len() > 253 {
        return Err(Error::Invalid("workload is required".into()).into());
    }
    let name = req.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 120 {
        return Err(Error::Invalid("name is required (at most 120 characters)".into()).into());
    }
    let method = pod_http::parse_method(&req.method)?;
    let port = u16::try_from(req.port)
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(|| Error::Invalid("port must be 1-65535".into()))?;
    let path = req.path.trim().to_string();
    // Templates are filled at run time: validate with the variables blanked.
    pod_http::validate_path(&path.replace("{{", "").replace("}}", ""))?;
    let headers = req.headers.unwrap_or_default();
    pod_http::validate_headers(&headers)?;
    if headers.keys().any(|k| pod_http::is_secret_header(k)) {
        return Err(Error::Invalid(
            "saved actions cannot store credential headers (Authorization, Cookie…)".into(),
        )
        .into());
    }
    if req
        .body_template
        .as_ref()
        .is_some_and(|b| b.len() > pod_http::MAX_REQUEST_BODY)
    {
        return Err(Error::PayloadTooLarge("body template over 1 MiB".into()).into());
    }
    crate::access::check(&ctx.pool(), &user, &id, "exec", Some(&namespace)).await?;
    let c = Clusters::new(&ctx).get(&id).await?;
    let repo = otto_state::K8sPodActionsRepo::new(ctx.pool());
    let action_id = opt_trim(req.id);
    if let Some(aid) = &action_id {
        // Updating: the existing row's namespace must be editable too.
        if let Ok(existing) = repo.get(&c.id, aid).await {
            crate::access::check(&ctx.pool(), &user, &id, "exec", Some(&existing.namespace))
                .await?;
        }
    }
    let saved = repo
        .upsert(otto_state::UpsertPodAction {
            id: action_id,
            cluster_id: c.id.clone(),
            namespace,
            workload_kind: kind.as_str().to_string(),
            workload,
            name,
            method: method.as_str().to_string(),
            port,
            path,
            headers,
            body_template: req.body_template.filter(|b| !b.is_empty()),
            created_by: Some(user.id.clone()),
        })
        .await?;
    audit(
        &ctx,
        &user,
        "k8s.pod_action.save",
        &c.id,
        json!({"id": saved.id, "ns": saved.namespace, "workload": saved.workload,
               "name": saved.name, "method": saved.method, "path": saved.path}),
    )
    .await;
    Ok(Json(saved))
}

async fn delete_pod_action(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path((id, action_id)): Path<(Id, String)>,
) -> ApiResult<StatusCode> {
    crate::access::check(&ctx.pool(), &user, &id, "discover", None).await?;
    let repo = otto_state::K8sPodActionsRepo::new(ctx.pool());
    let existing = repo.get(&id, &action_id).await?;
    crate::access::check(&ctx.pool(), &user, &id, "exec", Some(&existing.namespace)).await?;
    repo.delete(&id, &action_id).await?;
    audit(
        &ctx,
        &user,
        "k8s.pod_action.delete",
        &id,
        json!({"id": action_id, "ns": existing.namespace, "workload": existing.workload,
               "name": existing.name}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod pod_http_route_tests {
    use super::pod_http_operation;

    #[test]
    fn get_reads_and_mutations_need_exec() {
        assert_eq!(pod_http_operation(false, false), "workloads_view");
        assert_eq!(pod_http_operation(true, false), "exec");
        // A GET of /actuator/env reads secrets: exec, not workloads_view.
        assert_eq!(pod_http_operation(false, true), "exec");
    }
}
