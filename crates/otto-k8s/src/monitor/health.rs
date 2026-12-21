//! Per-workload statistics (the dashboard's workloads table) and the compact
//! `k8s_health` digest an agent can reason over (spec "`k8s_health` MCP
//! tool"). Both are assembled from a handful of ClickHouse queries plus the
//! collector's last pod snapshot (pod counts, memory limits, workload kinds
//! come from the snapshot — they are exact and free).

use std::collections::BTreeMap;

use chrono::Duration;
use otto_core::Result;
use otto_state::{K8sCluster, K8sMonitorStatusRow};
use serde::Serialize;
use serde_json::{json, Value};

use super::classify::{PodSnap, Snapshot};
use super::queries::{self, Level, WSpan};
use super::schema::sql_str;
use crate::MonitorSink;

/// Memory ≥ this % of the limit is an outlier.
pub const MEM_PCT: f64 = 85.0;
/// Memory growth over the window ≥ this % is an outlier.
pub const MEM_TREND_PCT: f64 = 25.0;
/// Error rate ≥ `ERR_MULT` × baseline **and** ≥ `ERR_MIN_PCT` is a spike.
pub const ERR_MULT: f64 = 3.0;
pub const ERR_MIN_PCT: f64 = 1.0;
/// p95 ≥ this × baseline is a spike.
pub const P95_MULT: f64 = 3.0;
/// Lists in the digest are truncated to this many entries.
pub const LIST_CAP: usize = 20;
/// Sample lookback for "latest" gauges (covers a slow cycle at 60 s intervals).
const LATEST_SECS: i64 = 15 * 60;

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct RestartCounts {
    pub oom: u32,
    pub crash: u32,
    pub probe: u32,
    pub unknown: u32,
}

impl RestartCounts {
    pub fn total(&self) -> u32 {
        self.oom + self.crash + self.probe + self.unknown
    }
    fn bump(&mut self, class: &str, n: u32) {
        match class {
            "oom" => self.oom += n,
            "crash" => self.crash += n,
            "probe" => self.probe += n,
            _ => self.unknown += n,
        }
    }
}

