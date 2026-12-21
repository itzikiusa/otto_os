//! The collector: one cycle = sweep pods → events → metrics-server → pick
//! transport → scrape probes → classify restarts → write ClickHouse → status
//! (spec "Collector cycle"), and the per-cluster loop that repeats it every
//! `interval_secs` with exponential back-off on kubectl failures.
//!
//! Nothing here holds a lock while scraping; the loop is the only writer of
//! its cluster's status row, and the scheduler guarantees one loop per
//! cluster.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::stream::{self, StreamExt};
use otto_core::api::AuditLogQuery;
use otto_core::event::Event;
use otto_core::{Error, Id};
use otto_state::{AuditRepo, K8sCluster, K8sMonitorRepo, K8sMonitorStatusRow};
use serde_json::{json, Value};

use super::classify::{self, ActionHint, Classified, EventHint, PodSnap, Snapshot};
use super::gateway::{self, KubeProxy};
use super::parse::{self, Parsed, Sample};
use super::probes::{self, is_excluded, MonitorConfig, PodRef, ProbeFormat, Transport};
use super::schema;
use super::scrape::{self, ScrapeTarget, TransportUsed};
use super::wide;
use crate::cli::Kubectl;
use crate::clusters::{kubectl_for, Clusters};
use crate::resources::{self, arr, s};
use crate::{K8sCtx, MonitorSink};

/// Per-pod status series written every cycle from the sweep alone.
pub const STATUS_METRICS: [&str; 6] = [
    "restarts_total",
    "ready",
    "phase_running",
    "mem_limit_bytes",
    "cpu_request_millis",
    "pod_age_seconds",
];

/// Event reasons kept from `kubectl get events` (spec step 2).
const EVENT_REASONS: [&str; 11] = [
    "OOMKilling",
    "Killing",
    "Unhealthy",
    "BackOff",
    "Evicted",
    "Preempted",
    "DisruptionTarget",
    "ScalingReplicaSet",
    "SuccessfulCreate",
    "SuccessfulDelete",
    "FailedScheduling",
];

/// kubectl lists in flight at once per cycle (pods and metrics-server).
const SWEEP_CONCURRENCY: usize = 4;
/// Event watches wait mostly idle on the API server; run them in a wider
/// concurrent wave overlapped with pod scraping (M03).
const EVENT_WATCH_CONCURRENCY: usize = 16;
/// Flush NDJSON batches to ClickHouse incrementally once a table buffer reaches
/// this byte cap so large clusters don't retain the whole cycle's payloads in
/// memory (M04).
const NDJSON_FLUSH_BYTES: usize = 512 * 1024;

/// Parse kubectl JSON and reduce it with `f` on the blocking pool (a 5k-pod
/// list is ~120 ms of `serde_json::Value` parsing — never on a runtime worker).
async fn parse_off_runtime<T: Send + 'static>(
    stdout: String,
    f: impl FnOnce(Value) -> T + Send + 'static,
) -> otto_core::Result<T> {
    tokio::task::spawn_blocking(move || crate::cli::parse_json(&stdout).map(f))
        .await
        .map_err(|e| Error::Internal(format!("k8s monitor parse task: {e}")))?
}

/// One namespace's pod list reduced to its snapshot on the blocking pool,
/// typed to the fields the snapshot reads (no whole-list `Value`).
async fn pod_snapshot_off_runtime(stdout: String) -> otto_core::Result<Snapshot> {
    tokio::task::spawn_blocking(move || {
        classify::snapshot_from_pod_json(&stdout)
            .map_err(|e| Error::Upstream(format!("kubectl returned invalid JSON: {e}")))
    })
    .await
    .map_err(|e| Error::Internal(format!("k8s monitor parse task: {e}")))?
}

/// Persist a cycle's status, rewriting the (large) snapshot column only when
/// `cur` (this cycle's typed snapshot; `None` = the cycle never got one, keep
/// what is stored) differs from `baseline` — what this loop last stored. The
/// comparison is typed and the serialisation runs on the blocking pool
/// straight to text: no `Value` round-trip per cycle (perf K4). Returns
/// whether the snapshot was written.
async fn store_status(
    repo: &K8sMonitorRepo,
    status: &K8sMonitorStatusRow,
    cur: Option<&Arc<Snapshot>>,
    baseline: Option<&Arc<Snapshot>>,
) -> otto_core::Result<bool> {
    let changed = match (cur, baseline) {
        (None, _) => None,
        (Some(c), Some(b)) if Arc::ptr_eq(c, b) || **c == **b => None,
        (Some(c), _) => Some(c.clone()),
    };
    match changed {
        None => {
            repo.upsert_status_keep_snapshot(status).await?;
            Ok(false)
        }
        Some(snap) => {
            let raw = tokio::task::spawn_blocking(move || {
                serde_json::to_string(&*snap).unwrap_or_else(|_| "{}".into())
            })
            .await
            .map_err(|e| Error::Internal(format!("k8s monitor snapshot task: {e}")))?;
            repo.upsert_status_with_snapshot_str(status, &raw).await?;
            Ok(true)
        }
    }
}

/// Persist a one-off cycle's outcome (the "Run now" route) and publish its
/// snapshot for the dashboards.
pub async fn persist_outcome(repo: &K8sMonitorRepo, out: &CycleOutcome) -> otto_core::Result<()> {
    let cur = out.snapshot.clone().map(Arc::new);
    store_status(repo, &out.status, cur.as_ref(), None).await?;
    if let Some(snap) = cur {
        super::latest::publish(
            &out.status.cluster_id,
            out.status.last_cycle_at.clone(),
            snap,
        );
    }
    Ok(())
}

/// Re-sniff a cached `Auto` transport decision at least this often.
const TRANSPORT_TTL: Duration = Duration::from_secs(3600);
/// Status series (restarts, ready, phase, limits) are written when they change
/// and for every pod at least this often (perf K8: they were 6 rows per pod
/// per cycle into the narrow table, read only by the generic series picker).
const STATUS_HEARTBEAT: Duration = Duration::from_secs(15 * 60);
/// A watch-based incremental events read holds the request this long.
const EVENTS_WATCH_SECS: u64 = 1;

/// A cached transport decision.
#[derive(Debug, Clone, Copy)]
struct CachedTransport {
    used: TransportUsed,
    want: Transport,
    at: Instant,
}

/// What the per-cluster loop keeps across cycles: the `kubectl proxy`
/// gateway, the transport decision (perf K1), the port-forward pool, the
/// per-namespace events `resourceVersion` (incremental reads, K5) and when
/// status series were last written in full (K8).
#[derive(Default)]
pub struct LoopState {
    pub gateway: Option<KubeProxy>,
    /// Per-namespace `Auto` transport decision so RBAC denial in one namespace
    /// never suppresses pod probes in another namespace where proxy or
    /// port-forward is permitted.
    transport: std::collections::HashMap<String, CachedTransport>,
    pub forwards: scrape::ForwardPool,
    event_rv: std::collections::HashMap<String, String>,
    status_full_at: Option<Instant>,
}

/// The cached `Auto` decision for `ns` when it is still valid for `want`
/// (field-level helpers: the gateway borrow of the same `LoopState` is live meanwhile).
fn cached_transport(
    map: &std::collections::HashMap<String, CachedTransport>,
    ns: &str,
    want: Transport,
    now: Instant,
) -> Option<TransportUsed> {
    map.get(ns)
        .filter(|c| c.want == want && now.duration_since(c.at) < TRANSPORT_TTL)
        .map(|c| c.used)
}

fn remember_transport(
    map: &mut std::collections::HashMap<String, CachedTransport>,
    ns: &str,
    want: Transport,
    used: TransportUsed,
    now: Instant,
) {
    map.insert(
        ns.to_string(),
        CachedTransport {
            used,
            want,
            at: now,
        },
    );
}

/// Back-off ceiling after consecutive kubectl failures.
const MAX_BACKOFF: Duration = Duration::from_secs(900);
/// How often a cluster whose retention is shorter than the table TTL trims its
/// old rows (a lightweight DELETE is a ClickHouse mutation; per cycle it was
/// 2 × 1,440 mutations a day per cluster — r3-08-03).
const PURGE_EVERY: Duration = Duration::from_secs(24 * 3600);

pub struct CycleOutcome {
    pub status: K8sMonitorStatusRow,
    /// This cycle's typed pod snapshot; `None` when the cycle failed before
    /// the sweep finished (the stored one stays the baseline).
    pub snapshot: Option<Snapshot>,
    pub samples_written: usize,
    pub events_written: usize,
    /// The cluster could not be reached at all (kubectl failed on the sweep);
    /// the loop backs off on this.
    pub unreachable: bool,
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Typed row for `k8s_samples` NDJSON (avoids building a `serde_json::Value`
/// DOM tree per sample).
#[derive(serde::Serialize)]
struct SampleRow<'a> {
    ts: &'a str,
    cluster_id: &'a str,
    namespace: &'a str,
    workload_kind: &'a str,
    workload: &'a str,
    pod: &'a str,
    container: &'a str,
    metric: &'a str,
    labels: MergedLabels<'a>,
    value: f64,
}

/// Zero-allocation merged-map serializer: emits `extra` entries overridden by
/// `sample` entries without cloning either `BTreeMap` into a fresh map.
struct MergedLabels<'a> {
    extra: &'a BTreeMap<String, String>,
    sample: &'a BTreeMap<String, String>,
}

impl serde::Serialize for MergedLabels<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        for (k, v) in self.extra {
            if !self.sample.contains_key(k) {
                map.serialize_entry(k, v)?;
            }
        }
        for (k, v) in self.sample {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

/// Append one NDJSON line per sample for `k8s_samples` directly into `buf`.
pub fn samples_ndjson_into<'a>(
    buf: &mut Vec<u8>,
    cluster_id: &str,
    at: DateTime<Utc>,
    pod: &PodSnap,
    container: &str,
    samples: impl IntoIterator<Item = &'a Sample>,
    extra_labels: &BTreeMap<String, String>,
) {
    let iter = samples.into_iter();
    let (lower, _) = iter.size_hint();
    buf.reserve(lower.saturating_mul(180));
    let at = ts(at);
    for smp in iter {
        let row = SampleRow {
            ts: &at,
            cluster_id,
            namespace: &pod.namespace,
            workload_kind: &pod.workload_kind,
            workload: &pod.workload,
            pod: &pod.name,
            container,
            metric: &smp.metric,
            labels: MergedLabels {
                extra: extra_labels,
                sample: &smp.labels,
            },
            value: smp.value,
        };
        if serde_json::to_writer(&mut *buf, &row).is_ok() {
            buf.push(b'\n');
        }
    }
}

