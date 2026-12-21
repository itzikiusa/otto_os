//! Monitoring REST routes (contract `docs/contracts/api.md` "Kubernetes
//! monitoring"). The server's policy table only gates the feature tier
//! (lowered to View for Enforced clusters), so every handler here
//! authorizes the exact operation on the cluster itself (S6-01):
//!
//! - config read (`GET …/monitor`) — `discover`;
//! - config write / probe test / run now — `configure` (+ the legacy Admin
//!   tier, [`crate::access::can_configure`]): these make the daemon fetch
//!   from pods with the cluster's own credentials;
//! - dashboard reads (`workloads`, `series`, `events`, `health`) — `metrics`,
//!   scoped to the namespaces the caller holds it on ([`metrics_scope`]);
//! - `/k8s/monitor/overview` — one row per cluster the caller can discover,
//!   full only where `metrics` is cluster-wide.

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use futures_util::stream::{self, StreamExt};
use otto_core::auth::AuthUser;
use otto_core::domain::User;
use otto_core::{Error, Id};
use otto_state::{DbPool, K8sCluster, K8sMonitorRepo, K8sMonitorStatusRow};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

use super::cache;
use super::classify::{self, Snapshot};
use super::collector;
use super::health::{self, WorkloadStat};
use super::latest;
use super::maintenance;
use super::parse;
use super::probes::{self, is_excluded, MonitorConfig, PodRef, ProbeFormat};
use super::queries;
use super::scrape::{self, ScrapeTarget};
use crate::clusters::{kubectl_for, Clusters};
use crate::http::{audit, ApiErr};
use crate::resources;
use crate::K8sCtx;

type ApiResult<T> = std::result::Result<T, ApiErr>;

fn cycle_key(status: Option<&K8sMonitorStatusRow>) -> String {
    status
        .and_then(|s| s.last_cycle_at.clone())
        .unwrap_or_default()
}

pub fn routes() -> Router<Arc<dyn K8sCtx>> {
    Router::new()
        .route("/k8s/monitor/overview", get(overview))
        .route(
            "/k8s/clusters/{id}/monitor",
            get(get_monitor).put(put_monitor),
        )
        .route("/k8s/clusters/{id}/monitor/test", post(test_probes))
        .route("/k8s/clusters/{id}/monitor/run", post(run_now))
        .route(
            "/k8s/clusters/{id}/monitor/workloads",
            get(workloads).post(set_maintenance),
        )
        .route("/k8s/clusters/{id}/monitor/series", get(series))
        .route("/k8s/clusters/{id}/monitor/events", get(events))
        .route("/k8s/clusters/{id}/monitor/health", get(health_digest))
}

#[derive(Serialize)]
struct PresetOut {
    id: String,
    title: String,
    probes: Vec<probes::Probe>,
}

fn presets_out() -> Vec<PresetOut> {
    probes::presets()
        .into_iter()
        .map(|(id, title, probes)| PresetOut { id, title, probes })
        .collect()
}

async fn load(
    ctx: &dyn K8sCtx,
    id: &Id,
) -> ApiResult<(K8sCluster, MonitorConfig, Option<K8sMonitorStatusRow>)> {
    let cluster = Clusters::new(ctx).get(id).await?;
    let repo = K8sMonitorRepo::new(ctx.pool());
    let cfg = repo
        .get_config(id.as_str())
        .await?
        .map(|r| probes::from_row(&r))
        .unwrap_or_default();
    // Meta only: the multi-MB snapshot is loaded on a cache miss (K3).
    let status = repo.get_status_meta(id.as_str()).await?;
    Ok((cluster, cfg, status))
}

/// Which namespaces of one cluster a caller may read monitoring data for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NsScope {
    /// `metrics` granted cluster-wide.
    All,
    /// `metrics` granted on exactly these namespaces (possibly none).
    Only(BTreeSet<String>),
}

impl NsScope {
    pub fn allows(&self, ns: &str) -> bool {
        match self {
            NsScope::All => true,
            NsScope::Only(set) => set.contains(ns),
        }
    }
    /// `None` = no namespace restriction; else the granted list.
    fn namespaces(&self) -> Option<Vec<String>> {
        match self {
            NsScope::All => None,
            NsScope::Only(set) => Some(set.iter().cloned().collect()),
        }
    }
}

/// The caller's `metrics` scope on cluster `id`; `None` when the cluster is
/// not even discoverable to them (callers answer 404, like every cluster
/// read). Namespace candidates come from the policy's child selections, so
/// the cost is bounded by the grants, not by the cluster's namespace count.
/// A handler asking about many clusters loads one [`Evaluator`] and calls
/// [`metrics_scope_with`] per cluster instead (S6-309).
///
/// [`Evaluator`]: crate::access::Evaluator
pub async fn metrics_scope(
    pool: &DbPool,
    user: &User,
    id: &Id,
) -> otto_core::Result<Option<NsScope>> {
    let ev = crate::access::Evaluator::load(pool, user).await?;
    metrics_scope_with(&ev, pool, id).await
}

/// [`metrics_scope`] with the caller's tier and groups already loaded: one
/// policy read for the cluster, then in-memory evaluation.
pub async fn metrics_scope_with(
    ev: &crate::access::Evaluator,
    pool: &DbPool,
    id: &Id,
) -> otto_core::Result<Option<NsScope>> {
    Ok(ev
        .policy(pool, id)
        .await?
        .and_then(|policy| metrics_scope_in(ev, &policy, id)))
}