/// One pod of a workload — the per-pod view that shows the single misbehaving
/// replica a per-service average would hide.
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct PodStat {
    pub pod: String,
    pub node: String,
    pub phase: String,
    pub ready: bool,
    pub version: String,
    pub probe_failures: Option<u32>,
    pub memory_observed: bool,
    pub metrics_observed: Option<bool>,
    /// Latest memory sample (see memory_observed for coverage).
    pub mem_bytes: f64,
    pub mem_limit: f64,
    /// % of this pod's own limit (0 when unlimited / unsampled).
    pub mem_pct: f64,
    /// Lifetime `restartCount` (sum over containers) from the sweep.
    pub restarts_lifetime: i64,
    /// Unplanned restarts inside the window (from classified events).
    pub restarts: RestartCounts,
    pub crashloop: bool,
    pub age_seconds: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct WorkloadStat {
    pub namespace: String,
    pub workload: String,
    pub kind: String,
    pub pods: u32,
    pub ready: u32,
    /// Sum over pods — capacity view (cluster card); per-pod numbers below.
    pub mem_bytes: f64,
    pub mem_limit: f64,
    /// % of limit for the WORST pod (0 when no limit / no sample).
    pub mem_pct: f64,
    /// Per-pod memory: average and the hungriest pod.
    pub mem_avg: f64,
    pub mem_max: f64,
    pub mem_max_pod: String,
    /// Pods sampled for memory this window (0 ⇒ the memory columns are empty).
    pub mem_sampled: u32,
    pub probe_failures: u32,
    pub probe_sampled: u32,
    pub metrics_sampled: u32,
    pub pods_detail: Vec<PodStat>,
    /// Δ% of memory across the window (`None` = no baseline sample).
    pub mem_trend_pct: Option<f64>,
    pub restarts: RestartCounts,
    pub churn_planned: u32,
    pub churn_unknown: u32,
    pub rps: f64,
    pub err_pct: f64,
    pub err_pct_baseline: f64,
    pub rps_baseline: f64,
    /// `p95` | `avg` | `` (no latency data).
    pub latency_kind: String,
    pub latency_ms: f64,
    pub latency_baseline_ms: f64,
    pub versions: Vec<String>,
    pub crashloop: u32,
}

fn f(v: &Value, k: &str) -> f64 {
    v.get(k)
        .and_then(|x| {
            x.as_f64()
                .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0.0)
}
fn st<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn key(ns: &str, wl: &str) -> String {
    format!("{ns}/{wl}")
}

/// Seed one stat per workload from the pod snapshot.
fn seed_from_snapshot(snap: &Snapshot, ns: Option<&str>) -> BTreeMap<String, WorkloadStat> {
    let mut m: BTreeMap<String, WorkloadStat> = BTreeMap::new();
    for p in snap.values() {
        if let Some(n) = ns {
            if !n.is_empty() && p.namespace != n {
                continue;
            }
        }
        let e = m
            .entry(key(&p.namespace, &p.workload))
            .or_insert_with(|| WorkloadStat {
                namespace: p.namespace.clone(),
                workload: p.workload.clone(),
                kind: p.workload_kind.clone(),
                ..WorkloadStat::default()
            });
        e.pods += 1;
        if let Some(failures) = p.probe_failures {
            e.probe_sampled += 1;
            e.probe_failures += failures;
        }
        if p.metrics_observed == Some(true) {
            e.metrics_sampled += 1;
        }
        if p.ready {
            e.ready += 1;
        }
        e.mem_limit += p.mem_limit as f64;
        let crashloop = p
            .containers
            .values()
            .any(|c| c.waiting_reason == "CrashLoopBackOff");
        if crashloop {
            e.crashloop += 1;
        }
        let age = chrono::DateTime::parse_from_rfc3339(&p.created)
            .map(|t| {
                (chrono::Utc::now() - t.with_timezone(&chrono::Utc))
                    .num_seconds()
                    .max(0)
            })
            .unwrap_or(0);
        e.pods_detail.push(PodStat {
            pod: p.name.clone(),
            metrics_observed: p.metrics_observed,
            probe_failures: p.probe_failures,
            node: p.node.clone(),
            phase: p.phase.clone(),
            ready: p.ready,
            version: p.version.clone(),
            mem_limit: p.mem_limit as f64,
            restarts_lifetime: p.containers.values().map(|c| c.restarts).sum(),
            crashloop,
            age_seconds: age,
            ..PodStat::default()
        });
    }
    for s in m.values_mut() {
        s.pods_detail.sort_by(|a, b| a.pod.cmp(&b.pod));
        // Versions straight from the snapshot (what the probes reported,
        // carried across cycles) — no ClickHouse scan of every series.
        for p in &s.pods_detail {
            if !p.version.is_empty() && !s.versions.contains(&p.version) {
                s.versions.push(p.version.clone());
            }
        }
    }
    m
}

pub fn coverage(stats: &[WorkloadStat]) -> Value {
    json!({
        "pods": stats.iter().map(|s| s.pods).sum::<u32>(),
        "memory": stats.iter().map(|s| s.mem_sampled).sum::<u32>(),
        "metrics_server": stats.iter().map(|s| s.metrics_sampled).sum::<u32>(),
        "probes": stats.iter().map(|s| s.probe_sampled).sum::<u32>(),
        "failed_probes": stats.iter().map(|s| s.probe_failures).sum::<u32>(),
    })
}

/// Everything the workloads table / digest needs, one row per workload.
pub async fn workload_stats(
    sink: &dyn MonitorSink,
    cluster_id: &str,
    snap: &Snapshot,
    ns: Option<&str>,
    window: Duration,
) -> Result<Vec<WorkloadStat>> {
    let cids = vec![cluster_id.to_string()];
    let secs = window.num_seconds();
    let mut stats = seed_from_snapshot(snap, ns);

    // Every query below is independent — issue them together. Rates,
    // latency and the memory baseline come from the wide workload tiers
    // (one row per workload per bucket); window totals are stitched from
    // closed coarse buckets + a fine open edge, and closed parts (the 24 h
    // baseline, the memory slice) are served from the closed-span cache.
    let now = queries::now_secs();
    let filter = format!(
        " AND cluster_id = {}{}",
        sql_str(cluster_id),
        ns.filter(|n| !n.is_empty())
            .map(|n| format!(" AND namespace = {}", sql_str(n)))
            .unwrap_or_default()
    );
    let parts_now = WSpan::plan_total(now, secs, 0);
    let parts_then = WSpan::plan_total(now, secs + 86_400, secs);
    let parts_mem = WSpan::plan_total(now, secs + LATEST_SECS, (secs - LATEST_SECS).max(1));
    let (secs_now, secs_then) = (
        queries::parts_secs(&parts_now, now),
        queries::parts_secs(&parts_then, now),
    );
    let q_mem_now = queries::latest_memory_sql(&cids, ns, LATEST_SECS);
    let q_restarts = queries::restart_counts_sql(&cids, ns, window);
    let wl = Level::Workload;
    let (mem_now, restarts, now_t, then_t, mem_then) = tokio::join!(
        sink.query_rows(&q_mem_now),
        sink.query_rows(&q_restarts),
        queries::wide_totals(sink, &parts_now, now, wl, wl, &filter),
        async {
            queries::wide_totals(sink, &parts_then, now, wl, wl, &filter)
                .await
                .unwrap_or_default()
        },
        async {
            if secs > LATEST_SECS {
                queries::wide_totals(sink, &parts_mem, now, wl, wl, &filter)
                    .await
                    .unwrap_or_default()
            } else {
                Default::default()
            }
        },
    );
    let (mem_now, restarts, now_t) = (mem_now?, restarts?, now_t?);
    let wkey = |k: &queries::RowKey| key(&k.1, &k.2);

    // Memory now + at the start of the window (trend).
    // Baseline for the trend: AVERAGE per pod at the start of the window (a
    // sum would explode when the first cycle scraped 2 of 15 pods).
    let mem_then_by_wl: BTreeMap<String, f64> = mem_then
        .iter()
        .map(|(k, t)| (wkey(k), t.mem_avg_per_pod()))
        .collect();
    // Pre-index pod positions per workload so memory sample attachment is O(1)
    // instead of O(P^2) linear scans across `pods_detail`.
    let pod_idx_by_wl: std::collections::HashMap<String, std::collections::HashMap<String, usize>> =
        stats
            .iter()
            .map(|(k, s)| {
                let idx = s
                    .pods_detail
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (p.pod.clone(), i))
                    .collect();
                (k.clone(), idx)
            })
            .collect();
    for r in mem_now {
        let k = key(st(&r, "namespace"), st(&r, "workload"));
        if let Some(s) = stats.get_mut(&k) {
            let mem = f(&r, "mem");

            let pod = st(&r, "pod");
            if let Some(&idx) = pod_idx_by_wl.get(&k).and_then(|m| m.get(pod)) {
                let p = &mut s.pods_detail[idx];
                let observed = f(&r, "observed");
                if observed > 0.0 && observed < (now - p.age_seconds) as f64 {
                    continue; // Name reused after replacement.
                }
                if p.metrics_observed == Some(false) && st(&r, "gauge") == "mem_working_set_bytes" {
                    continue; // A previous cycle does not fill a fresh metrics-server denial.
                }
                p.memory_observed = true;
                p.mem_bytes = mem;
                if p.mem_limit > 0.0 {
                    p.mem_pct = 100.0 * mem / p.mem_limit;
                }
            }
        }
    }
    for (k, s) in stats.iter_mut() {
        // Per-pod view: average + hungriest pod; the workload's % is the WORST
        // pod's share of its own limit (a sum over replicas tells nobody
        // anything about which replica is about to OOM).
        let mut sampled_count = 0u32;
        let mut mem_sum = 0.0f64;
        let mut top_mem = 0.0f64;
        let mut top_idx: Option<usize> = None;
        let mut worst_pct = 0.0f64;
        for (i, p) in s.pods_detail.iter().enumerate() {
            if !p.memory_observed {
                continue;
            }
            sampled_count += 1;
            mem_sum += p.mem_bytes;
            if top_idx.is_none() || p.mem_bytes >= top_mem {
                top_mem = p.mem_bytes;
                top_idx = Some(i);
            }
            if p.mem_pct > worst_pct {
                worst_pct = p.mem_pct;
            }
        }
        s.mem_sampled = sampled_count;
        s.mem_bytes = mem_sum;
        if sampled_count > 0 {
            s.mem_avg = mem_sum / f64::from(sampled_count);
            if let Some(i) = top_idx {
                s.mem_max = s.pods_detail[i].mem_bytes;
                s.mem_max_pod = s.pods_detail[i].pod.clone();
            }
            s.mem_pct = worst_pct;
        }
        if let Some(then_avg) = mem_then_by_wl.get(k) {
            if *then_avg > 0.0 && s.mem_avg > 0.0 {
                s.mem_trend_pct = Some(100.0 * (s.mem_avg - then_avg) / then_avg);
            }
        }
    }

    // Request rates + latency now vs the 24 h baseline (the 24 h preceding
    // the window). Latency: p95 from the histogram, else the sum/count mean;
    // a baseline only counts when it is the same kind.
    for (k, t) in &now_t {
        if let Some(s) = stats.get_mut(&wkey(k)) {
            s.rps = t.req / secs_now as f64;
            s.err_pct = if t.req > 0.0 {
                100.0 * t.err / t.req
            } else {
                0.0
            };
            let (kind, ms) = t.latency();
            if !kind.is_empty() {
                s.latency_kind = kind.into();
                s.latency_ms = ms;
            }
        }
    }
    for (k, t) in &then_t {
        if let Some(s) = stats.get_mut(&wkey(k)) {
            s.rps_baseline = t.req / secs_then as f64;
            s.err_pct_baseline = if t.req > 0.0 {
                100.0 * t.err / t.req
            } else {
                0.0
            };
            let (kind, ms) = t.latency();
            if !kind.is_empty() && (s.latency_kind.is_empty() || s.latency_kind == kind) {
                s.latency_kind = kind.into();
                s.latency_baseline_ms = ms;
            }
        }
    }

    // Restarts / churn.
    for r in restarts {
        // The events table has no namespace filter on workload key; match by workload name within ns.
        // Keyed by (namespace, workload): the same deployment name in two
        // namespaces (gateway in cbo + mscasino) must never share counts.
        let k = key(st(&r, "namespace"), st(&r, "workload"));
        let pod = st(&r, "pod").to_string();
        let n = f(&r, "n") as u32;
        let class = st(&r, "class").to_string();
        let kind = st(&r, "kind").to_string();
        if let Some(s) = stats.get_mut(&k) {
            match kind.as_str() {
                "restart" => {
                    s.restarts.bump(&class, n);
                    if let Some(p) = s.pods_detail.iter_mut().find(|p| p.pod == pod) {
                        p.restarts.bump(&class, n);
                    }
                }
                "churn" => {
                    if class == "planned" || class == "completed" {
                        s.churn_planned += n;
                    } else {
                        s.churn_unknown += n;
                    }
                }
                _ => {}
            }
        }
    }

    Ok(stats.into_values().collect())
}

/// Outlier lists (memory, error rate, latency) — pure, threshold-driven.
pub fn outliers(stats: &[WorkloadStat]) -> (Vec<Value>, Vec<Value>, Vec<Value>) {
    let mut mem: Vec<(f64, Value)> = Vec::new();
    let mut err: Vec<(f64, Value)> = Vec::new();
    let mut lat: Vec<(f64, Value)> = Vec::new();
    for s in stats {
        let trend_hit = s.mem_trend_pct.map(|t| t >= MEM_TREND_PCT).unwrap_or(false);
        if (s.mem_limit > 0.0 && s.mem_pct >= MEM_PCT) || (trend_hit && s.mem_bytes > 0.0) {
            mem.push((
                s.mem_pct.max(s.mem_trend_pct.unwrap_or(0.0)),
                json!({
                    "namespace": s.namespace, "workload": s.workload,
                    "mem": human_bytes(s.mem_bytes), "limit": if s.mem_limit > 0.0 { human_bytes(s.mem_limit) } else { "none".into() },
                    "pct": round1(s.mem_pct),
                    "trend": s.mem_trend_pct.map(|t| format!("{:+.0}%", t)),
                }),
            ));
        }
        if s.rps > 0.0
            && s.err_pct >= ERR_MIN_PCT
            && s.err_pct >= ERR_MULT * s.err_pct_baseline.max(0.1)
        {
            err.push((
                s.err_pct,
                json!({
                    "namespace": s.namespace, "workload": s.workload,
                    "err_pct": round1(s.err_pct), "baseline_pct": round1(s.err_pct_baseline), "rps": round1(s.rps),
                }),
            ));
        }
        if s.latency_ms > 0.0
            && s.latency_baseline_ms > 0.0
            && s.latency_ms >= P95_MULT * s.latency_baseline_ms
        {
            lat.push((
                s.latency_ms,
                json!({
                    "namespace": s.namespace, "workload": s.workload, "kind": s.latency_kind,
                    "ms": round1(s.latency_ms), "baseline_ms": round1(s.latency_baseline_ms),
                }),
            ));
        }
    }
    let take = |mut v: Vec<(f64, Value)>| -> Vec<Value> {
        let ord_f64 = |x: f64| if x.is_finite() { x } else { f64::NEG_INFINITY };
        v.sort_by(|a, b| ord_f64(b.0).total_cmp(&ord_f64(a.0)));
        v.into_iter().take(LIST_CAP).map(|(_, j)| j).collect()
    };
    (take(mem), take(err), take(lat))
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub fn human_bytes(b: f64) -> String {
    if !b.is_finite() || b <= 0.0 {
        return "0B".into();
    }
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = b;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{v:.0}{}", U[i])
    } else {
        format!("{v:.1}{}", U[i])
    }
}

fn pod_counts(snap: &Snapshot, muted: impl Fn(&str, &str) -> bool) -> Value {
    let mut total = 0;
    let mut running = 0;
    let mut pending = 0;
    let mut failed = 0;
    let mut succeeded = 0;
    let mut crashloop = 0;
    for p in snap.values() {
        if muted(&p.namespace, &p.workload) {
            continue;
        }
        total += 1;
        match p.phase.as_str() {
            "Running" => running += 1,
            "Pending" => pending += 1,
            "Failed" => failed += 1,
            "Succeeded" => succeeded += 1,
            _ => {}
        }
        if p.containers
            .values()
            .any(|c| c.waiting_reason == "CrashLoopBackOff")
        {
            crashloop += 1;
        }
    }
    json!({"running": running, "pending": pending, "failed": failed, "succeeded": succeeded, "crashloop": crashloop, "total":total})
}

fn limit_of<'a>(snap: &'a Snapshot, ns: &str, pod: &str) -> Option<&'a PodSnap> {
    snap.get(&super::classify::snap_key(ns, pod))
}