/// One NDJSON line per sample for `k8s_samples`.
pub fn samples_ndjson<'a>(
    cluster_id: &str,
    at: DateTime<Utc>,
    pod: &PodSnap,
    container: &str,
    samples: impl IntoIterator<Item = &'a Sample>,
    extra_labels: &BTreeMap<String, String>,
) -> String {
    let mut buf = Vec::new();
    samples_ndjson_into(
        &mut buf,
        cluster_id,
        at,
        pod,
        container,
        samples,
        extra_labels,
    );
    String::from_utf8(buf).unwrap_or_default()
}

#[derive(serde::Serialize)]
struct EventRow<'a> {
    ts: &'a str,
    cluster_id: &'a str,
    namespace: &'a str,
    workload: &'a str,
    pod: &'a str,
    container: &'a str,
    kind: &'a str,
    class: &'a str,
    reason: &'a str,
    exit_code: i32,
    detail: &'a str,
    actor: &'a str,
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

#[derive(serde::Serialize)]
struct ClassifiedDetail<'a> {
    planned_by: &'a str,
    workload_kind: &'a str,
    prev_restarts: i64,
    next_restarts: i64,
    #[serde(skip_serializing_if = "str::is_empty")]
    termination_message: &'a str,
    #[serde(skip_serializing_if = "is_zero_i32")]
    signal: i32,
    #[serde(skip_serializing_if = "str::is_empty")]
    waiting_reason: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    waiting_message: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    pod_uid: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    churn_action: &'a str,
}

#[derive(serde::Serialize)]
struct K8sEventDetail<'a> {
    message: &'a str,
    involved_kind: &'a str,
    involved_name: &'a str,
}

/// NDJSON for `k8s_events`: classified restarts / churn + raw k8s events.
pub fn events_ndjson(
    cluster_id: &str,
    at: DateTime<Utc>,
    rows: &[Classified],
    k8s_events: &[EventHint],
    snaps: &Snapshot,
) -> String {
    let mut buf: Vec<u8> = Vec::with_capacity((rows.len() + k8s_events.len()).saturating_mul(256));
    let mut detail_buf = String::new();
    for r in rows {
        detail_buf.clear();
        if let Ok(s) = serde_json::to_string(&ClassifiedDetail {
            planned_by: &r.planned_by,
            workload_kind: &r.workload_kind,
            prev_restarts: r.prev_restarts,
            next_restarts: r.next_restarts,
            termination_message: &r.termination_message,
            signal: r.signal,
            waiting_reason: &r.waiting_reason,
            waiting_message: &r.waiting_message,
            pod_uid: &r.pod_uid,
            churn_action: &r.churn_action,
        }) {
            detail_buf = s;
        }
        let row = EventRow {
            ts: &r.at,
            cluster_id,
            namespace: &r.namespace,
            workload: &r.workload,
            pod: &r.pod,
            container: &r.container,
            kind: r.kind,
            class: r.class.as_str(),
            reason: &r.reason,
            exit_code: r.exit_code,
            detail: &detail_buf,
            actor: r.planned_by.strip_prefix("otto:").unwrap_or(""),
        };
        if serde_json::to_writer(&mut buf, &row).is_ok() {
            buf.push(b'\n');
        }
    }
    let _ = at;
    for e in k8s_events {
        let workload: &str = if e.involved_kind == "Pod" {
            snaps
                .get(&classify::snap_key(&e.namespace, &e.involved_name))
                .map(|p| p.workload.as_str())
                .unwrap_or("")
        } else {
            e.involved_name.as_str()
        };
        detail_buf.clear();
        if let Ok(s) = serde_json::to_string(&K8sEventDetail {
            message: &e.message,
            involved_kind: &e.involved_kind,
            involved_name: &e.involved_name,
        }) {
            detail_buf = s;
        }
        let e_ts = ts(e.at);
        let row = EventRow {
            ts: &e_ts,
            cluster_id,
            namespace: &e.namespace,
            workload,
            pod: if e.involved_kind == "Pod" {
                e.involved_name.as_str()
            } else {
                ""
            },
            container: "",
            kind: "k8s_event",
            class: "",
            reason: &e.reason,
            exit_code: 0,
            detail: &detail_buf,
            actor: "",
        };
        if serde_json::to_writer(&mut buf, &row).is_ok() {
            buf.push(b'\n');
        }
    }
    String::from_utf8(buf).unwrap_or_default()
}

/// Status series for one pod (from the sweep alone).
pub fn status_samples(p: &PodSnap, now: DateTime<Utc>) -> Vec<Sample> {
    let restarts: i64 = p.containers.values().map(|c| c.restarts).sum();
    let age = DateTime::parse_from_rfc3339(&p.created)
        .map(|t| (now - t.with_timezone(&Utc)).num_seconds().max(0))
        .unwrap_or(0);
    let mk = |m: &str, v: f64| Sample {
        metric: m.into(),
        labels: BTreeMap::new(),
        value: v,
    };
    vec![
        mk("restarts_total", restarts as f64),
        mk("ready", if p.ready { 1.0 } else { 0.0 }),
        mk(
            "phase_running",
            if p.phase == "Running" { 1.0 } else { 0.0 },
        ),
        mk("mem_limit_bytes", p.mem_limit as f64),
        mk("cpu_request_millis", p.cpu_request as f64),
        mk("pod_age_seconds", age as f64),
    ]
}

/// metrics-server's per-container `(cpu millicores, memory bytes)` as ONE
/// pod-total sample pair.
pub fn metrics_server_samples(containers: impl Iterator<Item = (i64, i64)>) -> Vec<Sample> {
    let (cpu, mem) = containers.fold((0i64, 0i64), |(c, m), (cc, mm)| (c + cc, m + mm));
    vec![
        Sample {
            metric: "cpu_millis".into(),
            labels: BTreeMap::new(),
            value: cpu as f64,
        },
        Sample {
            metric: "mem_working_set_bytes".into(),
            labels: BTreeMap::new(),
            value: mem as f64,
        },
    ]
}

fn pod_metric_samples(pm: &resources::PodMetrics) -> Vec<Sample> {
    // The parser sums fractional CPU usage before rounding the pod total.
    metrics_server_samples(std::iter::once((pm.cpu_millicores, pm.mem_bytes)))
}

// The audit includes reads, denials, failures and partly applied plans.
fn action_applied(action: &str, detail: &Value) -> bool {
    action.starts_with("k8s.action.")
        && !matches!(
            action,
            "k8s.action.rollout_status" | "k8s.action.argocd_refresh"
        )
        && (detail.get("ok").and_then(Value::as_bool) == Some(true)
            || arr(detail, "/steps")
                .iter()
                .any(|step| s(step, "/status") == Some("done")))
}

/// `kubectl get events -o json` → hints newer than `since`.
pub fn parse_event_hints(list: &Value, since: Option<DateTime<Utc>>) -> Vec<EventHint> {
    arr(list, "/items")
        .iter()
        .filter_map(|e| {
            let reason = s(e, "/reason")?;
            if !EVENT_REASONS.contains(&reason) {
                return None;
            }
            let at = resources::event_last_seen(e)
                .or_else(|| s(e, "/firstTimestamp"))
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.with_timezone(&Utc))?;
            if let Some(since) = since {
                if at < since {
                    return None;
                }
            }
            Some(EventHint {
                namespace: s(e, "/metadata/namespace")
                    .or_else(|| s(e, "/involvedObject/namespace"))
                    .unwrap_or("")
                    .to_string(),
                reason: reason.to_string(),
                message: s(e, "/message").unwrap_or("").to_string(),
                at,
                involved_kind: s(e, "/involvedObject/kind").unwrap_or("").to_string(),
                involved_name: s(e, "/involvedObject/name").unwrap_or("").to_string(),
                involved_uid: s(e, "/involvedObject/uid").unwrap_or("").to_string(),
                involved_container: classify::parse_field_path_container(
                    s(e, "/involvedObject/fieldPath").unwrap_or(""),
                ),
            })
        })
        .collect()
}

/// Otto's own `k8s.action.*` audit rows on this cluster in the last 5 min.
async fn action_hints(ctx: &dyn K8sCtx, cluster_id: &Id, now: DateTime<Utc>) -> Vec<ActionHint> {
    let q = AuditLogQuery {
        from: Some(now - chrono::Duration::minutes(5)),
        to: None,
        action: None,
        user_id: None,
        limit: Some(200),
        offset: None,
    };
    let rows = match AuditRepo::new(ctx.pool()).list(&q).await {
        Ok(r) => r,
        Err(e) => {
            tracing::debug!("k8s monitor: audit lookup failed: {e}");
            return vec![];
        }
    };
    rows.into_iter()
        .filter(|r| r.target.as_deref() == Some(cluster_id.as_str()))
        .filter_map(|r| {
            let d = r.detail?;
            if !action_applied(&r.action, &d) {
                return None;
            }
            let name = d.get("name")?.as_str()?.to_string();
            let kind = d.get("kind").and_then(Value::as_str).unwrap_or("");
            // Pod-level actions name the pod; strip the RS/pod suffixes so
            // they land on the workload like everything else.
            let workload = if kind == "pods" || kind == "pod" {
                let base = name.rsplitn(3, '-').last().unwrap_or(&name).to_string();
                base
            } else {
                name
            };
            Some(ActionHint {
                namespace: d
                    .get("ns")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                workload,
                at: r.ts,
                actor: r
                    .user_id
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| "otto".into()),
            })
        })
        .collect()
}

/// What one pod's scrape produced.
struct Scraped {
    failures: u32,
    ok: bool,
    parse_errors: u32,
    capped: u32,
    ndjson: String,
    version: String,
    /// Every sample with its labels merged exactly as written to raw (the
    /// wide row's input).
    samples: Vec<Sample>,
}

/// One observation per pod/cycle. A transport failure has no duration
/// or body measurement, so do not turn a missing response into a zero.
fn probe_totals(failures: usize, measurements: Option<(usize, u64)>) -> Parsed {
    let gauge = |metric: &str, value: f64| Sample {
        metric: metric.into(),
        labels: BTreeMap::new(),
        value,
    };
    let mut samples = vec![gauge("otto_probe_failures", failures as f64)];
    if let Some((response_bytes, slowest_ms)) = measurements {
        samples.push(gauge("otto_probe_response_bytes", response_bytes as f64));
        samples.push(gauge("otto_probe_slowest_ms", slowest_ms as f64));
    }
    Parsed {
        samples,
        ..Parsed::default()
    }
}