/// Read the registry and its policies in one statement so additions, removals,
/// and policy changes cannot turn a restricted cluster into a legacy grant.
pub(crate) async fn clusters_with_scopes(
    ev: &crate::access::Evaluator,
    pool: &DbPool,
) -> otto_core::Result<(Vec<K8sCluster>, std::collections::HashMap<Id, NsScope>)> {
    use otto_core::access::{AccessPolicy, ResourceKind};
    let mut clusters = Vec::new();
    let mut scopes = std::collections::HashMap::new();
    if ev.has_tier() {
        for (cluster, policy) in otto_state::K8sClustersRepo::new(pool.clone())
            .list_with_policies()
            .await?
        {
            let policy = policy.unwrap_or_else(|| {
                AccessPolicy::legacy(ResourceKind::K8sCluster, cluster.id.clone())
            });
            if let Some(scope) = metrics_scope_in(ev, &policy, &cluster.id) {
                scopes.insert(cluster.id.clone(), scope);
            }
            clusters.push(cluster);
        }
    }
    Ok((clusters, scopes))
}

fn metrics_scope_in(
    ev: &crate::access::Evaluator,
    policy: &otto_core::access::AccessPolicy,
    id: &Id,
) -> Option<NsScope> {
    if !ev.allows(policy, id, "discover", None) {
        return None;
    }
    if ev.allows(policy, id, "metrics", None) {
        return Some(NsScope::All);
    }
    let granted: BTreeSet<String> = policy
        .rules
        .iter()
        .filter_map(|r| r.children.as_ref())
        .flatten()
        .filter_map(|c| c.strip_prefix("namespace:"))
        .filter(|ns| ev.allows(policy, id, "metrics", Some(*ns)))
        .map(str::to_string)
        .collect();
    Some(NsScope::Only(granted))
}

/// `metrics` on cluster `id`, for namespace `ns` when one is named (it is
/// validated as a Kubernetes name first). Unnamed: the caller's scope, which
/// the handler applies to what it returns; 403 when it holds no namespace.
async fn require_metrics(
    pool: &DbPool,
    user: &User,
    id: &Id,
    ns: Option<&str>,
) -> ApiResult<NsScope> {
    let ns = ns.map(str::trim).filter(|n| !n.is_empty());
    crate::access::namespace(ns)?;
    let scope = metrics_scope(pool, user, id)
        .await?
        .ok_or_else(|| Error::NotFound("Kubernetes cluster".into()))?;
    let ok = match (ns, &scope) {
        (Some(n), s) => s.allows(n),
        (None, NsScope::All) => true,
        (None, NsScope::Only(set)) => !set.is_empty(),
    };
    if !ok {
        return Err(
            Error::Forbidden("cluster does not allow metrics for this namespace".into()).into(),
        );
    }
    Ok(scope)
}

/// `configure` on cluster `id` (plus the legacy Admin tier): writing probes,
/// testing them and running a cycle make the daemon reach into pods with the
/// cluster's own credentials.
async fn require_configure(pool: &DbPool, user: &User, id: &Id) -> ApiResult<()> {
    crate::access::check(pool, user, id, "configure", None).await?;
    if !crate::access::can_configure(pool, user, id).await? {
        return Err(Error::Forbidden("cluster does not allow configure".into()).into());
    }
    Ok(())
}

/// Drop workload rows and namespaces outside `scope` from a (shared, cached)
/// `workloads` answer.
fn scope_workloads(mut out: Value, scope: &NsScope) -> Value {
    if *scope == NsScope::All {
        return out;
    }
    if let Some(list) = out.get_mut("workloads").and_then(Value::as_array_mut) {
        list.retain(|w| scope.allows(w.get("namespace").and_then(Value::as_str).unwrap_or("")));
    }
    if let Some(list) = out.get_mut("namespaces").and_then(Value::as_array_mut) {
        list.retain(|n| scope.allows(n.as_str().unwrap_or("")));
    }
    // The collector's status row is cluster-wide: its pod counts cover every
    // namespace and `last_error` / a `forbidden: …` metrics-server message can
    // name pods or namespaces outside the grant (S6-306). A scoped caller keeps
    // the shape and the cycle timestamps (is the collector alive?), nothing
    // that describes the rest of the cluster.
    if let Some(status) = out.get_mut("status").and_then(Value::as_object_mut) {
        for k in ["pods_seen", "pods_scraped", "pods_failed", "cycle_ms"] {
            if status.contains_key(k) {
                status.insert(k.into(), json!(0));
            }
        }
        if status.contains_key("last_error") {
            status.insert("last_error".into(), json!(""));
        }
        if let Some(ms) = status.get_mut("metrics_server") {
            let head = ms
                .as_str()
                .and_then(|m| m.split(':').next())
                .unwrap_or("unknown")
                .trim()
                .to_string();
            *ms = json!(head);
        }
        status.insert("restricted".into(), json!(true));
    }
    out
}

fn monitor_resp(cfg: &MonitorConfig, status: Option<&K8sMonitorStatusRow>) -> Value {
    json!({ "config": cfg, "status": status, "presets": presets_out() })
}