/// The `k8s_health` payload (spec shape). Always small: every list is capped
/// at [`LIST_CAP`] entries.
pub(super) async fn health(
    sink: &dyn MonitorSink,
    cluster: &K8sCluster,
    status: &K8sMonitorStatusRow,
    snap: &Snapshot,
    windows: &[super::maintenance::Window],
    window: Duration,
    window_label: &str,
) -> Result<Value> {
    let cid = cluster.id.to_string();
    let recent_sql = queries::recent_restarts_sql(&cid, window, 500);
    let (mut stats, recent_rows) = tokio::try_join!(
        workload_stats(sink, &cid, snap, None, window),
        sink.query_rows(&recent_sql),
    )?;
    // Only alert calculations are muted. Coverage, collector failures and
    // deployment context remain visible even during planned maintenance.
    let observed = coverage(&stats);
    let muted = |ns: &str, wl: &str| windows.iter().any(|w| w.target.matches(ns, wl));
    stats.retain(|s| !muted(&s.namespace, &s.workload));
    let (mem, err, lat) = outliers(&stats);

    // Per-restart detail lists by class + churn summary.
    let mut restarts: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for c in ["oom", "crash", "probe", "unknown"] {
        restarts.insert(c.to_string(), vec![]);
    }
    let mut churn: BTreeMap<(String, String), (u32, String)> = BTreeMap::new();
    let mut deployments: Vec<Value> = Vec::new();
    for r in recent_rows {
        let kind = st(&r, "kind");
        let class = st(&r, "class").to_string();
        if kind == "version" {
            // "A new version came up": reason is "<from> → <to>".
            let (from, to) = st(&r, "reason")
                .split_once(" → ")
                .unwrap_or(("", st(&r, "reason")));
            if deployments.len() < LIST_CAP {
                deployments.push(json!({
                    "namespace": st(&r, "namespace"), "workload": st(&r, "workload"),
                    "from": from, "to": to, "at": st(&r, "ts"),
                }));
            }
            continue;
        }
        if muted(st(&r, "namespace"), st(&r, "workload")) {
            continue;
        }
        if kind == "restart" {
            let ns = st(&r, "namespace");
            let pod = st(&r, "pod");
            let limit = limit_of(snap, ns, pod).map(|p| p.mem_limit).unwrap_or(0);
            let mut item = json!({
                "namespace": ns, "workload": st(&r, "workload"), "pod": pod, "container": st(&r, "container"),
                "at": st(&r, "ts"), "reason": st(&r, "reason"), "exit_code": f(&r, "exit_code") as i64,
            });
            if class == "oom" {
                item["mem_limit"] = json!(if limit > 0 {
                    human_bytes(limit as f64)
                } else {
                    "none".into()
                });
            }
            let list = restarts.entry(class.clone()).or_default();
            if list.len() < LIST_CAP {
                list.push(item);
            }
        } else if kind == "churn" {
            let detail: Value = serde_json::from_str(st(&r, "detail")).unwrap_or(Value::Null);
            let by = detail
                .get("planned_by")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let e = churn
                .entry((st(&r, "workload").to_string(), class.clone()))
                .or_insert((0, by));
            e.0 += 1;
        }
    }
    let churn_list: Vec<Value> = churn
        .into_iter()
        .take(LIST_CAP)
        .map(|((wl, class), (n, by))| json!({"workload": wl, "class": class, "pods": n, "by": by}))
        .collect();
    let drift: Vec<Value> = stats
        .iter()
        .filter(|s| s.versions.len() > 1)
        .take(LIST_CAP)
        .map(|s| json!({"namespace": s.namespace, "workload": s.workload, "versions": s.versions}))
        .collect();
    let unplanned: u32 = stats.iter().map(|s| s.restarts.total()).sum();

    Ok(json!({
        "cluster": cluster.name,
        "cluster_id": cluster.id,
        "environment": cluster.environment,
        "window": window_label,
        "collected_at": status.last_cycle_at,
        "collector": {
            "enabled": true,
            "ok": status.last_ok_at.is_some() && status.last_error.is_empty(),
            "last_ok_at": status.last_ok_at,
            "error": status.last_error,
            "transport": status.transport_used,
            "metrics_server": status.metrics_server,
            "pods_seen": status.pods_seen,
            "pods_scraped": status.pods_scraped,
            "pods_failed": status.pods_failed,
            "cycle_ms": status.cycle_ms,
        },
        "pods": pod_counts(snap, muted),
        "coverage": observed,
        "maintenance": windows,
        "unplanned_restarts": unplanned,
        "restarts": restarts,
        "churn": churn_list,
        "deployments": deployments,
        "memory_outliers": mem,
        "error_rate": err,
        "latency": lat,
        "drift": drift,
        "thresholds": {
            "mem_pct": MEM_PCT, "mem_trend_pct": MEM_TREND_PCT,
            "err_mult": ERR_MULT, "err_min_pct": ERR_MIN_PCT, "p95_mult": P95_MULT,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat(wl: &str) -> WorkloadStat {
        WorkloadStat {
            namespace: "ns".into(),
            workload: wl.into(),
            kind: "deployment".into(),
            pods: 1,
            ready: 1,
            ..WorkloadStat::default()
        }
    }

    #[test]
    fn outliers_pick_each_kind_once() {
        let mut mem = stat("gofinancial");
        mem.mem_bytes = 1.9 * 1073741824.0;
        mem.mem_limit = 2.0 * 1073741824.0;
        mem.mem_pct = 95.0;
        let mut err = stat("onlineplayer");
        err.rps = 42.0;
        err.err_pct = 4.1;
        err.err_pct_baseline = 0.3;
        let mut lat = stat("slow");
        lat.latency_kind = "p95".into();
        lat.latency_ms = 1800.0;
        lat.latency_baseline_ms = 220.0;
        let mut fine = stat("fine");
        fine.mem_bytes = 100.0;
        fine.mem_limit = 1000.0;
        fine.mem_pct = 10.0;
        fine.rps = 10.0;
        fine.err_pct = 0.5;
        fine.err_pct_baseline = 0.4;
        let (m, e, l) = outliers(&[mem, err, lat, fine]);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0]["workload"], "gofinancial");
        assert_eq!(m[0]["limit"], "2.0GiB");
        assert_eq!(e.len(), 1);
        assert_eq!(e[0]["workload"], "onlineplayer");
        assert_eq!(l.len(), 1);
        assert_eq!(l[0]["workload"], "slow");
    }

    #[test]
    fn memory_trend_alone_is_an_outlier() {
        let mut s = stat("leaky");
        s.mem_bytes = 500.0;
        s.mem_trend_pct = Some(40.0);
        let (m, _, _) = outliers(&[s]);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0]["trend"], "+40%");
    }

    #[test]
    fn error_spike_needs_min_pct() {
        let mut s = stat("tiny");
        s.rps = 5.0;
        s.err_pct = 0.6;
        s.err_pct_baseline = 0.1;
        let (_, e, _) = outliers(&[s]);
        assert!(e.is_empty(), "0.6% is below ERR_MIN_PCT");
    }

    #[test]
    fn human_bytes_units() {
        assert_eq!(human_bytes(512.0), "512B");
        assert_eq!(human_bytes(27.0 * 1048576.0), "27.0MiB");
        assert_eq!(human_bytes(1.5 * 1073741824.0), "1.5GiB");
        assert_eq!(human_bytes(f64::NAN), "0B");
        assert_eq!(human_bytes(f64::INFINITY), "0B");
        assert_eq!(human_bytes(-128.0), "0B");
    }

    #[test]
    fn seed_counts_pods_ready_limits_and_crashloop() {
        use crate::monitor::classify::{snap_key, ContainerSnap};
        let mut snap = Snapshot::new();
        for (name, ready, wait) in [("a-1", true, ""), ("a-2", false, "CrashLoopBackOff")] {
            let mut containers = BTreeMap::new();
            containers.insert(
                "c".to_string(),
                ContainerSnap {
                    waiting_reason: wait.into(),
                    ..ContainerSnap::default()
                },
            );
            snap.insert(
                snap_key("ns", name),
                PodSnap {
                    namespace: "ns".into(),
                    name: name.into(),
                    phase: "Running".into(),
                    ready,
                    workload_kind: "deployment".into(),
                    workload: "a".into(),
                    containers,
                    mem_limit: 100,
                    ..PodSnap::default()
                },
            );
        }
        let m = seed_from_snapshot(&snap, None);
        let s = &m["ns/a"];
        assert_eq!((s.pods, s.ready, s.crashloop), (2, 1, 1));
        assert_eq!(s.mem_limit, 200.0);
        assert!(s.versions.is_empty(), "no version reported");
        assert!(seed_from_snapshot(&snap, Some("other")).is_empty());
        for (k, v) in [("ns/a-1", "1.0"), ("ns/a-2", "1.1")] {
            snap.get_mut(k).unwrap().version = v.into();
        }
        assert_eq!(
            seed_from_snapshot(&snap, None)["ns/a"].versions,
            vec!["1.0", "1.1"]
        );
    }
}