/// Scrape one pod: every probe on every port, parsed into NDJSON.
#[allow(clippy::too_many_arguments)]
async fn scrape_pod(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    pool: &scrape::ForwardPool,
    cluster_id: &str,
    transport: TransportUsed,
    cfg: &MonitorConfig,
    pod: &PodSnap,
    now: DateTime<Utc>,
) -> Scraped {
    let (by_port, unresolved) = scrape::group_by_port(&cfg.probes, pod.first_port);
    let mut any_ok = false;
    let mut failures = unresolved.len();
    let mut response_bytes = 0usize;
    let mut slowest_ms = 0u64;
    let mut parse_errors = unresolved.len() as u32;
    let mut capped = 0u32;
    let mut ndjson_buf = Vec::new();
    let mut pod_labels: BTreeMap<String, String> = BTreeMap::new();
    let mut per_probe: Vec<(String, Parsed)> = Vec::new();
    let port_batches = if by_port.len() <= 1 {
        let mut batches = Vec::with_capacity(by_port.len());
        for (port, probes) in by_port {
            let target = ScrapeTarget {
                namespace: pod.namespace.clone(),
                pod: pod.name.clone(),
                port,
            };
            let results =
                scrape::fetch_pooled(k, gw, Some(pool), transport, &target, &probes).await;
            batches.push((probes, results));
        }
        batches
    } else {
        futures_util::future::join_all(by_port.into_iter().map(|(port, probes)| async move {
            let target = ScrapeTarget {
                namespace: pod.namespace.clone(),
                pod: pod.name.clone(),
                port,
            };
            let results =
                scrape::fetch_pooled(k, gw, Some(pool), transport, &target, &probes).await;
            (probes, results)
        }))
        .await
    };
    for (probes, results) in port_batches {
        for (probe, res) in probes.iter().zip(results) {
            match res {
                Ok(r) => {
                    response_bytes += r.body.len();
                    slowest_ms = slowest_ms.max(r.ms);
                    failures += usize::from(!(200..300).contains(&r.status));
                    let parsed = match probe.format {
                        ProbeFormat::Prometheus => {
                            if (200..300).contains(&r.status) {
                                // Offload large Prometheus exposition parses off the async runtime.
                                if r.body.len() >= 32 * 1024 {
                                    let body = r.body;
                                    let include = probe.include.clone();
                                    let exclude = probe.exclude.clone();
                                    let series_cap = cfg.series_cap as usize;
                                    let request_labels = cfg.request_labels;
                                    tokio::task::spawn_blocking(move || {
                                        let mut parsed = parse::parse_prometheus(
                                            &body, &include, &exclude, series_cap,
                                        );
                                        parsed.samples = parse::collapse_labels_with(
                                            std::mem::take(&mut parsed.samples),
                                            request_labels,
                                        );
                                        parsed
                                    })
                                    .await
                                    .unwrap_or_else(|_| {
                                        Parsed {
                                            parse_errors: 1,
                                            ..Parsed::default()
                                        }
                                    })
                                } else {
                                    let mut parsed = parse::parse_prometheus(
                                        &r.body,
                                        &probe.include,
                                        &probe.exclude,
                                        cfg.series_cap as usize,
                                    );
                                    parsed.samples = parse::collapse_labels_with(
                                        std::mem::take(&mut parsed.samples),
                                        cfg.request_labels,
                                    );
                                    parsed
                                }
                            } else {
                                Parsed {
                                    parse_errors: 1,
                                    ..Parsed::default()
                                }
                            }
                        }
                        ProbeFormat::Json => {
                            if (200..300).contains(&r.status) {
                                parse::parse_json(&r.body, &probe.mappings)
                            } else {
                                Parsed {
                                    parse_errors: 1,
                                    ..Parsed::default()
                                }
                            }
                        }
                        ProbeFormat::Health => parse::parse_health(r.status),
                    };
                    any_ok = true;
                    parse_errors += parsed.parse_errors;
                    if parsed.capped {
                        capped += 1;
                    }
                    pod_labels.extend(parsed.labels.clone());
                    per_probe.push((probe.name.clone(), parsed));
                }
                Err(e) => {
                    tracing::debug!(pod = %pod.name, probe = %probe.name, "k8s monitor scrape failed: {e}");
                    parse_errors += 1;
                    failures += 1;
                    // A failed health probe is still a signal: up=0.
                    if probe.format == ProbeFormat::Health {
                        per_probe.push((probe.name.clone(), parse::parse_health(0)));
                    }
                }
            }
        }
    }
    let container = pod.containers.keys().next().cloned().unwrap_or_default();
    if !cfg.probes.is_empty() {
        let measurements = any_ok.then_some((response_bytes, slowest_ms));
        per_probe.push((String::new(), probe_totals(failures, measurements)));
    }
    // Histogram buckets go to the wide row's `hist` only (`samples` below):
    // one row per `le` per label set, they were ~84 % of every raw and
    // per-series tier row, and nothing reads them there.
    for (_, parsed) in &per_probe {
        samples_ndjson_into(
            &mut ndjson_buf,
            cluster_id,
            now,
            pod,
            &container,
            parsed
                .samples
                .iter()
                .filter(|s| !s.metric.ends_with("_bucket")),
            &pod_labels,
        );
    }
    let ndjson = String::from_utf8(ndjson_buf).unwrap_or_default();
    let version = pod_labels.get("version").cloned().unwrap_or_default();
    let samples = if pod_labels.is_empty() {
        per_probe
            .into_iter()
            .flat_map(|(_, parsed)| parsed.samples)
            .collect()
    } else {
        per_probe
            .into_iter()
            .flat_map(|(_, parsed)| parsed.samples)
            .map(|mut smp| {
                for (k, v) in &pod_labels {
                    smp.labels.entry(k.clone()).or_insert_with(|| v.clone());
                }
                smp
            })
            .collect()
    };
    Scraped {
        failures: failures as u32,
        ok: any_ok,
        parse_errors,
        capped,
        ndjson,
        version,
        samples,
    }
}

/// Run one full cycle (spec steps 1–10). Never panics on cluster errors: an
/// unreachable cluster yields `unreachable = true` + `last_error`.
///
/// A one-off cycle: the `kubectl proxy` gateway / port-forwards it may start
/// die with it. The per-cluster loop uses [`run_cycle_with`] to keep them.
pub async fn run_cycle(
    ctx: &dyn K8sCtx,
    cluster: &K8sCluster,
    cfg: &MonitorConfig,
    prev: &Snapshot,
    prev_cycle_at: Option<DateTime<Utc>>,
    sink: &dyn MonitorSink,
) -> CycleOutcome {
    let mut state = LoopState::default();
    run_cycle_with(ctx, cluster, cfg, prev, prev_cycle_at, sink, &mut state).await
}

/// Did the status series of `p` change since `old` (restarts, readiness,
/// phase, limits — `pod_age_seconds` is derivable and never written)?
fn status_changed(p: &PodSnap, old: Option<&PodSnap>) -> bool {
    let Some(o) = old else { return true };
    let restarts = |x: &PodSnap| {
        x.containers
            .values()
            .fold(0i64, |acc, c| acc.saturating_add(c.restarts))
    };
    p.uid != o.uid
        || restarts(p) != restarts(o)
        || p.ready != o.ready
        || (p.phase == "Running") != (o.phase == "Running")
        || p.mem_limit != o.mem_limit
        || p.cpu_request != o.cpu_request
}

/// A namespace's event hints + the `resourceVersion` to resume from.
type NamespaceEvents = (Vec<EventHint>, Option<String>);

/// One namespace's event hints newer than `since` (perf K5). With a gateway
/// and a known `resourceVersion` it is an incremental watch read — only the
/// events after that version, the API server closes it after
/// [`EVENTS_WATCH_SECS`]; otherwise (first cycle, expired version, no
/// gateway) a full list. Returns the hints and the version to resume from.
fn namespace_events_watch_path(ns: &str, rv: &str) -> String {
    let ns = crate::list_gateway::encode_query(ns);
    let rv = crate::list_gateway::encode_query(rv);
    format!(
        "/api/v1/namespaces/{ns}/events?watch=1&resourceVersion={rv}&timeoutSeconds={EVENTS_WATCH_SECS}&allowWatchBookmarks=false"
    )
}

fn namespace_events_path(ns: &str) -> String {
    format!(
        "/api/v1/namespaces/{}/events",
        crate::list_gateway::encode_query(ns)
    )
}

fn namespace_metrics_path(ns: &str) -> String {
    format!(
        "/apis/metrics.k8s.io/v1beta1/namespaces/{}/pods",
        crate::list_gateway::encode_query(ns)
    )
}

fn namespace_pods_path(ns: &str) -> String {
    format!(
        "/api/v1/namespaces/{}/pods",
        crate::list_gateway::encode_query(ns)
    )
}

async fn namespace_events(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    ns: &str,
    rv: Option<String>,
    since: Option<DateTime<Utc>>,
) -> otto_core::Result<NamespaceEvents> {
    if let (Some(gw), Some(rv)) = (gw, rv.as_deref()) {
        let path = namespace_events_watch_path(ns, rv);
        if let Ok(r) = gw
            .get(
                &path,
                Duration::from_secs(EVENTS_WATCH_SECS + 5),
                32 * 1024 * 1024,
            )
            .await
        {
            if r.status == 200 {
                let rv = rv.to_string();
                let parsed = tokio::task::spawn_blocking(move || parse_event_watch(&r.body, since))
                    .await
                    .map_err(|e| Error::Internal(format!("k8s monitor parse task: {e}")))?;
                if let Some((hints, new_rv)) = parsed {
                    return Ok((hints, Some(new_rv.unwrap_or(rv))));
                }
                // Version expired (410): fall through to a full relist.
            }
        }
    }
    if let Some(gw) = gw {
        if let Ok(r) = gw
            .get(
                &namespace_events_path(ns),
                Duration::from_secs(30),
                256 * 1024 * 1024,
            )
            .await
        {
            if r.status == 200 {
                return parse_off_runtime(r.body, move |list| {
                    let rv = s(&list, "/metadata/resourceVersion")
                        .filter(|v| !v.is_empty())
                        .map(str::to_string);
                    (parse_event_hints(&list, since), rv)
                })
                .await;
            }
        }
    }
    let out = k.run(["get", "events", "-n", ns, "-o", "json"]).await?;
    parse_off_runtime(out.stdout, move |list| {
        (parse_event_hints(&list, since), None)
    })
    .await
}