async fn get_monitor(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Value>> {
    crate::access::check(&ctx.pool(), &user, &id, "discover", None).await?;
    let (_, cfg, status) = load(&ctx, &id).await?;
    Ok(Json(monitor_resp(&cfg, status.as_ref())))
}

async fn put_monitor(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(cfg): Json<MonitorConfig>,
) -> ApiResult<Json<Value>> {
    require_configure(&ctx.pool(), &user, &id).await?;
    let cluster = Clusters::new(&ctx).get(&id).await?;
    cfg.validate(cluster.default_namespace.as_deref())?;
    if cfg.enabled {
        let available = ctx.monitor_sink().map(|s| s.available()).unwrap_or(false);
        if !available {
            return Err(Error::Conflict(
                "monitoring needs the usage engine (embedded ClickHouse); enable it under Settings → Usage first".into(),
            )
            .into());
        }
    }
    let repo = K8sMonitorRepo::new(ctx.pool());
    let saved = repo
        .upsert_config(&probes::to_row(id.as_str(), &cfg))
        .await?;
    let _ = ctx
        .events()
        .send(otto_core::event::Event::K8sClusterUpdated {
            cluster_id: id.clone(),
            deleted: false,
        });
    audit(
        &ctx,
        &user,
        "k8s.monitor.update",
        &id,
        json!({
            "cluster": cluster.name, "enabled": cfg.enabled, "interval_secs": cfg.interval_secs,
            "probes": cfg.probes.len(), "exclusions": cfg.exclusions.len(), "transport": cfg.transport.as_str(),
        }),
    )
    .await;
    let status = repo.get_status_meta(id.as_str()).await?;
    Ok(Json(monitor_resp(
        &probes::from_row(&saved),
        status.as_ref(),
    )))
}

#[derive(Debug, Default, Deserialize)]
pub struct TestReq {
    pub ns: Option<String>,
    pub pod: Option<String>,
}

fn probe_summary(
    name: &str,
    port: u16,
    r: &scrape::ProbeResult,
    parsed: &parse::Parsed,
    failed_fields: &[String],
) -> Value {
    let samples: Vec<Value> = parsed
        .samples
        .iter()
        .take(50)
        .map(|s| json!({"metric": s.metric, "labels": s.labels, "value": s.value}))
        .collect();
    json!({
        "name": name, "ok": (200..300).contains(&r.status), "status": r.status, "ms": r.ms, "bytes": r.body.len(), "failed_fields": failed_fields, "port": port,
        "samples": samples, "sample_count": parsed.samples.len(), "labels": parsed.labels,
        "parse_errors": parsed.parse_errors, "capped": parsed.capped,
        "body_preview": otto_core::text::clip_chars(&r.body, 400),
    })
}

/// `POST /k8s/clusters/{id}/monitor/test` — one pod, every probe, parsed.
async fn test_probes(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    body: Option<Json<TestReq>>,
) -> ApiResult<Json<Value>> {
    require_configure(&ctx.pool(), &user, &id).await?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    // Both reach kubectl argv (`-n <ns>`, a snapshot key): Kubernetes names
    // only, never flag-shaped.
    crate::access::namespace(req.ns.as_deref())?;
    if let Some(pod) = req.pod.as_deref().filter(|p| !p.trim().is_empty()) {
        crate::resources::validate_name("pod", pod)?;
    }
    let (cluster, cfg, _) = load(&ctx, &id).await?;
    let namespaces = cfg.effective_namespaces(cluster.default_namespace.as_deref());
    let ns = req
        .ns
        .filter(|n| !n.trim().is_empty())
        .or_else(|| namespaces.first().cloned())
        .ok_or_else(|| Error::Invalid("namespace is required".into()))?;
    let k = kubectl_for(&ctx, &cluster).await?;
    let list = k
        .json(["get", "pods", "-n", ns.as_str(), "-o", "json"])
        .await?;
    let snap = classify::snapshot_from_pod_list(&list);
    let pod = match req.pod.filter(|p| !p.trim().is_empty()) {
        Some(name) => snap
            .get(&classify::snap_key(&ns, &name))
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("pod {ns}/{name}")))?,
        None => snap
            .values()
            .filter(|p| p.phase == "Running" && !p.deleting)
            .find(|p| {
                !is_excluded(
                    &cfg.exclusions,
                    &PodRef {
                        namespace: &p.namespace,
                        name: &p.name,
                        workload_kind: &p.workload_kind,
                        workload: &p.workload,
                        labels: &p.labels,
                    },
                )
            })
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("no running, non-excluded pod in {ns}")))?,
    };

    let metrics_server = if !cfg.metrics_server {
        "disabled".to_string()
    } else {
        match resources::pod_metrics(&k, Some(&ns)).await {
            Ok(_) => "ok".to_string(),
            Err(Error::Forbidden(m)) => format!("forbidden: {m}"),
            Err(_) => "absent".to_string(),
        }
    };

    if cfg.probes.is_empty() || cfg.transport == probes::Transport::None {
        return Ok(Json(json!({
            "namespace": pod.namespace, "pod": pod.name, "workload": pod.workload,
            "transport": scrape::TransportUsed::None.as_str(), "metrics_server": metrics_server, "probes": [],
        })));
    }

    let probe0 = &cfg.probes[0];
    let sample = ScrapeTarget {
        namespace: pod.namespace.clone(),
        pod: pod.name.clone(),
        port: probe0.port.or(pod.first_port).unwrap_or(80),
    };
    let transport = scrape::pick_transport(&k, cfg.transport, &sample, &probe0.path).await;

    let mut out: Vec<Value> = Vec::new();
    if transport == scrape::TransportUsed::None {
        for probe in &cfg.probes {
            out.push(json!({
                "name": probe.name,
                "ok": false,
                "port": probe.port.or(pod.first_port),
                "error": "skipped: cluster RBAC denies pods/proxy and pods/portforward (API + metrics-server monitoring still works)",
            }));
        }
        return Ok(Json(json!({
            "namespace": pod.namespace, "pod": pod.name, "workload": pod.workload,
            "transport": transport.as_str(), "metrics_server": metrics_server, "probes": out,
        })));
    }

    let (by_port, unresolved) = scrape::group_by_port(&cfg.probes, pod.first_port);
    for name in unresolved {
        out.push(json!({"name": name, "ok": false, "error": "no port: the probe has none and the container declares none"}));
    }
    let port_batches = if by_port.len() <= 1 {
        let mut batches = Vec::with_capacity(by_port.len());
        for (port, probes) in by_port {
            let target = ScrapeTarget {
                namespace: pod.namespace.clone(),
                pod: pod.name.clone(),
                port,
            };
            let results = scrape::fetch(&k, transport, &target, &probes).await;
            batches.push((port, probes, results));
        }
        batches
    } else {
        let k_ref = &k;
        futures_util::future::join_all(by_port.into_iter().map(|(port, probes)| {
            let namespace = pod.namespace.clone();
            let pod_name = pod.name.clone();
            async move {
                let target = ScrapeTarget {
                    namespace,
                    pod: pod_name,
                    port,
                };
                let results = scrape::fetch(k_ref, transport, &target, &probes).await;
                (port, probes, results)
            }
        }))
        .await
    };
    for (port, probes, results) in port_batches {
        for (probe, res) in probes.iter().zip(results) {
            match res {
                Ok(r) => {
                    let mut failed_fields = Vec::new();
                    let parsed = match probe.format {
                        ProbeFormat::Prometheus => parse::parse_prometheus(
                            &r.body,
                            &probe.include,
                            &probe.exclude,
                            cfg.series_cap as usize,
                        ),
                        ProbeFormat::Json => {
                            parse::parse_json_report(&r.body, &probe.mappings, |field| {
                                failed_fields.push(field.to_string())
                            })
                        }
                        ProbeFormat::Health => parse::parse_health(r.status),
                    };
                    out.push(probe_summary(
                        &probe.name,
                        port,
                        &r,
                        &parsed,
                        &failed_fields,
                    ));
                }
                Err(e) => {
                    if matches!(e, Error::Internal(_)) {
                        tracing::error!(probe = %probe.name, error = %e, "k8s probe internal error");
                    }
                    out.push(
                        json!({"name": probe.name, "ok": false, "port": port, "error": e.public_message()}),
                    );
                }
            }
        }
    }
    Ok(Json(json!({
        "namespace": pod.namespace, "pod": pod.name, "workload": pod.workload,
        "transport": transport.as_str(), "metrics_server": metrics_server, "probes": out,
    })))
}