/// A watch response (one JSON event per line) → hints + the newest
/// `resourceVersion` seen. `None` when the watch reports an `ERROR` (the
/// version expired: relist).
pub fn parse_event_watch(
    body: &str,
    since: Option<DateTime<Utc>>,
) -> Option<(Vec<EventHint>, Option<String>)> {
    let mut items = Vec::new();
    let mut rv = None;
    for line in body.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(ev) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match ev.get("type").and_then(Value::as_str) {
            Some("ERROR") => return None,
            Some("ADDED") | Some("MODIFIED") => {
                if let Some(obj) = ev.get("object") {
                    if let Some(v) = s(obj, "/metadata/resourceVersion") {
                        rv = Some(v.to_string());
                    }
                    items.push(obj.clone());
                }
            }
            _ => {}
        }
    }
    let hints = parse_event_hints(&json!({ "items": items }), since);
    Some((hints, rv))
}

/// metrics-server for one namespace — through the gateway when there is one
/// (an HTTP request, not a process), parsed off the runtime either way.
async fn namespace_metrics(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    ns: &str,
) -> otto_core::Result<Vec<resources::PodMetrics>> {
    let path = namespace_metrics_path(ns);
    if let Some(gw) = gw {
        if let Ok(r) = gw
            .get(&path, Duration::from_secs(30), 64 * 1024 * 1024)
            .await
        {
            if r.status == 200 {
                return parse_off_runtime(r.body, |v| resources::parse_pod_metrics(&v)).await;
            }
            if let Some(e) = metrics_denial(r.status) {
                return Err(e);
            }
        }
    }
    let raw_path = k.raw_path(&path);
    let out = k.run(["get", "--raw", raw_path.as_str()]).await?;
    parse_off_runtime(out.stdout, |v| resources::parse_pod_metrics(&v)).await
}

/// What a refused metrics-server answer from the gateway means. A 401 is the
/// proxy's loaded credential being rejected (an expired token the proxy will
/// keep sending until it restarts), so it is [`Error::Unauthorized`] and the
/// cycle drops the gateway; a 403 is cluster RBAC, which a restart won't fix.
fn metrics_denial(status: u16) -> Option<Error> {
    match status {
        401 => Some(Error::Unauthorized),
        403 => Some(Error::Forbidden(
            "cluster RBAC: metrics-server answered HTTP 403".into(),
        )),
        _ => None,
    }
}

/// The `metrics_server` status for a cycle whose gateway credential was
/// rejected (and no namespace answered). Same `forbidden: <message>` shape as
/// RBAC so the wire values stay as documented; the UI tells the two apart by
/// the `credentials rejected` lead.
const METRICS_CREDENTIALS_REJECTED: &str =
    "forbidden: credentials rejected (metrics-server answered HTTP 401); restarting the proxy";

/// The cycle's `metrics_server` status: an `ok` cycle stays `ok`; otherwise
/// RBAC (`forbidden: <m>`) wins over a rejected gateway credential.
fn metrics_server_state(ms_state: String, forbidden: Option<String>, rejected: bool) -> String {
    if ms_state == "ok" {
        return ms_state;
    }
    match forbidden {
        Some(m) => format!("forbidden: {m}"),
        None if rejected => METRICS_CREDENTIALS_REJECTED.into(),
        None => ms_state,
    }
}

/// One namespace's pod snapshot — through the loopback `KubeProxy` gateway
/// when available (zero `kubectl` process spawn), falling back to `kubectl`.
async fn namespace_pods(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    ns: &str,
) -> otto_core::Result<Snapshot> {
    if let Some(gw) = gw {
        if let Ok(r) = gw
            .get(
                &namespace_pods_path(ns),
                Duration::from_secs(30),
                256 * 1024 * 1024,
            )
            .await
        {
            if r.status == 200 {
                return pod_snapshot_off_runtime(r.body).await;
            }
        }
    }
    let out = k.run(["get", "pods", "-n", ns, "-o", "json"]).await?;
    pod_snapshot_off_runtime(out.stdout).await
}

/// Fetch pods and pod metrics concurrently across namespaces using the
/// loopback `KubeProxy` gateway (falling back to `kubectl` per call). Event
/// watches are fetched separately so their 1-second server windows never block
/// pod discovery or scraping (M03).
async fn fetch_pods_and_metrics(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    namespaces: &[String],
    metrics_server: bool,
) -> (
    Vec<(String, otto_core::Result<Snapshot>)>,
    Vec<(String, otto_core::Result<Vec<resources::PodMetrics>>)>,
) {
    let ms_namespaces: &[String] = if metrics_server { namespaces } else { &[] };
    let pods_fut = stream::iter(namespaces.iter().cloned())
        .map(|ns| async move {
            let res = namespace_pods(k, gw, &ns).await;
            (ns, res)
        })
        .buffered(SWEEP_CONCURRENCY)
        .collect::<Vec<_>>();
    let metrics_fut = stream::iter(ms_namespaces.iter().cloned())
        .map(|ns| async move {
            let res = namespace_metrics(k, gw, &ns).await;
            (ns, res)
        })
        .buffered(SWEEP_CONCURRENCY)
        .collect::<Vec<_>>();
    tokio::join!(pods_fut, metrics_fut)
}

/// Fetch namespace event watches/lists concurrently (overlapped with scraping
/// in [`run_cycle_with`] so watches stay off the scrape critical path — M03).
async fn fetch_events(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    namespaces: &[String],
    event_rv_prev: &std::collections::HashMap<String, String>,
    prev_cycle_at: Option<DateTime<Utc>>,
) -> Vec<(String, otto_core::Result<NamespaceEvents>)> {
    let concurrency = namespaces.len().clamp(1, EVENT_WATCH_CONCURRENCY);
    stream::iter(namespaces.iter().cloned())
        .map(|ns| {
            let rv = event_rv_prev.get(&ns).cloned();
            async move {
                let res = namespace_events(k, gw, &ns, rv, prev_cycle_at).await;
                (ns, res)
            }
        })
        .buffer_unordered(concurrency)
        .collect::<Vec<_>>()
        .await
}

/// Byte-bounded incremental NDJSON writer for one ClickHouse table (M04).
struct NdjsonBatcher<'a> {
    sink: &'a dyn MonitorSink,
    table: &'static str,
    label: &'static str,
    flush_bytes: usize,
    buf: String,
    rows_written: usize,
    first_err: Option<String>,
}

impl<'a> NdjsonBatcher<'a> {
    fn new(sink: &'a dyn MonitorSink, table: &'static str, label: &'static str) -> Self {
        Self::with_limit(sink, table, label, NDJSON_FLUSH_BYTES)
    }

    fn with_limit(
        sink: &'a dyn MonitorSink,
        table: &'static str,
        label: &'static str,
        flush_bytes: usize,
    ) -> Self {
        Self {
            sink,
            table,
            label,
            flush_bytes: flush_bytes.max(1),
            buf: String::new(),
            rows_written: 0,
            first_err: None,
        }
    }

    async fn push(&mut self, ndjson: &str) {
        if ndjson.is_empty() {
            return;
        }
        self.buf.push_str(ndjson);
        if self.buf.len() >= self.flush_bytes {
            self.flush().await;
        }
    }

    async fn flush(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let lines = self.buf.lines().count();
        match self.sink.insert_ndjson(self.table, &self.buf).await {
            Ok(()) => self.rows_written += lines,
            Err(e) => {
                self.first_err
                    .get_or_insert_with(|| format!("write {}: {e}", self.label));
            }
        }
        self.buf.clear();
    }
}

/// Drop the gateway after its credential was rejected (the fingerprint alone
/// only notices a kubeconfig rewrite), so the next cycle's
/// [`gateway::ensure`] starts a fresh `kubectl proxy` that re-resolves it.
fn drop_rejected_gateway(slot: &mut Option<KubeProxy>, rejected: bool) {
    if rejected && slot.take().is_some() {
        tracing::info!(
            "k8s monitor: gateway credentials rejected (HTTP 401); restarting kubectl proxy"
        );
    }
}

/// Result of per-namespace probe transport resolution for one monitor cycle.
struct ResolvedTransports {
    by_ns: std::collections::HashMap<String, TransportUsed>,
    denied_namespaces: Vec<String>,
    summary: TransportUsed,
    any_pf: bool,
    all_none: bool,
}

/// Resolve probe transport per namespace so an RBAC denial on one namespace
/// never suppresses scraping in sibling namespaces where proxy or port-forward
/// is allowed.
async fn resolve_namespace_transports(
    k: &Kubectl,
    proxy_gw: Option<&KubeProxy>,
    want: Transport,
    probe0: &probes::Probe,
    targets: &[&PodSnap],
    state_transport: &mut std::collections::HashMap<String, CachedTransport>,
) -> ResolvedTransports {
    let mut by_ns: std::collections::BTreeMap<&str, Vec<&PodSnap>> =
        std::collections::BTreeMap::new();
    for p in targets {
        by_ns.entry(p.namespace.as_str()).or_default().push(*p);
    }
    let mut ns_transports = std::collections::HashMap::with_capacity(by_ns.len());
    let mut to_sniff: Vec<(String, Vec<ScrapeTarget>)> = Vec::new();
    let now_instant = Instant::now();
    for (ns, ns_pods) in &by_ns {
        if let Some(t) = cached_transport(state_transport, ns, want, now_instant) {
            ns_transports.insert((*ns).to_string(), t);
        } else {
            let samples: Vec<ScrapeTarget> = scrape::sniff_sample(ns_pods)
                .into_iter()
                .map(|p| ScrapeTarget {
                    namespace: p.namespace.clone(),
                    pod: p.name.clone(),
                    port: probe0.port.or(p.first_port).unwrap_or(80),
                })
                .collect();
            to_sniff.push(((*ns).to_string(), samples));
        }
    }
    if !to_sniff.is_empty() {
        let sniffed: Vec<(String, TransportUsed, bool)> = stream::iter(to_sniff)
            .map(|(ns, samples)| {
                let path = probe0.path.as_str();
                async move {
                    let (t, conclusive) =
                        scrape::pick_transport_multi(k, proxy_gw, want, &samples, path).await;
                    (ns, t, conclusive)
                }
            })
            .buffer_unordered(4)
            .collect()
            .await;
        let sniff_at = Instant::now();
        for (ns, t, conclusive) in sniffed {
            if conclusive {
                remember_transport(state_transport, &ns, want, t, sniff_at);
            }
            ns_transports.insert(ns, t);
        }
    }
    let (mut any_proxy, mut any_pf, mut all_none) = (false, false, true);
    let mut denied_namespaces = Vec::new();
    for (ns, t) in &ns_transports {
        match t {
            TransportUsed::Proxy => {
                any_proxy = true;
                all_none = false;
            }
            TransportUsed::PortForward => {
                any_pf = true;
                all_none = false;
            }
            TransportUsed::None => denied_namespaces.push(ns.clone()),
        }
    }
    denied_namespaces.sort();
    let summary = if all_none {
        TransportUsed::None
    } else if any_pf {
        TransportUsed::PortForward
    } else if any_proxy {
        TransportUsed::Proxy
    } else {
        TransportUsed::None
    };
    ResolvedTransports {
        by_ns: ns_transports,
        denied_namespaces,
        summary,
        any_pf,
        all_none,
    }
}

/// Populate each pod's display version from (1) this cycle's probe labels,
/// (2) the previous cycle's probe-derived version for the exact same pod
/// instance (matching `uid` + `created` + `images`), or (3) pod labels / image tag.
fn apply_pod_versions(
    cur: &mut Snapshot,
    prev: &Snapshot,
    scraped_versions: Vec<(String, String)>,
) {
    for (key, version) in scraped_versions {
        if let Some(p) = cur.get_mut(&key) {
            p.version = version;
        }
    }
    for (key, p) in cur.iter_mut() {
        if p.version.is_empty() {
            if let Some(old) = prev.get(key) {
                if !old.version.is_empty()
                    && old.uid == p.uid
                    && old.created == p.created
                    && old.images == p.images
                {
                    p.version = old.version.clone();
                }
            }
        }
        if p.version.is_empty() {
            p.version = classify::fallback_version(p);
        }
    }
}

/// Keep transport setup and collection on the same eligible set.
fn scrape_targets<'a>(cur: &'a Snapshot, cfg: &MonitorConfig) -> Vec<&'a PodSnap> {
    cur.values()
        .filter(|p| p.phase == "Running" && !p.deleting)
        .filter(|p| {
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
        .collect()
}

/// [`run_cycle`] reusing the loop's [`LoopState`]: the cluster's `kubectl
/// proxy` gateway (probe scrapes, events and metrics are pooled HTTP requests
/// instead of processes — r3-08-02), the cached transport decision and the
/// long-lived port-forwards (perf K1).
pub async fn run_cycle_with(
    ctx: &dyn K8sCtx,
    cluster: &K8sCluster,
    cfg: &MonitorConfig,
    prev: &Snapshot,
    prev_cycle_at: Option<DateTime<Utc>>,
    sink: &dyn MonitorSink,
    state: &mut LoopState,
) -> CycleOutcome {
    let started = Instant::now();
    let now = Utc::now();
    let cid = cluster.id.to_string();
    let mut status = K8sMonitorStatusRow::empty(&cid);
    status.last_cycle_at = Some(ts(now));
    status.snapshot = Value::Null;

    let k = match kubectl_for(ctx, cluster).await {
        Ok(k) => k,
        Err(e) => {
            status.last_error = e.to_string();
            status.cycle_ms = started.elapsed().as_millis() as i64;
            return CycleOutcome {
                status,
                snapshot: None,
                samples_written: 0,
                events_written: 0,
                unreachable: true,
            };
        }
    };
    let namespaces = cfg.effective_namespaces(cluster.default_namespace.as_deref());

    // Start/reuse the loopback `kubectl proxy` gateway BEFORE Step 1 so pods,
    // events, and metrics-server all run concurrently over pooled HTTP instead
    // of serial `kubectl` spawns.
    let gw: Option<&KubeProxy> = gateway::ensure(&mut state.gateway, &k).await;

    // 1–2. Fetch pods and pod metrics concurrently across namespaces (event
    // watches overlap with scraping below so they stay off the scrape critical
    // path — M03).
    let (swept, metrics) = fetch_pods_and_metrics(&k, gw, &namespaces, cfg.metrics_server).await;
    let mut cur = Snapshot::new();
    for (ns, res) in swept {
        match res {
            Ok(snap) => cur.extend(snap),
            Err(e) => {
                status.last_error = format!("list pods in {ns}: {e}");
                status.cycle_ms = started.elapsed().as_millis() as i64;
                return CycleOutcome {
                    status,
                    snapshot: None,
                    samples_written: 0,
                    events_written: 0,
                    unreachable: true,
                };
            }
        }
    }
    status.pods_seen = cur.len() as i64;

    // Seed counter state once per cluster before incremental wide-row folding.
    if !wide::with_counters(&cid, |c| c.seeded) {
        let rows = sink
            .query_rows(&wide::seed_sql(&cid))
            .await
            .unwrap_or_default();
        wide::with_counters(&cid, |c| {
            wide::seed_from_rows(c, &rows);
            c.seeded = true;
        });
    }

    // Status series: only pods whose values changed, plus everyone every
    // STATUS_HEARTBEAT (and on the loop's first cycle) — perf K8.
    let full_status = prev.is_empty()
        || state
            .status_full_at
            .is_none_or(|t| t.elapsed() >= STATUS_HEARTBEAT);
    if full_status {
        state.status_full_at = Some(Instant::now());
    }
    let mut samples_batch = NdjsonBatcher::new(sink, "k8s_samples", "samples");
    let mut wide_batch = NdjsonBatcher::new(sink, schema::POD_CYCLE_TABLE, "pod rows");
    for (key, p) in cur.iter() {
        if !full_status && !status_changed(p, prev.get(key)) {
            continue;
        }
        let container = p.containers.keys().next().cloned().unwrap_or_default();
        let line = samples_ndjson(
            &cid,
            now,
            p,
            &container,
            &status_samples(p, now),
            &BTreeMap::new(),
        );
        samples_batch.push(&line).await;
    }

    let mut ms_state = if cfg.metrics_server {
        "absent".to_string()
    } else {
        "disabled".to_string()
    };
    // Per pod (snap key): metrics-server samples awaiting merge with probe samples.
    let mut wide_samples: std::collections::HashMap<String, Vec<Sample>> = Default::default();
    let mut forbidden = None;
    let mut gateway_rejected = false;
    if cfg.metrics_server {
        for p in cur.values_mut() {
            p.metrics_observed = Some(false);
        }
    }
    for (ns, res) in metrics {
        match res {
            Ok(pods) => {
                ms_state = "ok".into();
                for pm in pods {
                    let key = classify::snap_key(&pm.namespace, &pm.name);
                    let Some(p) = cur.get_mut(&key) else {
                        continue;
                    };
                    p.metrics_observed = Some(true);
                    // metrics-server reports per CONTAINER; the series
                    // identity has no container, so write the pod total
                    // (container "") — a sidecar no longer turns the pod's
                    // memory into an average of its containers.
                    let smp = pod_metric_samples(&pm);
                    let line = samples_ndjson(&cid, now, p, "", &smp, &BTreeMap::new());
                    samples_batch.push(&line).await;
                    wide_samples.entry(key).or_default().extend(smp);
                }
            }
            Err(Error::Forbidden(m)) => {
                forbidden.get_or_insert(m);
            }
            Err(Error::Unauthorized) => gateway_rejected = true,
            Err(e) => {
                tracing::debug!("k8s monitor: metrics-server in {ns}: {e}");
            }
        }
    }
    status.metrics_server = metrics_server_state(ms_state, forbidden, gateway_rejected);

    // 3–5. Targets + transport + incremental scrape, overlapped with event
    // watches (M03) and byte-bounded incremental ClickHouse batch flushes (M04).
    let targets = scrape_targets(&cur, cfg);
    let mut parse_errors = 0u32;
    let mut capped = 0u32;
    let mut probe_results = Vec::new();
    let mut scraped_versions: Vec<(String, String)> = Vec::new();
    let mut transport_used = None;
    let mut probes_rbac_denied = false;
    let mut denied_namespaces: Vec<String> = Vec::new();
    let target_count = targets.len();
    let events_fut = fetch_events(&k, gw, &namespaces, &state.event_rv, prev_cycle_at);
    let state_transport = &mut state.transport;
    let state_forwards = &state.forwards;
    let scrape_fut = async {
        if cfg.transport == Transport::None {
            transport_used = Some(TransportUsed::None);
            status.transport_used = TransportUsed::None.as_str().into();
            return;
        }
        if cfg.probes.is_empty() || targets.is_empty() {
            return;
        }
        let probe0 = &cfg.probes[0];
        // The gateway only serves the proxy transport when the config does
        // not pin port-forward.
        let proxy_gw = if cfg.transport == Transport::PortForward {
            None
        } else {
            gw
        };
        let resolved = resolve_namespace_transports(
            &k,
            proxy_gw,
            cfg.transport,
            probe0,
            &targets,
            state_transport,
        )
        .await;
        denied_namespaces = resolved.denied_namespaces;
        let ns_transports = resolved.by_ns;
        let any_pf = resolved.any_pf;
        transport_used = Some(resolved.summary);
        status.transport_used = resolved.summary.as_str().into();
        if resolved.all_none {
            probes_rbac_denied = true;
            return;
        }

        // 5. Scrape with bounded concurrency and consume completions
        // incrementally: build the futures up front from owned pod copies so
        // no closure borrows across the `Send` boundary, then stream results
        // as each pod finishes and flush raw + wide batches incrementally (M04).
        let concurrency = cfg.concurrency.clamp(1, probes::MAX_CONCURRENCY) as usize;
        if any_pf {
            state_forwards.begin_cycle().await;
        }
        let mut ns_ok: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        let mut ns_fail: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        let futs: Vec<_> = targets
            .iter()
            .filter_map(|p| {
                let t = *ns_transports.get(p.namespace.as_str())?;
                if t == TransportUsed::None {
                    return None;
                }
                let key = classify::snap_key(&p.namespace, &p.name);
                let pod: PodSnap = (*p).clone();
                let (k, cid, cfg) = (&k, cid.as_str(), cfg);
                Some(async move {
                    let r = scrape_pod(k, proxy_gw, state_forwards, cid, t, cfg, &pod, now).await;
                    (key, pod, r)
                })
            })
            .collect();
        let mut scrape_stream = stream::iter(futs).buffer_unordered(concurrency);

        while let Some((key, pod, r)) = scrape_stream.next().await {
            if r.ok {
                status.pods_scraped += 1;
                *ns_ok.entry(pod.namespace.clone()).or_default() += 1;
            } else {
                status.pods_failed += 1;
                *ns_fail.entry(pod.namespace.clone()).or_default() += 1;
            }
            probe_results.push((key.clone(), r.failures));
            parse_errors += r.parse_errors;
            capped += r.capped;
            samples_batch.push(&r.ndjson).await;

            let mut combined = wide_samples.remove(&key).unwrap_or_default();
            combined.extend(r.samples);
            if !combined.is_empty() {
                let wide_line = wide::with_counters(&cid, |c| {
                    let row = wide::pod_row(c, &pod, &combined);
                    (row.has_mem || row.has_counters)
                        .then(|| wide::row_ndjson(&cid, now, &pod, &row))
                });
                if let Some(line) = wide_line {
                    wide_batch.push(&line).await;
                }
            }
            if !r.version.is_empty() {
                scraped_versions.push((key, r.version));
            }
        }
        // Any namespace where every pod was unreachable over its cached
        // transport re-sniffs next cycle (RBAC or the proxy may have changed).
        for (ns, failed) in ns_fail {
            if failed > 0 && ns_ok.get(&ns).copied().unwrap_or(0) == 0 {
                state_transport.remove(&ns);
            }
        }
    };
    let (listed, ()) = tokio::join!(events_fut, scrape_fut);

    let mut events: Vec<EventHint> = Vec::new();
    let mut event_rv = std::collections::HashMap::new();
    for (ns, res) in listed {
        match res {
            Ok((hints, rv)) => {
                events.extend(hints);
                if let Some(rv) = rv {
                    event_rv.insert(ns, rv);
                }
            }
            Err(e) => tracing::debug!("k8s monitor: events in {ns}: {e}"),
        }
    }

    // Port-forwards live only while their pod is still being scraped over
    // port-forward.
    if transport_used == Some(TransportUsed::PortForward) {
        let live: std::collections::HashSet<(&str, &str)> = targets
            .iter()
            .map(|p| (p.namespace.as_str(), p.name.as_str()))
            .collect();
        state
            .forwards
            .retain(|ns, pod, _| live.contains(&(ns, pod)))
            .await;
        // A forward that missed two cycles is idle: kill it (R2).
        let interval = Duration::from_secs(u64::from(cfg.interval_secs.max(probes::MIN_INTERVAL)));
        state.forwards.reap_idle(interval * 2).await;
    } else {
        state.forwards.clear().await;
    }
    state.event_rv = event_rv;
    // Past the gateway's last use: a rejected credential restarts it next cycle.
    drop_rejected_gateway(&mut state.gateway, gateway_rejected);
    for (key, failures) in probe_results {
        if let Some(pod) = cur.get_mut(&key) {
            pod.probe_failures = Some(failures);
        }
    }
    apply_pod_versions(&mut cur, prev, scraped_versions);

    // Fold any remaining unscraped pods that had metrics-server samples into
    // wide rows and prune vanished pods from the cluster's counter map.
    for (key, smp) in wide_samples.drain() {
        if let Some(pod) = cur.get(&key) {
            let wide_line = wide::with_counters(&cid, |c| {
                let row = wide::pod_row(c, pod, &smp);
                (row.has_mem || row.has_counters).then(|| wide::row_ndjson(&cid, now, pod, &row))
            });
            if let Some(line) = wide_line {
                wide_batch.push(&line).await;
            }
        }
    }
    wide::with_counters(&cid, |c| {
        let live: std::collections::HashSet<String> = cur
            .values()
            .map(|p| format!("{}/{}", p.namespace, p.name))
            .collect();
        c.retain_pods(&live);
    });

    // 6–7. Classify.
    let actions = action_hints(ctx, &cluster.id, now).await;
    let mut classified = classify::classify(prev, &cur, &events, &actions, now);
    classified.extend(classify::version_changes(prev, &cur, now));
    let events_nd = events_ndjson(&cid, now, &classified, &events, &cur);

    // 8. Flush remaining tail batches concurrently.
    let events_written = events_nd.lines().count();
    let (_, _, events_err) = tokio::join!(samples_batch.flush(), wide_batch.flush(), async {
        if events_written > 0 {
            sink.insert_ndjson("k8s_events", &events_nd)
                .await
                .err()
                .map(|e| format!("write events: {e}"))
        } else {
            None
        }
    },);
    let samples_written = samples_batch.rows_written;
    let wide_written = wide_batch.rows_written;
    let write_err = samples_batch
        .first_err
        .or(wide_batch.first_err)
        .or(events_err);
    if samples_written + events_written + wide_written > 0 {
        // Fleet answers computed before this write are now stale.
        super::cache::bump_generation();
    }

    // 9. Status (the typed snapshot travels in the outcome; the loop decides
    // whether the stored column needs rewriting).
    status.cycle_ms = started.elapsed().as_millis() as i64;
    match write_err {
        Some(e) => status.last_error = e,
        None => {
            status.last_ok_at = Some(ts(now));
            let mut notes = Vec::new();
            if probes_rbac_denied {
                notes.push(
                    "pod probes skipped: cluster RBAC denies pods/proxy and pods/portforward (collecting pod status, events & metrics-server)".into(),
                );
            } else if !denied_namespaces.is_empty() {
                notes.push(format!(
                    "pod probes skipped in namespace(s) {} (RBAC denies pods/proxy and pods/portforward)",
                    denied_namespaces.join(", ")
                ));
            }
            if parse_errors > 0 {
                notes.push(format!("{parse_errors} parse error(s)"));
            }
            if capped > 0 {
                notes.push(format!("series_capped on {capped} probe(s)"));
            }
            let interval_ms = i64::from(cfg.interval_secs.max(probes::MIN_INTERVAL)) * 1000;
            let pool_cap = state.forwards.cap();
            if transport_used == Some(TransportUsed::PortForward) && target_count > pool_cap {
                notes.push(format!(
                    "port-forward: {target_count} pods rotate through a pool of {pool_cap}"
                ));
            }
            if transport_used == Some(TransportUsed::PortForward) && status.cycle_ms > interval_ms {
                notes.push(format!(
                    "port-forward transport: cycle took {} s, longer than the {} s interval",
                    status.cycle_ms / 1000,
                    interval_ms / 1000
                ));
            }
            status.last_error = notes.join("; ");
        }
    }
    CycleOutcome {
        status,
        snapshot: Some(cur),
        samples_written,
        events_written,
        unreachable: false,
    }
}

/// The per-cluster loop. Returns when cancelled, when the config is removed
/// or disabled, or when the cluster row is gone.
pub async fn run_loop<S: K8sCtx>(ctx: S, cluster_id: Id, cancel: Arc<AtomicBool>) {
    run_loop_inner(&ctx, cluster_id, cancel).await;
}

async fn run_loop_inner(ctx: &dyn K8sCtx, cluster_id: Id, cancel: Arc<AtomicBool>) {
    let repo = K8sMonitorRepo::new(ctx.pool());
    let Some(sink) = ctx.monitor_sink() else {
        tracing::warn!(cluster = %cluster_id, "k8s monitor: no sink; loop not started");
        return;
    };
    let mut schema_ready = false;
    let mut schema_failures: u32 = 0;
    let mut failures: u32 = 0;
    // The cluster's long-lived `kubectl proxy`, transport decision and
    // port-forwards, reused across cycles; dropped (children killed, socket
    // dir removed) when the loop ends or is aborted by the supervisor.
    let mut state = LoopState::default();
    // When this loop last considered trimming rows past the retention.
    let mut last_purge: Option<Instant> = None;
    // What this loop last stored: the typed snapshot (the write-on-change
    // baseline and the next cycle's `prev`, so the row isn't re-read and
    // re-parsed every cycle) and that cycle's time. `None` = read the row.
    let mut last: Option<(Arc<Snapshot>, Option<String>)> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(Some(row)) = repo.get_config(cluster_id.as_str()).await else {
            return;
        };
        if !row.enabled {
            return;
        }
        let cfg = probes::from_row(&row);
        let cluster = match Clusters::new(ctx).get(&cluster_id).await {
            Ok(c) => c,
            Err(_) => return,
        };
        let interval = Duration::from_secs(u64::from(cfg.interval_secs.max(probes::MIN_INTERVAL)));

        if !schema_ready {
            if !sink.available() {
                let mut st = repo
                    .get_status(cluster_id.as_str())
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| K8sMonitorStatusRow::empty(cluster_id.as_str()));
                st.last_error = "usage engine (ClickHouse) is not available".into();
                let _ = repo.upsert_status(&st).await;
                sleep_or_cancel(interval, &cancel).await;
                continue;
            }
            match schema::ensure(sink.as_ref(), cfg.retention_days).await {
                Ok(()) => {
                    let _ = sink
                        .exec(&schema::alter_ttl_sql(
                            cfg.retention_days.max(largest_retention(&repo).await),
                        ))
                        .await;
                    schema_ready = true;
                }
                Err(e) => {
                    schema_failures = schema_failures.saturating_add(1);
                    let wait = failure_backoff(interval, schema_failures);
                    let mut st = repo
                        .get_status(cluster_id.as_str())
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| K8sMonitorStatusRow::empty(cluster_id.as_str()));
                    st.last_error = format!("monitor storage initialization failed: {e}");
                    let _ = repo.upsert_status(&st).await;
                    tracing::warn!(cluster = %cluster_id, retry_secs = wait.as_secs(), "k8s monitor: schema init failed: {e}");
                    sleep_or_cancel(wait, &cancel).await;
                    continue;
                }
            }
        }

        if last.is_none() {
            if let Ok(Some(meta)) = repo.get_status_meta(cluster_id.as_str()).await {
                let snap =
                    super::latest::load(&repo, cluster_id.as_str(), meta.last_cycle_at.as_deref())
                        .await;
                last = Some((snap, meta.last_cycle_at));
            }
        }
        let empty = Snapshot::new();
        let prev: &Snapshot = last.as_ref().map(|(snap, _)| &**snap).unwrap_or(&empty);
        let prev_at = last
            .as_ref()
            .and_then(|(_, at)| at.as_deref())
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc));

        let out = crate::cli::background(run_cycle_with(
            ctx,
            &cluster,
            &cfg,
            prev,
            prev_at,
            sink.as_ref(),
            &mut state,
        ))
        .await;
        let ok = out.status.last_ok_at.is_some();
        let cur: Option<Arc<Snapshot>> = out.snapshot.map(Arc::new);
        let baseline = last.as_ref().map(|(snap, _)| snap.clone());
        match store_status(&repo, &out.status, cur.as_ref(), baseline.as_ref()).await {
            Ok(_) => {
                // A failed sweep keeps the stored snapshot as the baseline;
                // the cycle time still moves on (as the stored row does).
                let snap = cur.or(baseline).unwrap_or_default();
                super::latest::publish(
                    cluster_id.as_str(),
                    out.status.last_cycle_at.clone(),
                    snap.clone(),
                );
                last = Some((snap, out.status.last_cycle_at.clone()));
            }
            Err(e) => {
                tracing::warn!(cluster = %cluster_id, "k8s monitor: status write failed: {e}");
                // Unknown what's stored now: re-read next cycle.
                last = None;
            }
        }
        let _ = ctx.events().send(Event::K8sMonitorCycle {
            cluster_id: cluster_id.clone(),
            ok,
            pods_scraped: out.status.pods_scraped.max(0) as u32,
            pods_failed: out.status.pods_failed.max(0) as u32,
            cycle_ms: out.status.cycle_ms.max(0) as u64,
        });
        tracing::debug!(
            cluster = %cluster_id, ok, samples = out.samples_written, events = out.events_written,
            ms = out.status.cycle_ms, "k8s monitor cycle"
        );

        // Trim clusters that keep less than the table TTL — at most daily,
        // and only when the TTL (the largest enabled retention) is longer than
        // this cluster's retention; otherwise the TTL already drops the rows.
        if ok && last_purge.is_none_or(|t| t.elapsed() >= PURGE_EVERY) {
            last_purge = Some(Instant::now());
            if needs_purge(cfg.retention_days, largest_retention(&repo).await) {
                let cutoff = purge_cutoff_date(Utc::now(), cfg.retention_days);
                for q in schema::purge_cluster_sql(cluster_id.as_str(), Some(&cutoff)) {
                    if let Err(e) = sink.exec(&q).await {
                        tracing::debug!("k8s monitor purge: {e}");
                    }
                }
            }
        }

        let wait = if out.unreachable {
            failures = failures.saturating_add(1);
            failure_backoff(interval, failures)
        } else {
            failures = 0;
            let elapsed = Duration::from_millis(out.status.cycle_ms.max(0) as u64);
            interval.saturating_sub(elapsed)
        };
        sleep_or_cancel(wait, &cancel).await;
    }
}