/// `POST /k8s/clusters/{id}/monitor/run` — one cycle inline.
async fn run_now(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<K8sMonitorStatusRow>> {
    require_configure(&ctx.pool(), &user, &id).await?;
    let (cluster, cfg, status) = load(&ctx, &id).await?;
    cfg.validate(cluster.default_namespace.as_deref())?;
    let sink = ctx
        .monitor_sink()
        .filter(|s| s.available())
        .ok_or_else(|| Error::Conflict("usage engine (ClickHouse) is not available".into()))?;
    super::schema::ensure(sink.as_ref(), cfg.retention_days).await?;
    let repo = K8sMonitorRepo::new(ctx.pool());
    let prev = snapshot_of(&repo, &id, status.as_ref()).await;
    let prev_at = status
        .as_ref()
        .and_then(|s| s.last_cycle_at.as_deref())
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&Utc));
    let out = collector::run_cycle(&ctx, &cluster, &cfg, &prev, prev_at, sink.as_ref()).await;
    collector::persist_outcome(&repo, &out).await?;
    Ok(Json(out.status))
}

// ---------------------------------------------------------------------------
// Dashboard reads
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct WindowQuery {
    pub window: Option<String>,
    pub ns: Option<String>,
}

/// The cluster's typed snapshot for `status`'s cycle — published by the
/// collector, else parsed once off the runtime (K3). Empty without a status.
async fn snapshot_of(
    repo: &K8sMonitorRepo,
    id: &Id,
    status: Option<&K8sMonitorStatusRow>,
) -> Arc<Snapshot> {
    match status {
        Some(st) => latest::load(repo, id.as_str(), st.last_cycle_at.as_deref()).await,
        None => Arc::new(Snapshot::new()),
    }
}

fn check_ident(name: &str, v: Option<&str>) -> ApiResult<()> {
    if let Some(v) = v.filter(|v| !v.is_empty()) {
        if !queries::ident_ok(v) {
            return Err(Error::Invalid(format!("bad {name}")).into());
        }
    }
    Ok(())
}

/// `healthy` | `degraded` | `incident` | `off` | `unknown`.
pub fn health_badge(
    enabled: bool,
    status: Option<&K8sMonitorStatusRow>,
    stats: &[WorkloadStat],
    pods: &Value,
) -> &'static str {
    if !enabled {
        return "off";
    }
    let Some(st) = status else { return "unknown" };

    let unplanned: u32 = stats.iter().map(|s| s.restarts.total()).sum();
    let oom_crash: u32 = stats
        .iter()
        .map(|s| s.restarts.oom + s.restarts.crash)
        .sum();
    let (mem, err, lat) = health::outliers(stats);
    let failed = pods.get("failed").and_then(Value::as_u64).unwrap_or(0);
    let crashloop = pods.get("crashloop").and_then(Value::as_u64).unwrap_or(0);
    if crashloop > 0 || failed > 0 || (oom_crash > 0 && !err.is_empty()) {
        return "incident";
    }
    let scrape_fail =
        st.pods_failed > 0 && st.pods_failed * 5 >= (st.pods_scraped + st.pods_failed).max(1);
    if unplanned > 0 || !mem.is_empty() || !err.is_empty() || !lat.is_empty() || scrape_fail {
        return "degraded";
    }
    if stats.iter().any(|s| s.probe_failures > 0) || !st.last_error.is_empty() {
        return "degraded";
    }
    if st.last_ok_at.is_none()
        || stats.is_empty()
        || stats.iter().any(|s| s.mem_sampled < s.pods)
        || stats.iter().any(|s| {
            s.pods_detail
                .iter()
                .any(|p| p.metrics_observed == Some(false))
        })
        || st.metrics_server.starts_with("forbidden")
    {
        return "unknown";
    }
    "healthy"
}