fn failure_backoff(interval: Duration, failures: u32) -> Duration {
    let mult = 2u32.saturating_pow(failures.min(10));
    interval.saturating_mul(mult).min(MAX_BACKOFF).max(interval)
}

/// A per-cluster purge is only needed when the cluster keeps fewer days than
/// the shared table TTL.
fn needs_purge(retention_days: u32, table_ttl_days: u32) -> bool {
    retention_days.clamp(1, 90) < table_ttl_days
}

/// Purge cutoff date (`YYYY-MM-DD`) using the same `1..=90` clamp as
/// [`needs_purge`] so `retention_days == 0` never deletes today's data and
/// extreme values never overflow `chrono::Duration::days`.
fn purge_cutoff_date(now: DateTime<Utc>, retention_days: u32) -> String {
    (now - chrono::Duration::days(i64::from(retention_days.clamp(1, 90))))
        .format("%Y-%m-%d")
        .to_string()
}

async fn largest_retention(repo: &K8sMonitorRepo) -> u32 {
    repo.list_enabled()
        .await
        .map(|rows| {
            rows.iter()
                .map(|r| r.retention_days.clamp(1, 90) as u32)
                .max()
                .unwrap_or(14)
        })
        .unwrap_or(14)
}

/// One timer for the whole wait (was 1 s slices: a wake-up a second per
/// monitored cluster, r3-08-07). The supervisor both sets `cancel` and aborts
/// the task, so an abort ends the wait at once; the flag is re-checked at the
/// top of the loop for any other canceller.
async fn sleep_or_cancel(total: Duration, cancel: &AtomicBool) {
    if !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(total).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_volume_and_duration_distinguish_missing_and_zero_replies() {
        let failed = probe_totals(1, None);
        assert_eq!(failed.samples.len(), 1);
        assert_eq!(failed.samples[0].metric, "otto_probe_failures");
        for values in [(0, 0), (4096, 350)] {
            let parsed = probe_totals(1, Some(values));
            let value = |name: &str| {
                parsed
                    .samples
                    .iter()
                    .find(|s| s.metric == name)
                    .unwrap()
                    .value
            };
            assert_eq!(value("otto_probe_failures"), 1.0);
            assert_eq!(value("otto_probe_response_bytes"), values.0 as f64);
            assert_eq!(value("otto_probe_slowest_ms"), values.1 as f64);
        }
    }

    /// integrations-6-04: a gateway 401 is a rejected credential (the cycle
    /// drops the proxy so `ensure` restarts it), not cluster RBAC; a 403 stays
    /// RBAC and keeps the proxy.
    #[test]
    fn gateway_401_is_credentials_rejected_not_rbac() {
        assert!(matches!(metrics_denial(401), Some(Error::Unauthorized)));
        match metrics_denial(403) {
            Some(Error::Forbidden(m)) => assert!(m.starts_with("cluster RBAC"), "{m}"),
            other => panic!("403 must stay RBAC, got {other:?}"),
        }
        assert!(metrics_denial(200).is_none());
        assert!(metrics_denial(503).is_none());
        assert!(METRICS_CREDENTIALS_REJECTED.starts_with("forbidden: credentials rejected"));
        assert!(!METRICS_CREDENTIALS_REJECTED.contains("RBAC"));
        // No gateway: nothing to drop, and nothing invented.
        let mut slot: Option<KubeProxy> = None;
        drop_rejected_gateway(&mut slot, true);
        assert!(slot.is_none());
    }

    #[test]
    fn repeated_failures_back_off_without_shortening_configured_interval() {
        let interval = Duration::from_secs(60);
        assert_eq!(failure_backoff(interval, 1), Duration::from_secs(120));
        assert_eq!(failure_backoff(interval, 2), Duration::from_secs(240));
        assert_eq!(failure_backoff(interval, u32::MAX), MAX_BACKOFF);
        let slow = Duration::from_secs(1800);
        assert_eq!(failure_backoff(slow, 10), slow);
    }

    #[tokio::test]
    async fn status_rewrites_the_snapshot_only_when_it_changed() {
        let pool = otto_state::db::test_pool().await;
        sqlx::query(
            "INSERT INTO k8s_clusters (id, name, source, context_name, environment, created_at, updated_at)
             VALUES ('c1', 'C', 'imported', 'ctx', 'dev', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let repo = K8sMonitorRepo::new(pool);
        let mut st = K8sMonitorStatusRow::empty("c1");
        let pod = |phase: &str| PodSnap {
            namespace: "ns".into(),
            name: "p".into(),
            phase: phase.into(),
            ..PodSnap::default()
        };
        let snap = |phase: &str| {
            let mut m = Snapshot::new();
            m.insert("ns/p".into(), pod(phase));
            Arc::new(m)
        };
        let running = snap("Running");
        // First write (no baseline): snapshot stored.
        assert!(store_status(&repo, &st, Some(&running), None)
            .await
            .unwrap());
        // Same snapshot again (a fresh, equal value): the status fields move,
        // the snapshot isn't rewritten.
        st.cycle_ms = 77;
        assert!(
            !store_status(&repo, &st, Some(&snap("Running")), Some(&running))
                .await
                .unwrap()
        );
        assert_eq!(repo.get_status("c1").await.unwrap().unwrap().cycle_ms, 77);
        // A failed cycle (no snapshot) keeps the stored one.
        assert!(!store_status(&repo, &st, None, Some(&running))
            .await
            .unwrap());
        // A changed snapshot is written.
        assert!(
            store_status(&repo, &st, Some(&snap("Failed")), Some(&running))
                .await
                .unwrap()
        );
        assert_eq!(
            repo.get_status("c1").await.unwrap().unwrap().snapshot["ns/p"]["phase"],
            "Failed"
        );
    }

    #[test]
    fn transport_cache_expires_and_follows_the_config() {
        let mut st = LoopState::default();
        let t0 = Instant::now();
        assert_eq!(
            cached_transport(&st.transport, "ns-a", Transport::Auto, t0),
            None
        );
        remember_transport(
            &mut st.transport,
            "ns-a",
            Transport::Auto,
            TransportUsed::Proxy,
            t0,
        );
        remember_transport(
            &mut st.transport,
            "ns-b",
            Transport::Auto,
            TransportUsed::None,
            t0,
        );
        assert_eq!(
            cached_transport(
                &st.transport,
                "ns-a",
                Transport::Auto,
                t0 + Duration::from_secs(59 * 60)
            ),
            Some(TransportUsed::Proxy)
        );
        assert_eq!(
            cached_transport(&st.transport, "ns-b", Transport::Auto, t0),
            Some(TransportUsed::None),
            "RBAC denial in ns-b stays isolated to ns-b"
        );
        assert_eq!(
            cached_transport(&st.transport, "ns-a", Transport::Auto, t0 + TRANSPORT_TTL),
            None,
            "re-sniffed hourly"
        );
        assert_eq!(
            cached_transport(&st.transport, "ns-a", Transport::PortForward, t0),
            None,
            "a config change re-decides"
        );
    }

    #[test]
    fn status_rows_only_for_changed_pods() {
        let mut a = PodSnap {
            phase: "Running".into(),
            ready: true,
            mem_limit: 100,
            ..PodSnap::default()
        };
        assert!(status_changed(&a, None), "new pod");
        let b = a.clone();
        assert!(!status_changed(&a, Some(&b)));
        a.ready = false;
        assert!(status_changed(&a, Some(&b)));
        a.ready = true;
        a.created = "2026-01-01T00:00:00Z".into();
        assert!(
            !status_changed(&a, Some(&b)),
            "age is derivable, never a change"
        );
    }

    #[test]
    fn event_watch_lines_parse_incrementally() {
        let now = Utc::now();
        let t = now.to_rfc3339();
        let body = format!(
            "{}\n{}\n",
            json!({"type":"ADDED","object":{"reason":"BackOff","lastTimestamp":t,"metadata":{"namespace":"ns","resourceVersion":"41"},"involvedObject":{"kind":"Pod","name":"p"}}}),
            json!({"type":"MODIFIED","object":{"reason":"Pulled","lastTimestamp":t,"metadata":{"namespace":"ns","resourceVersion":"42"}}}),
        );
        let (hints, rv) = parse_event_watch(&body, None).unwrap();
        assert_eq!(hints.len(), 1, "only kept reasons");
        assert_eq!(hints[0].reason, "BackOff");
        assert_eq!(rv.as_deref(), Some("42"));
        assert_eq!(parse_event_watch("", None).unwrap().1, None);
        let expired = json!({"type":"ERROR","object":{"kind":"Status","code":410}}).to_string();
        assert!(parse_event_watch(&expired, None).is_none(), "410 → relist");
    }

    use crate::monitor::classify::{Class, ContainerSnap};

    fn fixture_pod() -> PodSnap {
        let mut containers = BTreeMap::new();
        containers.insert(
            "auditlog".to_string(),
            ContainerSnap {
                restarts: 2,
                ..ContainerSnap::default()
            },
        );
        PodSnap {
            namespace: "mscasino".into(),
            name: "auditlog-7c8dc556fb-fpzfd".into(),
            phase: "Running".into(),
            ready: true,
            workload_kind: "deployment".into(),
            workload: "auditlog".into(),
            containers,
            mem_limit: 256 * 1024 * 1024,
            cpu_request: 100,
            created: "2026-09-01T00:00:00Z".into(),
            ..PodSnap::default()
        }
    }

    #[test]
    fn purge_only_when_retention_is_below_the_table_ttl() {
        assert!(!needs_purge(14, 14), "TTL already trims");
        assert!(!needs_purge(30, 14), "longer than the TTL: nothing to trim");
        assert!(needs_purge(7, 14));
        assert!(needs_purge(0, 14), "floor of one day");
    }

    #[test]
    fn samples_ndjson_rows_carry_workload_and_labels() {
        let pod = fixture_pod();
        let s = vec![Sample {
            metric: "mem_sys_bytes".into(),
            labels: BTreeMap::new(),
            value: 1.0,
        }];
        let mut extra = BTreeMap::new();
        extra.insert("version".to_string(), "5.02.25".to_string());
        let nd = samples_ndjson("c1", Utc::now(), &pod, "auditlog", &s, &extra);
        let row: Value = serde_json::from_str(nd.lines().next().unwrap()).unwrap();
        assert_eq!(row["workload"], "auditlog");
        assert_eq!(row["workload_kind"], "deployment");
        assert_eq!(row["labels"]["version"], "5.02.25");
        assert_eq!(row["metric"], "mem_sys_bytes");
        assert_eq!(row["cluster_id"], "c1");
        assert!(row["ts"].as_str().unwrap().ends_with('Z'));
    }

    #[test]
    fn metrics_server_containers_sum_into_one_pod_sample() {
        let s = metrics_server_samples([(100, 300), (20, 50)].into_iter());
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].metric.as_str(), s[0].value), ("cpu_millis", 120.0));
        assert_eq!(
            (s[1].metric.as_str(), s[1].value),
            ("mem_working_set_bytes", 350.0)
        );
    }

    #[test]
    fn status_samples_cover_the_six_metrics() {
        let s = status_samples(&fixture_pod(), Utc::now());
        let names: Vec<&str> = s.iter().map(|x| x.metric.as_str()).collect();
        assert_eq!(names, STATUS_METRICS.to_vec());
        assert_eq!(s[0].value, 2.0);
        assert_eq!(s[3].value, (256 * 1024 * 1024) as f64);
        assert!(s[5].value > 0.0);
    }

    #[test]
    fn events_ndjson_encodes_class_and_detail() {
        let c = Classified {
            kind: "restart",
            class: Class::Oom,
            namespace: "ns".into(),
            workload_kind: "deployment".into(),
            workload: "frb".into(),
            pod: "frb-1".into(),
            container: "frb".into(),
            reason: "OOMKilled".into(),
            exit_code: 137,
            signal: 9,
            termination_message: "fatal: heap exhausted".into(),
            waiting_reason: String::new(),
            waiting_message: String::new(),
            pod_uid: "uid-1".into(),
            planned_by: String::new(),
            churn_action: String::new(),
            prev_restarts: 0,
            next_restarts: 1,
            at: "2026-09-05T08:00:00Z".into(),
        };
        let ev = EventHint {
            namespace: "ns".into(),
            reason: "OOMKilling".into(),
            message: "Memory cgroup out of memory".into(),
            at: Utc::now(),
            involved_kind: "Pod".into(),
            involved_name: "frb-1".into(),
            involved_uid: "uid-1".into(),
            involved_container: "frb".into(),
        };
        let nd = events_ndjson("c1", Utc::now(), &[c], &[ev], &Snapshot::new());
        let lines: Vec<Value> = nd
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["kind"], "restart");
        assert_eq!(lines[0]["class"], "oom");
        assert_eq!(lines[0]["exit_code"], 137);
        let detail: Value = serde_json::from_str(lines[0]["detail"].as_str().unwrap()).unwrap();
        assert_eq!(detail["next_restarts"], 1);
        assert_eq!(lines[1]["kind"], "k8s_event");
        assert_eq!(lines[1]["reason"], "OOMKilling");
    }

    #[test]
    fn monitor_observes_current_event_series() {
        let now = Utc::now();
        let list = json!({"items":[{"reason":"OOMKilling","eventTime":"2020-01-01T00:00:00Z",
            "series":{"lastObservedTime":now.to_rfc3339()}}]});
        let hints = parse_event_hints(&list, Some(now - chrono::Duration::minutes(1)));
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].at, now);
    }

    #[test]
    fn replacement_pod_does_not_inherit_a_probe_version() {
        let pod = PodSnap {
            uid: "first".into(),
            version: "old".into(),
            images: vec!["api:new".into()],
            ..Default::default()
        };
        let replacement = PodSnap {
            uid: "second".into(),
            version: String::new(),
            ..pod.clone()
        };
        let prev = Snapshot::from([("ns/api-0".into(), pod)]);
        let mut cur = Snapshot::from([("ns/api-0".into(), replacement)]);
        apply_pod_versions(&mut cur, &prev, Vec::new());
        assert_eq!(cur["ns/api-0"].version, "new");
        assert!(status_changed(&cur["ns/api-0"], prev.get("ns/api-0")));
    }

    #[test]
    fn monitoring_uses_the_same_pod_cpu_total_as_inventory() {
        let metrics = resources::parse_pod_metrics(&json!({"items":[{"containers":[
            {"usage":{"cpu":"400000n"}},{"usage":{"cpu":"400u"}}]}]}));
        let samples = pod_metric_samples(&metrics[0]);
        assert_eq!(samples[0].value, 1.0);
    }

    #[test]
    fn only_applied_actions_explain_planned_churn() {
        assert!(!action_applied(
            "k8s.action.restart",
            &json!({"ok":false,"steps":[]})
        ));
        assert!(!action_applied(
            "k8s.action.rollout_status",
            &json!({"ok":true})
        ));
        assert!(action_applied("k8s.action.restart", &json!({"ok":true})));
        assert!(action_applied(
            "k8s.action.rollout_promote",
            &json!({"ok":false,"steps":[{"status":"done"},{"status":"failed"}]})
        ));
    }

    #[test]
    fn event_hints_filter_reasons_and_since() {
        let list = json!({"items":[
            {"reason":"OOMKilling","message":"m","lastTimestamp":"2026-09-05T08:00:00Z","involvedObject":{"kind":"Pod","name":"p","namespace":"ns"},"metadata":{"namespace":"ns"}},
            {"reason":"Scheduled","message":"m","lastTimestamp":"2026-09-05T08:00:00Z","involvedObject":{"kind":"Pod","name":"p","namespace":"ns"}},
            {"reason":"Killing","message":"old","lastTimestamp":"2026-09-05T07:00:00Z","involvedObject":{"kind":"Pod","name":"p","namespace":"ns"}}
        ]});
        let since = DateTime::parse_from_rfc3339("2026-09-05T07:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let h = parse_event_hints(&list, Some(since));
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].reason, "OOMKilling");
        assert_eq!(h[0].namespace, "ns");
        assert_eq!(parse_event_hints(&list, None).len(), 2);
    }

    #[tokio::test]
    async fn ndjson_batcher_flushes_incrementally_at_byte_limit() {
        use std::sync::Mutex;

        struct RecordingSink {
            batches: Mutex<Vec<(String, String)>>,
        }

        impl MonitorSink for RecordingSink {
            fn available(&self) -> bool {
                true
            }
            fn exec<'a>(
                &'a self,
                _sql: &'a str,
            ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<()>> {
                Box::pin(async { Ok(()) })
            }
            fn insert_ndjson<'a>(
                &'a self,
                table: &'a str,
                ndjson: &'a str,
            ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<()>> {
                self.batches
                    .lock()
                    .unwrap()
                    .push((table.to_string(), ndjson.to_string()));
                Box::pin(async { Ok(()) })
            }
            fn query_rows<'a>(
                &'a self,
                _sql: &'a str,
            ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<Vec<Value>>> {
                Box::pin(async { Ok(Vec::new()) })
            }
        }

        let sink = RecordingSink {
            batches: Mutex::new(Vec::new()),
        };
        let mut batcher = NdjsonBatcher::with_limit(&sink, "k8s_samples", "samples", 20);
        batcher.push("{\"a\":1}\n").await;
        assert!(sink.batches.lock().unwrap().is_empty());
        batcher.push("{\"a\":2}\n{\"a\":3}\n").await;
        assert_eq!(sink.batches.lock().unwrap().len(), 1);
        assert!(
            batcher.buf.is_empty(),
            "buffer cleared after incremental flush"
        );
        batcher.push("{\"a\":4}\n").await;
        batcher.flush().await;
        assert_eq!(sink.batches.lock().unwrap().len(), 2);
        assert_eq!(batcher.rows_written, 4);
        assert!(batcher.first_err.is_none());
    }

    #[test]
    fn gateway_paths_encode_namespace_and_resource_version() {
        let watch = namespace_events_watch_path("ns/../secrets", "123&limit=1#frag");
        assert!(watch.starts_with("/api/v1/namespaces/ns%2F..%2Fsecrets/events?watch=1&resourceVersion=123%26limit%3D1%23frag&"));
        assert_eq!(
            namespace_events_path("a/b?c=1"),
            "/api/v1/namespaces/a%2Fb%3Fc%3D1/events"
        );
        assert_eq!(
            namespace_pods_path("a/b?c=1"),
            "/api/v1/namespaces/a%2Fb%3Fc%3D1/pods"
        );
        assert_eq!(
            namespace_metrics_path("a/b?c=1"),
            "/apis/metrics.k8s.io/v1beta1/namespaces/a%2Fb%3Fc%3D1/pods"
        );
    }

    #[test]
    fn purge_cutoff_date_clamps_retention_days_to_match_needs_purge() {
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(purge_cutoff_date(now, 0), "2026-06-14");
        assert_eq!(purge_cutoff_date(now, 1), "2026-06-14");
        assert_eq!(purge_cutoff_date(now, u32::MAX), "2026-03-17");
    }
}