fn pods_json(snap: &Snapshot) -> Value {
    let mut running = 0u64;
    let mut pending = 0u64;
    let mut failed = 0u64;
    let mut crashloop = 0u64;
    for p in snap.values() {
        match p.phase.as_str() {
            "Running" => running += 1,
            "Pending" => pending += 1,
            "Failed" => failed += 1,
            _ => {}
        }
        if p.containers
            .values()
            .any(|c| c.waiting_reason == "CrashLoopBackOff")
        {
            crashloop += 1;
        }
    }
    json!({"running": running, "pending": pending, "failed": failed, "crashloop": crashloop, "total": snap.len()})
}

/// `GET /k8s/monitor/overview?window=` — one row per registered cluster.
async fn overview(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<WindowQuery>,
) -> ApiResult<Json<Vec<Value>>> {
    let window_label = q.window.clone().unwrap_or_else(|| "24h".into());
    let window = queries::parse_window(&window_label)?;
    let repo = K8sMonitorRepo::new(ctx.pool());
    let sink = ctx.monitor_sink();
    // Clusters in parallel (each cold row is ~5 ClickHouse queries), order
    // preserved (K3).
    // Per caller (S6-05): undiscoverable clusters are left out; a cluster
    // without cluster-wide `metrics` gets a stub row (no pod / workload /
    // error figures) — the cached full row is cluster-wide data.
    let pool = ctx.pool();
    let ev = crate::access::Evaluator::load(&pool, &user).await?;
    let (clusters, scopes) = clusters_with_scopes(&ev, &pool).await?;
    let mut visible = Vec::new();
    for cluster in clusters {
        if let Some(scope) = scopes.get(&cluster.id) {
            visible.push((cluster, *scope == NsScope::All));
        }
    }
    let rows: Vec<ApiResult<Value>> = stream::iter(visible)
        .map(|(cluster, full)| {
            let (repo, sink, window_label) = (&repo, &sink, window_label.as_str());
            async move {
                if full {
                    overview_row(repo, sink.as_ref(), cluster, window_label, window).await
                } else {
                    overview_stub(repo, cluster, window_label).await
                }
            }
        })
        .buffered(OVERVIEW_CONCURRENCY)
        .collect()
        .await;
    Ok(Json(rows.into_iter().collect::<ApiResult<Vec<Value>>>()?))
}

/// Clusters computed at once by `/k8s/monitor/overview`.
const OVERVIEW_CONCURRENCY: usize = 4;

/// The overview row for a cluster the caller may see but not read
/// cluster-wide: identity + whether monitoring is on, no figures.
async fn overview_stub(
    repo: &K8sMonitorRepo,
    cluster: K8sCluster,
    window_label: &str,
) -> ApiResult<Value> {
    let cfg = repo
        .get_config(cluster.id.as_str())
        .await?
        .map(|r| probes::from_row(&r))
        .unwrap_or_default();
    Ok(json!({
        "cluster": {"id": cluster.id, "name": cluster.name, "environment": cluster.environment, "color": cluster.color},
        "enabled": cfg.enabled,
        "interval_secs": cfg.interval_secs,
        "status": Value::Null,
        "health": "unknown",
        "window": window_label,
        "pods": {"running": 0, "pending": 0, "failed": 0, "crashloop": 0, "total": 0},
        "restarts": health::RestartCounts::default(),
        "churn": 0,
        "mem": {"used": 0.0, "limit": 0.0, "pct": 0.0},
        "rps": 0.0,
        "err_pct": 0.0,
        "drift": [],
        "workloads": 0,
        "restricted": true,
    }))
}

/// One overview row: cache-keyed on the cluster's last cycle, single-flight.
async fn overview_row(
    repo: &K8sMonitorRepo,
    sink: Option<&Arc<dyn crate::MonitorSink>>,
    cluster: K8sCluster,
    window_label: &str,
    window: chrono::Duration,
) -> ApiResult<Value> {
    {
        let cfg = repo
            .get_config(cluster.id.as_str())
            .await?
            .map(|r| probes::from_row(&r))
            .unwrap_or_default();
        let status = repo.get_status_meta(cluster.id.as_str()).await?;
        let ck = format!("ov:{}:{}", cluster.id, window_label);
        let cycle = cycle_key(status.as_ref());
        if let Some(v) = cache::get(&ck, &cycle) {
            return Ok(v);
        }
        let _flight = cache::flight(&ck).await;
        if let Some(v) = cache::get(&ck, &cycle) {
            return Ok(v);
        }
        let snap = snapshot_of(repo, &cluster.id, status.as_ref()).await;
        let pods = pods_json(&snap);
        let stats: Vec<WorkloadStat> = match (sink, cfg.enabled, status.as_ref()) {
            (Some(s), true, Some(_)) if s.available() => {
                health::workload_stats(s.as_ref(), cluster.id.as_str(), &snap, None, window)
                    .await
                    .unwrap_or_default()
            }
            _ => vec![],
        };
        let mut restarts = health::RestartCounts::default();
        let mut churn = 0u32;
        let mut mem_used = 0.0;
        let mut mem_limit = 0.0;
        let mut rps = 0.0;
        let mut err_rps = 0.0;
        let mut drift = Vec::new();
        for s in &stats {
            restarts.oom += s.restarts.oom;
            restarts.crash += s.restarts.crash;
            restarts.probe += s.restarts.probe;
            restarts.unknown += s.restarts.unknown;
            churn += s.churn_planned;
            for pod in &s.pods_detail {
                if pod.memory_observed && pod.mem_limit > 0.0 {
                    mem_used += pod.mem_bytes;
                    mem_limit += pod.mem_limit;
                }
            }
            rps += s.rps;
            err_rps += s.rps * s.err_pct / 100.0;
            if s.versions.len() > 1 {
                drift.push(json!({"workload": s.workload, "versions": s.versions}));
            }
        }
        let badge = health_badge(cfg.enabled, status.as_ref(), &stats, &pods);
        let row = json!({
            "cluster": {"id": cluster.id, "name": cluster.name, "environment": cluster.environment, "color": cluster.color},
            "enabled": cfg.enabled,
            "interval_secs": cfg.interval_secs,
            "status": status,
            "health": badge,
            "coverage": health::coverage(&stats),
            "window": window_label,
            "pods": pods,
            "restarts": restarts,
            "churn": churn,
            "mem": {"used": mem_used, "limit": mem_limit, "pct": if mem_limit > 0.0 { 100.0 * mem_used / mem_limit } else { 0.0 }},
            "rps": rps,
            "err_pct": if rps > 0.0 { 100.0 * err_rps / rps } else { 0.0 },
            "drift": drift,
            "workloads": stats.len(),
        });
        cache::put(ck, &cycle, &row);
        Ok(row)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MaintenanceRequest {
    target: maintenance::Target,
    mute: bool,
}

/// A signed-in person's own dashboard and watchdog. The monitor, raw events
/// and other users' alert streams are never changed.
async fn set_maintenance(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<MaintenanceRequest>,
) -> ApiResult<Json<Value>> {
    if otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(
            "Only a signed-in person may change maintenance windows".into(),
        )
        .into());
    }
    let target = req.target;
    resources::validate_name("namespace", &target.namespace)?;
    resources::validate_name("workload", &target.workload)?;
    resources::validate_name("kind", &target.kind)?;
    require_metrics(&ctx.pool(), &user, &id, Some(&target.namespace)).await?;
    let (_, _, status) = load(&ctx, &id).await?;
    if req.mute {
        let snap = snapshot_of(&K8sMonitorRepo::new(ctx.pool()), &id, status.as_ref()).await;
        if !target.verified(&snap) {
            return Err(Error::Conflict(
                "No unambiguous workload in the latest snapshot. Refresh before muting.".into(),
            )
            .into());
        }
    }
    let until = maintenance::update(
        user.id.as_str(),
        id.as_str(),
        target.clone(),
        req.mute,
        Utc::now().timestamp(),
    )?;
    let reply = json!({"target":target,"maintenance_until":until});
    audit(&ctx, &user, "k8s.monitor.maintenance", &id, reply.clone()).await;
    Ok(Json(reply))
}

/// `GET /k8s/clusters/{id}/monitor/workloads?window=&ns=`.
async fn workloads(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<WindowQuery>,
) -> ApiResult<Json<Value>> {
    let scope = require_metrics(&ctx.pool(), &user, &id, q.ns.as_deref()).await?;
    let window_label = q.window.clone().unwrap_or_else(|| "1h".into());
    let window = queries::parse_window(&window_label)?;
    check_ident("ns", q.ns.as_deref())?;
    let (cluster, cfg, status) = load(&ctx, &id).await?;
    let mut windows = maintenance::active(user.id.as_str(), id.as_str(), Utc::now().timestamp());
    if !windows.is_empty() {
        let snap = snapshot_of(&K8sMonitorRepo::new(ctx.pool()), &id, status.as_ref()).await;
        windows.retain(|w| scope.allows(&w.target.namespace) && w.target.verified(&snap));
    }
    let present = |v| maintenance::annotate(scope_workloads(v, &scope), &windows);
    let ck = format!(
        "wl:{}:{}:{}",
        cluster.id,
        window_label,
        q.ns.as_deref().unwrap_or("")
    );
    // The cached answer is cluster-wide; the caller's scope is applied on
    // the way out, hit or miss.
    let cycle = cycle_key(status.as_ref());
    if let Some(v) = cache::get(&ck, &cycle) {
        return Ok(Json(present(v)));
    }
    let _flight = cache::flight(&ck).await;
    if let Some(v) = cache::get(&ck, &cycle) {
        return Ok(Json(present(v)));
    }
    let sink = ctx
        .monitor_sink()
        .filter(|s| s.available())
        .ok_or_else(|| Error::Conflict("usage engine (ClickHouse) is not available".into()))?;
    let snap = snapshot_of(&K8sMonitorRepo::new(ctx.pool()), &id, status.as_ref()).await;
    // Every namespace in the snapshot — independent of the `ns` filter, so the
    // picker keeps its full list while one namespace is selected.
    let mut all_namespaces: Vec<String> = snap.values().map(|p| p.namespace.clone()).collect();
    all_namespaces.sort();
    all_namespaces.dedup();
    let ns = q.ns.as_deref().filter(|n| !n.is_empty());
    // Sparklines: memory + rps per workload, ~40 buckets — but never finer
    // than 3 collection cycles (a bucket with one cycle draws a sawtooth),
    // and whole hours from a day up (the hour tier). Run concurrently with
    // `workload_stats` via `tokio::try_join!`.
    let step = queries::wide_step(
        ((window.num_seconds() / 40).clamp(30, 3600) as u32)
            .max(cfg.interval_secs.saturating_mul(3)),
        window.num_seconds(),
    );
    let span = queries::WSpan::plan(queries::now_secs(), window.num_seconds(), 0, Some(step));
    let spark_sql = queries::wide_spark_in(&span, cluster.id.as_str(), ns, step);
    let (mut stats, spark_rows) = tokio::try_join!(
        health::workload_stats(sink.as_ref(), cluster.id.as_str(), &snap, ns, window),
        async { Ok::<_, Error>(sink.query_rows(&spark_sql).await.unwrap_or_default()) },
    )?;
    stats.sort_by(|a, b| a.workload.cmp(&b.workload));

    type SparkKey = (String, String);
    let mut spark_mem: std::collections::BTreeMap<SparkKey, Vec<f64>> = Default::default();
    let mut spark_rps: std::collections::BTreeMap<SparkKey, Vec<f64>> = Default::default();
    for r in spark_rows {
        let k: SparkKey = (str_field(&r, "namespace"), str_field(&r, "workload"));
        spark_mem.entry(k.clone()).or_default().push(num(&r, "mem"));
        spark_rps.entry(k).or_default().push(num(&r, "rps"));
    }
    let rows: Vec<Value> = stats
        .into_iter()
        .map(|s| {
            let k: SparkKey = (s.namespace.clone(), s.workload.clone());
            let mut v = serde_json::to_value(&s).unwrap_or_default();
            v["spark"] = json!({
                "mem": spark_mem.get(&k).cloned().unwrap_or_default(),
                "rps": spark_rps.get(&k).cloned().unwrap_or_default(),
            });
            v
        })
        .collect();
    let out = json!({
        "window": window_label, "step_secs": step, "enabled": cfg.enabled, "status": status,
        "namespaces": all_namespaces, "workloads": rows,
    });
    cache::put(ck, &cycle, &out);
    Ok(Json(present(out)))
}

fn str_field(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn num(v: &Value, k: &str) -> f64 {
    v.get(k)
        .and_then(|x| {
            x.as_f64()
                .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0.0)
}

#[derive(Debug, Default, Deserialize)]
pub struct SeriesQuery {
    pub metric: String,
    pub workload: Option<String>,
    pub pod: Option<String>,
    pub window: Option<String>,
    pub step: Option<u32>,
    /// Limit to one namespace (also the only way a namespace-scoped caller
    /// narrows below its whole grant).
    pub ns: Option<String>,
}

/// `GET /k8s/clusters/{id}/monitor/series?metric=&workload=&pod=&window=&step=`.
async fn series(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<SeriesQuery>,
) -> ApiResult<Json<Value>> {
    let scope = require_metrics(&ctx.pool(), &user, &id, q.ns.as_deref()).await?;
    let namespaces = match q.ns.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => Some(vec![n.to_string()]),
        None => scope.namespaces(),
    };
    let window = queries::parse_window(q.window.as_deref().unwrap_or("1h"))?;
    check_ident("metric", Some(q.metric.as_str()))?;
    if q.metric.is_empty() {
        return Err(Error::Invalid("metric is required".into()).into());
    }
    check_ident("workload", q.workload.as_deref())?;
    check_ident("pod", q.pod.as_deref())?;
    let (cluster, cfg, _) = load(&ctx, &id).await?;
    let sink = ctx
        .monitor_sink()
        .filter(|s| s.available())
        .ok_or_else(|| Error::Conflict("usage engine (ClickHouse) is not available".into()))?;
    // Same rule as the sparklines: a bucket must span ≥ 3 cycles.
    let step = queries::chart_step(
        q.step
            .unwrap_or_else(|| (window.num_seconds() / 120).clamp(10, 3600) as u32)
            .max(cfg.interval_secs.saturating_mul(3))
            .clamp(10, 86_400),
        window.num_seconds(),
    );
    let counter = queries::is_counter(&q.metric);
    let sql = queries::series_sql_in_namespaces(
        cluster.id.as_str(),
        namespaces.as_deref(),
        &q.metric,
        q.workload.as_deref(),
        q.pod.as_deref(),
        window,
        step,
        counter,
    );
    let points: Vec<Value> = sink
        .query_rows(&sql)
        .await?
        .into_iter()
        .map(|r| json!({"t": r.get("t").cloned().unwrap_or(Value::Null), "v": num(&r, "v")}))
        .collect();
    Ok(Json(json!({
        "metric": q.metric, "kind": if counter { "rate" } else { "gauge" }, "step_secs": step, "points": points,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct EventsQuery {
    pub window: Option<String>,
    pub class: Option<String>,
    pub workload: Option<String>,
    pub limit: Option<u32>,
    pub ns: Option<String>,
}

/// `GET /k8s/clusters/{id}/monitor/events?window=&class=&workload=&limit=`.
async fn events(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<EventsQuery>,
) -> ApiResult<Json<Vec<Value>>> {
    let scope = require_metrics(&ctx.pool(), &user, &id, q.ns.as_deref()).await?;
    let namespaces = match q.ns.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => Some(vec![n.to_string()]),
        None => scope.namespaces(),
    };
    let window = queries::parse_window(q.window.as_deref().unwrap_or("24h"))?;
    check_ident("class", q.class.as_deref())?;
    check_ident("workload", q.workload.as_deref())?;
    let cluster = Clusters::new(&ctx).get(&id).await?;
    let sink = ctx
        .monitor_sink()
        .filter(|s| s.available())
        .ok_or_else(|| Error::Conflict("usage engine (ClickHouse) is not available".into()))?;
    let sql = queries::events_sql_in_namespaces(
        cluster.id.as_str(),
        namespaces.as_deref(),
        window,
        q.class.as_deref(),
        q.workload.as_deref(),
        q.limit.unwrap_or(200),
    );
    let rows: Vec<Value> = sink
        .query_rows(&sql)
        .await?
        .into_iter()
        .map(|mut r| {
            if let Some(d) = r.get("detail").and_then(Value::as_str) {
                let parsed: Value = serde_json::from_str(d).unwrap_or(Value::Null);
                r["detail"] = parsed;
            }
            r
        })
        .collect();
    Ok(Json(rows))
}

/// `GET /k8s/clusters/{id}/monitor/health?window=` — the `k8s_health` payload.
async fn health_digest(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<WindowQuery>,
) -> ApiResult<Json<Value>> {
    // Per-cluster resource grant, like every other cluster read: this digest
    // is what the `k8s_health` agent tool returns (pod names, restarts,
    // memory), so the feature grant alone must not reach a cluster the
    // caller was never given.
    // The digest is cluster-wide (every namespace's pods), so it needs
    // `metrics` on the whole cluster (S6-05), not just `discover`.
    if require_metrics(&ctx.pool(), &user, &id, None).await? != NsScope::All {
        return Err(Error::Forbidden(
            "the health digest needs metrics on the whole cluster".into(),
        )
        .into());
    }
    let label = q.window.clone().unwrap_or_else(|| "1h".into());
    let window = queries::parse_window(&label)?;
    let (cluster, cfg, status) = load(&ctx, &id).await?;
    let status = status.unwrap_or_else(|| K8sMonitorStatusRow::empty(cluster.id.as_str()));
    let Some(sink) = ctx.monitor_sink().filter(|s| s.available()) else {
        return Ok(Json(json!({
            "cluster": cluster.name, "cluster_id": cluster.id, "window": label,
            "collector": {"enabled": cfg.enabled, "ok": false, "error": "usage engine (ClickHouse) is not available"},
        })));
    };
    if !cfg.enabled {
        return Ok(Json(json!({
            "cluster": cluster.name, "cluster_id": cluster.id, "window": label,
            "collector": {"enabled": false, "ok": false, "error": "monitoring is disabled for this cluster"},
        })));
    }
    let mut windows = maintenance::active(user.id.as_str(), id.as_str(), Utc::now().timestamp());
    let ck = format!("hd:{}:{}", cluster.id, label);
    let cycle = status.last_cycle_at.clone().unwrap_or_default();
    // A personal mute must neither reuse nor populate the shared digest.
    let _flight = if windows.is_empty() {
        if let Some(v) = cache::get(&ck, &cycle) {
            return Ok(Json(v));
        }
        let guard = cache::flight(&ck).await;
        if let Some(v) = cache::get(&ck, &cycle) {
            return Ok(Json(v));
        }
        Some(guard)
    } else {
        None
    };
    let snap = latest::load(
        &K8sMonitorRepo::new(ctx.pool()),
        cluster.id.as_str(),
        status.last_cycle_at.as_deref(),
    )
    .await;
    windows.retain(|w| w.target.verified(&snap));
    let v = health::health(
        sink.as_ref(),
        &cluster,
        &status,
        &snap,
        &windows,
        window,
        &label,
    )
    .await?;
    if windows.is_empty() {
        cache::put(ck, &cycle, &v);
    }
    Ok(Json(v))
}

#[cfg(test)]
mod observation_tests {
    use super::*;

    #[test]
    fn test_probes_reports_full_utf8_bytes_even_when_preview_is_shorter() {
        let r = scrape::ProbeResult {
            body: "é".repeat(500),
            status: 200,
            ms: 73,
            probe: "preview".into(),
        };
        let row = probe_summary("preview", 8080, &r, &parse::Parsed::default(), &[]);
        assert_eq!(row["bytes"], 1000);
        assert_eq!(row["ms"], 73);
        assert!(row["body_preview"].as_str().unwrap().chars().count() < 500);
    }

    #[test]
    fn denied_namespace_does_not_hide_a_failed_probe_or_claim_full_coverage() {
        let mut status = K8sMonitorStatusRow::empty("alpha");
        status.last_ok_at = Some("2026-11-30T01:00:00Z".into());
        status.metrics_server = "forbidden: cluster RBAC".into();
        let mut rows = [
            WorkloadStat {
                namespace: "shop".into(),
                workload: "api".into(),
                pods: 1,
                mem_sampled: 1,
                metrics_sampled: 1,
                probe_sampled: 1,
                ..WorkloadStat::default()
            },
            WorkloadStat {
                namespace: "ops".into(),
                workload: "api".into(),
                pods: 1,
                probe_sampled: 1,
                probe_failures: 1,
                ..WorkloadStat::default()
            },
        ];
        let pods = json!({"total":2});
        assert_eq!(
            health::coverage(&rows),
            json!({"pods":2,"memory":1,"metrics_server":1,"probes":2,"failed_probes":1})
        );
        assert_eq!(health_badge(true, Some(&status), &rows, &pods), "degraded");
        rows[1].probe_failures = 0;
        assert_eq!(health_badge(true, Some(&status), &rows, &pods), "unknown");
        status.metrics_server = "ok".into();
        rows[1].mem_sampled = 1;
        assert_eq!(health_badge(true, Some(&status), &rows, &pods), "healthy");
    }
}
