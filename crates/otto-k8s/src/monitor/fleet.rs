//! Fleet dashboard: ONE view over every monitored cluster, read **only from
//! ClickHouse** (`k8s_samples` + `k8s_events`). Nothing here touches a
//! cluster or the collector's SQLite snapshot — the point is the general
//! picture over a window (restarts / OOMs, memory, req/s, latency), not the
//! live pod status, so the pages keep working for a cluster that is currently
//! unreachable, and every question is one aggregation away.
//!
//! Routes (`/k8s/monitor/fleet/*`, `kubernetes:View`):
//!
//! | route | answers |
//! |---|---|
//! | `filters` | which clusters / namespaces / workloads / pods have data in the window |
//! | `table` | one row per workload (or pod) — restarts by class, churn, memory, rps, 5xx %, latency; sortable |
//! | `series` | time buckets for one metric, one series per cluster / namespace / workload / pod (restarts: per class) |
//! | `events` | the cross-cluster restart / churn timeline, sortable, paged |
//! | `requests` | per (path, method) rps / 5xx % / avg latency — needs `request_labels` on the cluster |
//!
//! Every filter value passes [`queries::ident_ok`] (400 otherwise) and every
//! literal goes through [`sql_str`]; sort keys are allow-listed. Cluster names
//! come from the SQLite registry only to label rows — a cluster whose row is
//! gone still shows under its id, so history never silently disappears.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Extension, Json, Router};
use chrono::Duration;
use otto_core::auth::AuthUser;
use otto_core::domain::User;
use otto_core::Error;
use serde::Deserialize;
use serde_json::{json, Value};

use super::cache;
use super::health::RestartCounts;
use super::queries::{
    self, bucket, code_of, ident_ok, in_list, is_counter, now_secs, parts_secs, series_deltas,
    Level, Span, WSpan, WideMetric, B_UTC, LATENCY_BUCKETS, LATENCY_COUNTS, LATENCY_SUMS,
    MEMORY_GAUGES, REQUEST_COUNTERS,
};
use super::schema::{self, sql_str};

/// Gauge mean / counter increase over the rows being grouped (see `queries`).
const MEAN_V: &str = "sum(v_sum) / sum(n)";
const DELTA_V: &str = "greatest(0, max(v_max) - min(v_min))";
use crate::clusters::Clusters;
use crate::http::ApiErr;
use crate::{K8sCtx, MonitorSink};

type ApiResult<T> = std::result::Result<T, ApiErr>;
/// `(cluster_id, namespace, workload, pod)` — pod is empty in workload grouping.
type RowKey = (String, String, String, String);

pub fn routes() -> Router<Arc<dyn K8sCtx>> {
    Router::new()
        .route("/k8s/monitor/fleet/filters", get(filters))
        .route("/k8s/monitor/fleet/table", get(table))
        .route("/k8s/monitor/fleet/series", get(series))
        .route("/k8s/monitor/fleet/series/batch", get(series_batch))
        .route("/k8s/monitor/fleet/events", get(events))
        .route("/k8s/monitor/fleet/requests", get(requests))
}

// ---------------------------------------------------------------------------
// Filter model
// ---------------------------------------------------------------------------

/// The common `?cluster=a,b&ns=&workload=&pod=&window=` selection.
#[derive(Debug, Default, Clone)]
pub struct FleetFilter {
    /// Empty = every cluster that has rows.
    pub clusters: Vec<String>,
    pub namespace: Option<String>,
    pub workload: Option<String>,
    pub pod: Option<String>,
    /// The caller's readable `(cluster, namespaces)` set (S6-05): `None` =
    /// unrestricted; `Some(list)` = only these clusters, each whole
    /// (`None`) or limited to the listed namespaces. Never parsed from the
    /// query string — set by the handler from the caller's grants.
    pub scope: Option<FleetScope>,
}

/// `(cluster_id, None = every namespace | Some(namespaces))`, sorted.
pub type FleetScope = Vec<(String, Option<Vec<String>>)>;

/// `AND (cluster_id = 'a' OR (cluster_id = 'b' AND namespace IN (…)))`;
/// an empty scope matches nothing.
pub fn scope_sql(scope: &FleetScope) -> String {
    if scope.is_empty() {
        return " AND 0".to_string();
    }
    let parts: Vec<String> = scope
        .iter()
        .map(|(c, ns)| match ns {
            None => format!("cluster_id = {}", sql_str(c)),
            Some(list) if list.is_empty() => "0".to_string(),
            Some(list) => format!(
                "(cluster_id = {} AND namespace IN ({}))",
                sql_str(c),
                list.iter()
                    .map(|n| sql_str(n))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        })
        .collect();
    format!(" AND ({})", parts.join(" OR "))
}

/// Does the scope let the caller see `(cluster, namespace)`?
pub fn scope_allows(scope: Option<&FleetScope>, cluster: &str, namespace: &str) -> bool {
    match scope {
        None => true,
        Some(list) => list.iter().any(|(c, ns)| {
            c == cluster && ns.as_ref().is_none_or(|l| l.iter().any(|n| n == namespace))
        }),
    }
}

/// Does the scope show the cluster at all?
fn scope_has_cluster(scope: Option<&FleetScope>, cluster: &str) -> bool {
    scope.is_none_or(|list| list.iter().any(|(c, _)| c == cluster))
}

impl FleetFilter {
    /// Parse + validate the raw query fields (400 on a bad identifier).
    pub fn parse(
        cluster: Option<&str>,
        ns: Option<&str>,
        workload: Option<&str>,
        pod: Option<&str>,
    ) -> Result<Self, Error> {
        let clusters: Vec<String> = cluster
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        for c in &clusters {
            if !ident_ok(c) {
                return Err(Error::Invalid("bad cluster".into()));
            }
        }
        let opt = |name: &str, v: Option<&str>| -> Result<Option<String>, Error> {
            match v.map(str::trim).filter(|s| !s.is_empty()) {
                None => Ok(None),
                Some(s) if ident_ok(s) => Ok(Some(s.to_string())),
                Some(_) => Err(Error::Invalid(format!("bad {name}"))),
            }
        };
        Ok(Self {
            clusters,
            namespace: opt("ns", ns)?,
            workload: opt("workload", workload)?,
            pod: opt("pod", pod)?,
            scope: None,
        })
    }

    /// `AND cluster_id IN (…) AND namespace = … AND workload = … AND pod = …`
    /// (each part only when set). Leading `AND` so it appends to a `WHERE`.
    pub fn sql(&self) -> String {
        let mut s = String::with_capacity(128);
        if !self.clusters.is_empty() {
            s.push_str(" AND cluster_id IN (");
            for (i, c) in self.clusters.iter().enumerate() {
                if i > 0 {
                    s.push_str(", ");
                }
                s.push_str(&sql_str(c));
            }
            s.push(')');
        }
        if let Some(n) = &self.namespace {
            s.push_str(" AND namespace = ");
            s.push_str(&sql_str(n));
        }
        if let Some(w) = &self.workload {
            s.push_str(" AND workload = ");
            s.push_str(&sql_str(w));
        }
        if let Some(p) = &self.pod {
            s.push_str(" AND pod = ");
            s.push_str(&sql_str(p));
        }
        if let Some(scope) = &self.scope {
            s.push_str(&scope_sql(scope));
        }
        s
    }
}

/// The planned sample read for a fleet window (now − window … now).
pub fn span_for(window: Duration, step: Option<u32>) -> Span {
    Span::plan(now_secs(), window.num_seconds(), 0, step)
}

/// Start of the hour-tier window for the pod / workload inventory.
fn inventory_from(window: Duration) -> i64 {
    (now_secs() - window.num_seconds().max(1)).div_euclid(3600) * 3600
}

fn events_range(window: Duration) -> String {
    format!("ts >= now() - INTERVAL {} SECOND", window.num_seconds())
}

/// Rank expression so the most authoritative memory gauge wins per pod.
fn mem_rank_expr() -> String {
    let mut parts = Vec::new();
    for (i, g) in MEMORY_GAUGES.iter().enumerate() {
        parts.push(format!("metric = {}, {i}", sql_str(g)));
    }
    format!("multiIf({}, {})", parts.join(", "), MEMORY_GAUGES.len())
}

const TS_UTC: &str = "formatDateTime(ts, '%Y-%m-%dT%H:%i:%SZ', 'UTC')";

/// `workload` | `pod` — the table's row identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Workload,
    Pod,
}

impl Group {
    fn parse(s: Option<&str>) -> Result<Self, Error> {
        match s.unwrap_or("workload") {
            "workload" | "" => Ok(Group::Workload),
            "pod" => Ok(Group::Pod),
            other => Err(Error::Invalid(format!(
                "bad group '{other}' (workload|pod)"
            ))),
        }
    }
    /// Columns that identify a row.
    fn cols(self) -> &'static str {
        match self {
            Group::Workload => "cluster_id, namespace, workload",
            Group::Pod => "cluster_id, namespace, workload, pod",
        }
    }
    /// The row identity minus `pod` (pod is always grouped per series).
    fn base_cols(self) -> &'static str {
        "cluster_id, namespace, workload"
    }
}

// ---------------------------------------------------------------------------
// SQL builders (pure, unit-tested)
// ---------------------------------------------------------------------------

/// Distinct (cluster, namespace, workload) with data in the window — from the
/// hourly pod inventory (+ events) — plus the sample count per cluster so the
/// picker can show which clusters are actually reporting.
pub fn filters_sql(window: Duration) -> String {
    format!(
        "SELECT cluster_id, namespace, workload, sum(c) AS n FROM (
           SELECT cluster_id, namespace, workload, toUInt64(n) AS c FROM {pods} WHERE t >= toDateTime({from})
           UNION ALL
           SELECT cluster_id, namespace, workload, toUInt64(1) AS c FROM k8s_events WHERE {r}
         ) GROUP BY cluster_id, namespace, workload ORDER BY cluster_id, namespace, workload",
        pods = schema::PODS_TABLE,
        from = inventory_from(window),
        r = events_range(window),
    )
}

/// Distinct pods for the current (cluster, ns, workload) selection — fetched
/// separately and capped, since a fleet can have thousands.
pub fn pods_sql(f: &FleetFilter, window: Duration, limit: u32) -> String {
    format!(
        "SELECT cluster_id, namespace, workload, pod, max(last) AS last_seen FROM {pods}
         WHERE t >= toDateTime({from}){f}
         GROUP BY cluster_id, namespace, workload, pod ORDER BY last_seen DESC LIMIT {limit}",
        pods = schema::PODS_TABLE,
        from = inventory_from(window),
        f = f.sql(),
        limit = limit.clamp(1, 5000),
    )
}

/// Memory per (row, pod, gauge): last / avg / max in the window. The Rust side
/// keeps the best gauge per pod (rank) and sums pods into the row.
pub fn memory_sql(f: &FleetFilter, window: Duration, g: Group) -> String {
    memory_in(&span_for(window, None), f, g)
}

pub fn memory_in(span: &Span, f: &FleetFilter, g: Group) -> String {
    let filter = format!(" AND metric IN ({}){}", in_list(&MEMORY_GAUGES), f.sql());
    format!(
        "SELECT {cols}, pod, metric, {rank} AS rank, tupleElement(max(v_last), 2) AS mem_last, sum(v_sum) / sum(n) AS mem_avg, max(v_max) AS mem_max
         FROM ({src})
         GROUP BY {cols}, pod, metric",
        cols = g.cols(),
        rank = mem_rank_expr(),
        src = span.source(&filter),
    )
}

/// Restart / churn counts per (row, kind, class).
pub fn restarts_sql(f: &FleetFilter, window: Duration, g: Group) -> String {
    format!(
        "SELECT {cols}, kind, class, count() AS n FROM k8s_events
         WHERE kind IN ('restart', 'churn') AND {r}{f}
         GROUP BY {cols}, kind, class",
        cols = g.cols(),
        r = events_range(window),
        f = f.sql(),
    )
}

/// Request rate + 5xx rate per row (counter deltas per pod × label-set).
pub fn rates_sql(f: &FleetFilter, window: Duration, g: Group) -> String {
    rates_in(&span_for(window, None), f, g)
}

pub fn rates_in(span: &Span, f: &FleetFilter, g: Group) -> String {
    let filter = format!(" AND metric IN ({}){}", in_list(&REQUEST_COUNTERS), f.sql());
    format!(
        "SELECT {cols}, sum(delta) / {secs} AS rps, sumIf(delta, startsWith({code}, '5')) / {secs} AS err_rps
         FROM ({inner}) GROUP BY {cols}",
        cols = g.cols(),
        secs = span.secs,
        code = code_of("lb"),
        inner = series_deltas(span, g.base_cols(), false, &filter),
    )
}

/// Histogram bucket deltas per row → p95 in Rust.
pub fn latency_buckets_sql(f: &FleetFilter, window: Duration, g: Group) -> String {
    latency_buckets_in(&span_for(window, None), f, g)
}

pub fn latency_buckets_in(span: &Span, f: &FleetFilter, g: Group) -> String {
    let filter = format!(" AND metric IN ({}){}", in_list(&LATENCY_BUCKETS), f.sql());
    format!(
        "SELECT {cols}, lb['le'] AS le, sum(delta) AS delta
         FROM ({inner}) GROUP BY {cols}, le",
        cols = g.cols(),
        inner = series_deltas(span, g.base_cols(), false, &filter),
    )
}

/// Mean latency per row (`_sum` / `_count` deltas) — the fallback when no histogram.
pub fn latency_avg_sql(f: &FleetFilter, window: Duration, g: Group) -> String {
    latency_avg_in(&span_for(window, None), f, g)
}

pub fn latency_avg_in(span: &Span, f: &FleetFilter, g: Group) -> String {
    let filter = format!(
        " AND metric IN ({}, {}){}",
        in_list(&LATENCY_SUMS),
        in_list(&LATENCY_COUNTS),
        f.sql()
    );
    format!(
        "SELECT {cols}, if(sumIf(delta, is_count) > 0, 1000 * sumIf(delta, NOT is_count) / sumIf(delta, is_count), 0) AS avg_ms FROM (
           SELECT {cols}, metric IN ({counts}) AS is_count, delta FROM ({inner})
         ) GROUP BY {cols}",
        cols = g.cols(),
        counts = in_list(&LATENCY_COUNTS),
        inner = series_deltas(span, g.base_cols(), true, &filter),
    )
}

/// The series metrics the fleet chart understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeriesMetric {
    Restarts,
    Mem,
    Rps,
    Err,
    Latency,
}

impl SeriesMetric {
    fn parse(s: &str) -> Result<Self, Error> {
        Ok(match s {
            "restarts" => Self::Restarts,
            "mem" => Self::Mem,
            "rps" => Self::Rps,
            "err" => Self::Err,
            "latency" => Self::Latency,
            other => {
                return Err(Error::Invalid(format!(
                    "bad metric '{other}' (restarts|mem|rps|err|latency)"
                )))
            }
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Restarts => "restarts",
            Self::Mem => "mem",
            Self::Rps => "rps",
            Self::Err => "err",
            Self::Latency => "latency",
        }
    }
    fn unit(self) -> &'static str {
        match self {
            Self::Restarts => "count",
            Self::Mem => "bytes",
            Self::Rps => "rate",
            Self::Err => "percent",
            Self::Latency => "ms",
        }
    }
}

/// What one series line stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeriesBy {
    Cluster,
    Namespace,
    Workload,
    Pod,
}

impl SeriesBy {
    fn parse(s: Option<&str>) -> Result<Self, Error> {
        Ok(match s.unwrap_or("cluster") {
            "cluster" | "" => Self::Cluster,
            "namespace" => Self::Namespace,
            "workload" => Self::Workload,
            "pod" => Self::Pod,
            other => {
                return Err(Error::Invalid(format!(
                    "bad by '{other}' (cluster|namespace|workload|pod)"
                )))
            }
        })
    }
    /// Column (or expression) that keys the series.
    fn expr(self) -> &'static str {
        match self {
            Self::Cluster => "cluster_id",
            Self::Namespace => "concat(cluster_id, '/', namespace)",
            Self::Workload => "concat(cluster_id, '/', namespace, '/', workload)",
            Self::Pod => "concat(cluster_id, '/', namespace, '/', pod)",
        }
    }
}

/// Bucketed series for one metric → rows `(g, t, v)` ordered by `g, t`.
/// Restarts are ALWAYS keyed by class (that is the stacked chart people want).
pub fn series_sql(
    f: &FleetFilter,
    window: Duration,
    metric: SeriesMetric,
    by: SeriesBy,
    step_secs: u32,
) -> String {
    let step = step_secs.max(10);
    series_in(&span_for(window, Some(step)), window, f, metric, by, step)
}

pub fn series_in(
    span: &Span,
    window: Duration,
    f: &FleetFilter,
    metric: SeriesMetric,
    by: SeriesBy,
    step_secs: u32,
) -> String {
    let step = step_secs.max(10);
    let fs = f.sql();
    let g = by.expr();
    let b = bucket("t", step);
    match metric {
        SeriesMetric::Restarts => format!(
            "SELECT class AS g, {b_utc} AS t, count() AS v FROM (
               SELECT class, {eb} AS b FROM k8s_events
               WHERE kind = 'restart' AND {r}{fs}
             ) GROUP BY g, b ORDER BY g, b",
            b_utc = B_UTC,
            eb = bucket("ts", step),
            r = events_range(window),
        ),
        SeriesMetric::Mem => format!(
            "SELECT g, {b_utc} AS t, sum(v) AS v FROM (
               SELECT g, b, pod, argMin(v, rank) AS v FROM (
                 SELECT {g} AS g, {b} AS b, pod, metric, {rank} AS rank, {MEAN_V} AS v
                 FROM ({src})
                 GROUP BY g, b, pod, metric, rank
               ) GROUP BY g, b, pod
             ) GROUP BY g, b ORDER BY g, b",
            b_utc = B_UTC,
            rank = mem_rank_expr(),
            src = span.source(&format!(" AND metric IN ({}){fs}", in_list(&MEMORY_GAUGES))),
        ),
        SeriesMetric::Rps => format!(
            "SELECT g, {b_utc} AS t, sum(v) AS v FROM (
               SELECT {g} AS g, {b} AS b, pod, series, {DELTA_V} / {step} AS v
               FROM ({src})
               GROUP BY g, b, pod, series
             ) GROUP BY g, b ORDER BY g, b",
            b_utc = B_UTC,
            src = span.source(&format!(" AND metric IN ({}){fs}", in_list(&REQUEST_COUNTERS))),
        ),
        SeriesMetric::Err => format!(
            "SELECT g, {b_utc} AS t, if(sum(d) > 0, 100 * sumIf(d, startsWith({code}, '5')) / sum(d), 0) AS v FROM (
               SELECT {g} AS g, {b} AS b, pod, series, any(labels) AS lb, {DELTA_V} AS d
               FROM ({src})
               GROUP BY g, b, pod, series
             ) GROUP BY g, b ORDER BY g, b",
            b_utc = B_UTC,
            code = code_of("lb"),
            src = span.source(&format!(" AND metric IN ({}){fs}", in_list(&REQUEST_COUNTERS))),
        ),
        SeriesMetric::Latency => format!(
            "SELECT g, {b_utc} AS t, if(sumIf(d, is_count) > 0, 1000 * sumIf(d, NOT is_count) / sumIf(d, is_count), 0) AS v FROM (
               SELECT {g} AS g, {b} AS b, pod, series, metric, metric IN ({counts}) AS is_count, {DELTA_V} AS d
               FROM ({src})
               GROUP BY g, b, pod, series, metric
             ) GROUP BY g, b ORDER BY g, b",
            b_utc = B_UTC,
            counts = in_list(&LATENCY_COUNTS),
            src = span.source(&format!(
                " AND metric IN ({}, {}){fs}",
                in_list(&LATENCY_SUMS),
                in_list(&LATENCY_COUNTS)
            )),
        ),
    }
}

/// The chart the fleet page actually runs: restarts from events, every
/// other metric from the wide tiers — the workload level unless a line or
/// the filter is per pod.
pub fn wide_series_sql(
    f: &FleetFilter,
    window: Duration,
    metric: SeriesMetric,
    by: SeriesBy,
    step_secs: u32,
) -> String {
    let step = step_secs.max(60);
    let wm = match metric {
        SeriesMetric::Restarts => return series_sql(f, window, metric, by, step),
        SeriesMetric::Mem => WideMetric::Mem,
        SeriesMetric::Rps => WideMetric::Rps,
        SeriesMetric::Err => WideMetric::Err,
        SeriesMetric::Latency => WideMetric::Latency,
    };
    let src = if by == SeriesBy::Pod || f.pod.is_some() {
        Level::Pod
    } else {
        Level::Workload
    };
    let span = WSpan::plan(now_secs(), window.num_seconds(), 0, Some(step));
    queries::wide_series_in(&span, src, by.expr(), &f.sql(), wm, step)
}

/// Allow-listed event sort keys → column.
fn event_sort_col(key: &str) -> Option<&'static str> {
    Some(match key {
        "ts" | "" => "ts",
        "cluster" => "cluster_id",
        "namespace" => "namespace",
        "workload" => "workload",
        "pod" => "pod",
        "kind" => "kind",
        "class" => "class",
        "reason" => "reason",
        _ => return None,
    })
}

/// Cross-cluster events page + the total for the same filter.
pub fn events_sql(
    f: &FleetFilter,
    window: Duration,
    class: Option<&str>,
    sort: &str,
    desc: bool,
    limit: u32,
    offset: u32,
) -> Result<(String, String), Error> {
    let col = event_sort_col(sort).ok_or_else(|| Error::Invalid(format!("bad sort '{sort}'")))?;
    let kind_f = match class.filter(|c| !c.is_empty()) {
        Some("k8s_event") => " AND kind = 'k8s_event'".to_string(),
        Some("version") => " AND kind = 'version'".to_string(),
        Some("churn") => " AND kind = 'churn'".to_string(),
        Some(c) => format!(
            " AND kind IN ('restart', 'churn') AND class = {}",
            sql_str(c)
        ),
        None => " AND kind IN ('restart', 'churn', 'version')".to_string(),
    };
    let where_ = format!(
        "{r}{kind}{f}",
        r = events_range(window),
        kind = kind_f,
        f = f.sql()
    );
    let dir = if desc { "DESC" } else { "ASC" };
    let page = format!(
        "SELECT {ts_utc} AS ts, cluster_id, namespace, workload, pod, container, kind, class, reason, exit_code, detail, actor
         FROM k8s_events WHERE {where_}
         ORDER BY {col} {dir}, ts DESC LIMIT {limit} OFFSET {offset}",
        ts_utc = TS_UTC,
        limit = limit.clamp(1, 1000),
    );
    let total = format!("SELECT count() AS n FROM k8s_events WHERE {where_}");
    Ok((page, total))
}

/// Per (path, method) request rate / 5xx / avg latency. Only clusters with
/// `request_labels` enabled carry the `path` label; everything else groups
/// under an empty path and is dropped by the handler.
pub fn requests_sql(f: &FleetFilter, window: Duration) -> String {
    requests_in(&span_for(window, None), f)
}

pub fn requests_in(span: &Span, f: &FleetFilter) -> String {
    let secs = span.secs;
    let filter = format!(
        " AND labels['path'] != '' AND metric IN ({counters}, {sums}, {counts}){fs}",
        counters = in_list(&REQUEST_COUNTERS),
        sums = in_list(&LATENCY_SUMS),
        counts = in_list(&LATENCY_COUNTS),
        fs = f.sql(),
    );
    format!(
        "SELECT path, method,
                sumIf(delta, is_req) / {secs} AS rps,
                sumIf(delta, is_req AND is5xx) / {secs} AS err_rps,
                if(sumIf(delta, is_count) > 0, 1000 * sumIf(delta, is_sum) / sumIf(delta, is_count), 0) AS avg_ms
         FROM (
           SELECT lb['path'] AS path, lb['method'] AS method,
                  metric IN ({counters}) AS is_req, metric IN ({sums}) AS is_sum, metric IN ({counts}) AS is_count,
                  startsWith({code}, '5') AS is5xx, delta
           FROM ({inner})
         ) GROUP BY path, method ORDER BY rps DESC LIMIT 500",
        counters = in_list(&REQUEST_COUNTERS),
        sums = in_list(&LATENCY_SUMS),
        counts = in_list(&LATENCY_COUNTS),
        code = code_of("lb"),
        inner = series_deltas(span, "cluster_id, namespace, workload", true, &filter),
    )
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Deserialize)]
pub struct FleetQuery {
    pub window: Option<String>,
    pub cluster: Option<String>,
    pub ns: Option<String>,
    pub workload: Option<String>,
    pub pod: Option<String>,
    // table
    pub group: Option<String>,
    pub sort: Option<String>,
    pub dir: Option<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
    /// Table quick-filter substring (applied server-side before pagination).
    #[serde(default)]
    pub q: Option<String>,
    // series
    pub metric: Option<String>,
    /// `series/batch`: comma list of metrics (perf K6).
    pub metrics: Option<String>,
    pub by: Option<String>,
    pub step: Option<u32>,
    // events
    pub class: Option<String>,
    /// The caller's grant scope (S6-05) — filled in by the handler, never
    /// from the query string. Part of `{q:?}`, so every cache key carries it
    /// and one user's answer is never served to another with less access.
    #[serde(skip)]
    pub scope: Option<FleetScope>,
}

fn f64_of(v: &Value, k: &str) -> f64 {
    v.get(k)
        .and_then(|x| {
            x.as_f64()
                .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0.0)
}
fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Serve a fleet answer from the read cache, computing it at most once per
/// key at a time (see `cache`), returning a shared `Arc<Value>` to avoid
/// deep-cloning large responses on cache hits.
async fn cached<F, Fut>(key: String, compute: F) -> ApiResult<Json<Arc<Value>>>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ApiResult<Json<Value>>>,
{
    if let Some(v) = cache::get_fleet_arc(&key) {
        return Ok(Json(v));
    }
    let _flight = cache::flight(&key).await;
    if let Some(v) = cache::get_fleet_arc(&key) {
        return Ok(Json(v));
    }
    let gen = cache::generation();
    let Json(v) = compute().await?;
    let arc = Arc::new(v);
    cache::put_fleet_arc(key, gen, arc.clone());
    Ok(Json(arc))
}

fn sink_of(ctx: &dyn K8sCtx) -> ApiResult<std::sync::Arc<dyn MonitorSink>> {
    ctx.monitor_sink()
        .filter(|s| s.available())
        .ok_or_else(|| Error::Conflict("usage engine (ClickHouse) is not available".into()).into())
}

fn cluster_names_from(list: &[otto_state::K8sCluster]) -> HashMap<String, Value> {
    let mut m = HashMap::with_capacity(list.len());
    for c in list {
        m.insert(
            c.id.to_string(),
            json!({"id": c.id, "name": c.name, "environment": c.environment, "color": c.color}),
        );
    }
    m
}

/// Resolve the caller's fleet scope (S6-05) AND load the cluster registry ONCE
/// per request, batching policy reads into one SQLite query instead of serial
/// per-cluster policy lookups before reaching the cache.
async fn resolve_fleet_context(
    ctx: &dyn K8sCtx,
    user: &User,
    mut q: FleetQuery,
) -> ApiResult<(
    FleetQuery,
    Vec<otto_state::K8sCluster>,
    HashMap<String, Value>,
)> {
    q.scope = None;
    if user.is_root && !user.disabled {
        let clusters = Clusters::new(ctx).list().await?;
        let names = cluster_names_from(&clusters);
        return Ok((q, clusters, names));
    }
    let pool = ctx.pool();
    let ev = crate::access::Evaluator::load(&pool, user).await?;
    let (clusters, scopes) = super::http::clusters_with_scopes(&ev, &pool).await?;
    let mut names = cluster_names_from(&clusters);
    let mut scope: FleetScope = Vec::new();
    for c in &clusters {
        match scopes.get(&c.id) {
            Some(super::http::NsScope::All) => scope.push((c.id.to_string(), None)),
            Some(super::http::NsScope::Only(set)) if !set.is_empty() => {
                scope.push((c.id.to_string(), Some(set.iter().cloned().collect())))
            }
            _ => {}
        }
    }
    scope.sort();
    q.scope = Some(scope);
    names = visible_names(names, q.scope.as_ref());
    Ok((q, clusters, names))
}

/// Registry names limited to the clusters the scope shows.
fn visible_names(
    mut names: HashMap<String, Value>,
    scope: Option<&FleetScope>,
) -> HashMap<String, Value> {
    names.retain(|id, _| scope_has_cluster(scope, id));
    names
}

/// A short fingerprint of the cluster registry (ids, names, colours).
fn registry_stamp(names: &HashMap<String, Value>) -> String {
    let mut ids: Vec<String> = names.iter().map(|(id, v)| format!("{id}={v}")).collect();
    ids.sort();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&ids, &mut h);
    format!("{:x}", std::hash::Hasher::finish(&h))
}

fn cluster_json(names: &HashMap<String, Value>, id: &str) -> Value {
    names.get(id).cloned().unwrap_or_else(
        || json!({"id": id, "name": id, "environment": "dev", "color": Value::Null}),
    )
}

fn parse_common(
    q: &FleetQuery,
    default_window: &str,
) -> ApiResult<(String, Duration, FleetFilter)> {
    let label = q
        .window
        .clone()
        .unwrap_or_else(|| default_window.to_string());
    let window = queries::parse_window(&label)?;
    let mut f = FleetFilter::parse(
        q.cluster.as_deref(),
        q.ns.as_deref(),
        q.workload.as_deref(),
        q.pod.as_deref(),
    )?;
    f.scope = q.scope.clone();
    Ok((label, window, f))
}

/// `GET /k8s/monitor/fleet/filters?window=&cluster=&ns=&workload=`.
async fn filters(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<FleetQuery>,
) -> ApiResult<Json<Arc<Value>>> {
    let (q, _, names) = resolve_fleet_context(&ctx, &user, q).await?;
    // Cluster names / colours decorate the rows: a registry change is a new key.
    let key = format!("fleet:filters:{q:?}:{}", registry_stamp(&names));
    cached(key, || filters_body(ctx, q, names)).await
}

async fn filters_body(
    ctx: Arc<dyn K8sCtx>,
    q: FleetQuery,
    names: HashMap<String, Value>,
) -> ApiResult<Json<Value>> {
    let (label, window, f) = parse_common(&q, "24h")?;
    let sink = sink_of(&ctx)?;
    let rows = sink.query_rows(&filters_sql(window)).await?;
    let mut clusters: BTreeMap<String, u64> = BTreeMap::new();
    let mut namespaces: BTreeSet<(String, String)> = BTreeSet::new();
    let mut workloads: BTreeSet<(String, String, String)> = BTreeSet::new();
    for r in &rows {
        let c = str_of(r, "cluster_id").to_string();
        let n = str_of(r, "namespace").to_string();
        // `filters_sql` is cross-cluster by design; the scope applies here.
        if !scope_allows(f.scope.as_ref(), &c, &n) {
            continue;
        }
        let w = str_of(r, "workload").to_string();
        *clusters.entry(c.clone()).or_default() += f64_of(r, "n") as u64;
        namespaces.insert((c.clone(), n.clone()));
        workloads.insert((c, n, w));
    }
    // Registered clusters with no rows still appear (rows: 0) so the picker
    // explains "nothing collected" instead of hiding the cluster.
    for id in names.keys() {
        clusters.entry(id.clone()).or_default();
    }
    let pods_rows = if f.workload.is_some()
        || f.pod.is_some()
        || (f.clusters.len() == 1 && f.namespace.is_some())
    {
        sink.query_rows(&pods_sql(&f, window, 2000))
            .await
            .unwrap_or_default()
    } else {
        vec![]
    };
    let pods: Vec<Value> = pods_rows
        .iter()
        .map(|r| json!({"cluster_id": str_of(r, "cluster_id"), "namespace": str_of(r, "namespace"), "workload": str_of(r, "workload"), "pod": str_of(r, "pod")}))
        .collect();
    Ok(Json(json!({
        "window": label,
        "clusters": clusters.iter().map(|(id, n)| { let mut c = cluster_json(&names, id); c["rows"] = json!(n); c }).collect::<Vec<_>>(),
        "namespaces": namespaces.iter().map(|(c, n)| json!({"cluster_id": c, "namespace": n})).collect::<Vec<_>>(),
        "workloads": workloads.iter().map(|(c, n, w)| json!({"cluster_id": c, "namespace": n, "workload": w})).collect::<Vec<_>>(),
        "pods": pods,
    })))
}

#[derive(Default)]
struct Row {
    cluster_id: String,
    namespace: String,
    workload: String,
    pod: String,
    pods: BTreeSet<String>,
    /// Pods per the wide tiers (max concurrent for a workload row).
    pods_n: f64,
    restarts: RestartCounts,
    churn: u32,
    mem_last: f64,
    mem_avg: f64,
    mem_max: f64,
    rps: f64,
    err_rps: f64,
    latency_kind: &'static str,
    latency_ms: f64,
}

fn row_key(v: &Value, g: Group) -> RowKey {
    (
        str_of(v, "cluster_id").to_string(),
        str_of(v, "namespace").to_string(),
        str_of(v, "workload").to_string(),
        if g == Group::Pod {
            str_of(v, "pod").to_string()
        } else {
            String::new()
        },
    )
}

/// Allow-listed table sort keys.
const TABLE_SORT_KEYS: [&str; 16] = [
    "cluster",
    "namespace",
    "workload",
    "pod",
    "pods",
    "restarts",
    "oom",
    "crash",
    "probe",
    "churn",
    "mem_last",
    "mem_avg",
    "mem_max",
    "rps",
    "err_pct",
    "latency_ms",
];

/// Precomputed table row stored inside a shared [`TableSnapshot`], with
/// borrowed sort keys and a lowercased quick-filter haystack so paging,
/// sorting, and filtering never allocate strings or re-query ClickHouse.
struct SnapshotRow {
    cluster: Value,
    cluster_name_lower: String,
    cluster_id: String,
    namespace: String,
    workload: String,
    pod: String,
    search_haystack: String,
    pods: usize,
    restarts: RestartCounts,
    restarts_total: u32,
    churn: u32,
    mem_last: f64,
    mem_avg: f64,
    mem_max: f64,
    rps: f64,
    err_pct: f64,
    latency_kind: &'static str,
    latency_ms: f64,
}

/// Selection-wide KPIs computed across EVERY row in the snapshot (independent
/// of table pagination, sorting, or quick-filter paging).
#[derive(Clone, serde::Serialize)]
struct TableSummary {
    restarts: u64,
    oom: u64,
    crash: u64,
    probe: u64,
    unknown: u64,
    churn: u64,
    mem_last: f64,
    rps: f64,
    err_pct: f64,
    pods: u64,
    workloads: usize,
}

type SortedOrdersCache = std::sync::Mutex<HashMap<(String, bool), Arc<Vec<usize>>>>;

struct TableSnapshot {
    window: String,
    group: &'static str,
    rows: Vec<SnapshotRow>,
    summary: TableSummary,
    /// Memoised sorted row-index permutations by `(sort_key, desc)` so paging
    /// through an uncached offset slices directly without re-sorting.
    sorted_orders: SortedOrdersCache,
}

struct TableSnapEntry {
    gen: u64,
    at: std::time::Instant,
    snap: Arc<TableSnapshot>,
}

const TABLE_SNAP_CAP: usize = 64;
const TABLE_SNAP_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

fn table_snap_map() -> &'static std::sync::Mutex<HashMap<String, TableSnapEntry>> {
    static MAP: std::sync::OnceLock<std::sync::Mutex<HashMap<String, TableSnapEntry>>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn get_table_snap(key: &str) -> Option<Arc<TableSnapshot>> {
    let m = table_snap_map().lock().unwrap_or_else(|e| e.into_inner());
    let e = m.get(key)?;
    let age = e.at.elapsed();
    let same_gen = e.gen == cache::generation();
    (age < cache::FLEET_FLOOR || (same_gen && age < TABLE_SNAP_MAX_AGE)).then(|| e.snap.clone())
}

fn put_table_snap(key: String, gen: u64, snap: Arc<TableSnapshot>) {
    let mut m = table_snap_map().lock().unwrap_or_else(|e| e.into_inner());
    if m.len() >= TABLE_SNAP_CAP && !m.contains_key(&key) {
        m.retain(|_, e| e.at.elapsed() < TABLE_SNAP_MAX_AGE);
        if m.len() >= TABLE_SNAP_CAP {
            if let Some(oldest) = m.iter().min_by_key(|(_, e)| e.at).map(|(k, _)| k.clone()) {
                m.remove(&oldest);
            }
        }
    }
    m.insert(
        key,
        TableSnapEntry {
            gen,
            at: std::time::Instant::now(),
            snap,
        },
    );
}

fn compare_snapshot_rows(
    a: &SnapshotRow,
    b: &SnapshotRow,
    sort: &str,
    desc: bool,
) -> std::cmp::Ordering {
    let o = match sort {
        "cluster" => a.cluster_name_lower.cmp(&b.cluster_name_lower),
        "namespace" => a.namespace.cmp(&b.namespace),
        "workload" => a.workload.cmp(&b.workload),
        "pod" => a.pod.cmp(&b.pod),
        _ => {
            let num = |r: &SnapshotRow| -> f64 {
                match sort {
                    "pods" => r.pods as f64,
                    "restarts" => f64::from(r.restarts_total),
                    "oom" => f64::from(r.restarts.oom),
                    "crash" => f64::from(r.restarts.crash),
                    "probe" => f64::from(r.restarts.probe),
                    "churn" => f64::from(r.churn),
                    "mem_last" => r.mem_last,
                    "mem_avg" => r.mem_avg,
                    "mem_max" => r.mem_max,
                    "rps" => r.rps,
                    "err_pct" => r.err_pct,
                    "latency_ms" => r.latency_ms,
                    _ => 0.0,
                }
            };
            let ord_f64 = |x: f64| if x.is_finite() { x } else { f64::NEG_INFINITY };
            ord_f64(num(a)).total_cmp(&ord_f64(num(b)))
        }
    };
    // Deterministic tiebreak so paging never duplicates a row.
    let o = o.then_with(|| {
        (&a.cluster_id, &a.namespace, &a.workload, &a.pod).cmp(&(
            &b.cluster_id,
            &b.namespace,
            &b.workload,
            &b.pod,
        ))
    });
    if desc {
        o.reverse()
    } else {
        o
    }
}

impl TableSnapshot {
    fn sorted_indices(&self, sort: &str, desc: bool) -> Arc<Vec<usize>> {
        {
            let m = self.sorted_orders.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, existing)) = m.iter().find(|((s, d), _)| s == sort && *d == desc) {
                return existing.clone();
            }
        }
        let mut order: Vec<usize> = (0..self.rows.len()).collect();
        order.sort_by(|&ia, &ib| compare_snapshot_rows(&self.rows[ia], &self.rows[ib], sort, desc));
        let arc = Arc::new(order);
        let mut m = self.sorted_orders.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() >= 16 {
            m.clear();
        }
        m.insert((sort.to_string(), desc), arc.clone());
        arc
    }
}

/// `GET /k8s/monitor/fleet/table?window=&cluster=&ns=&workload=&pod=&group=&sort=&dir=&limit=&offset=&q=`.
async fn table(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<FleetQuery>,
) -> ApiResult<Json<Value>> {
    let (q, _, names) = resolve_fleet_context(&ctx, &user, q).await?;
    let (label, window, f) = parse_common(&q, "24h")?;
    let g = Group::parse(q.group.as_deref())?;
    let sort = q.sort.clone().unwrap_or_else(|| "restarts".into());
    if !TABLE_SORT_KEYS.contains(&sort.as_str()) {
        return Err(Error::Invalid(format!("bad sort '{sort}'")).into());
    }
    let desc = q.dir.as_deref().unwrap_or("desc") != "asc";
    let group_str = if g == Group::Pod { "pod" } else { "workload" };
    // Snapshot key excludes sort/dir/limit/offset/q so every page, sort change,
    // and quick filter shares one cached snapshot with zero ClickHouse work.
    let snap_key = format!(
        "fleet:table-snap:{label}:{group_str}:{:?}:{:?}:{:?}:{:?}:{:?}:{}",
        q.cluster,
        q.ns,
        q.workload,
        q.pod,
        q.scope,
        registry_stamp(&names)
    );
    let snap = match get_table_snap(&snap_key) {
        Some(s) => s,
        None => {
            let _flight = cache::flight(&snap_key).await;
            match get_table_snap(&snap_key) {
                Some(s) => s,
                None => {
                    let gen = cache::generation();
                    let s = Arc::new(build_table_snapshot(ctx, label, window, f, g, &names).await?);
                    put_table_snap(snap_key, gen, s.clone());
                    s
                }
            }
        }
    };

    let order = snap.sorted_indices(&sort, desc);
    let q_filter =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
    let offset = q.offset.unwrap_or(0) as usize;
    let limit = q.limit.unwrap_or(200).clamp(1, 2000) as usize;

    let (total, page_indices): (usize, Vec<usize>) = match q_filter.as_deref() {
        None => {
            let indices = order.iter().skip(offset).take(limit).copied().collect();
            (order.len(), indices)
        }
        Some(needle) => {
            let mut matched = 0usize;
            let mut indices = Vec::with_capacity(limit.min(order.len()));
            for &idx in order.iter() {
                if snap.rows[idx].search_haystack.contains(needle) {
                    if matched >= offset && indices.len() < limit {
                        indices.push(idx);
                    }
                    matched += 1;
                }
            }
            (matched, indices)
        }
    };

    let page: Vec<Value> = page_indices
        .into_iter()
        .map(|idx| {
            let r = &snap.rows[idx];
            json!({
                "cluster": r.cluster,
                "cluster_id": r.cluster_id, "namespace": r.namespace, "workload": r.workload, "pod": r.pod,
                "pods": r.pods,
                "restarts": r.restarts, "churn": r.churn,
                "mem_last": r.mem_last, "mem_avg": r.mem_avg, "mem_max": r.mem_max,
                "rps": r.rps, "err_pct": r.err_pct,
                "latency_kind": r.latency_kind, "latency_ms": r.latency_ms,
            })
        })
        .collect();
    Ok(Json(json!({
        "window": snap.window,
        "group": snap.group,
        "sort": sort,
        "dir": if desc { "desc" } else { "asc" },
        "total": total,
        "unfiltered_total": snap.rows.len(),
        "offset": offset,
        "summary": snap.summary,
        "rows": page,
    })))
}

async fn build_table_snapshot(
    ctx: Arc<dyn K8sCtx>,
    label: String,
    window: Duration,
    f: FleetFilter,
    g: Group,
    names: &HashMap<String, Value>,
) -> ApiResult<TableSnapshot> {
    let sink = sink_of(&ctx)?;

    // Memory, rates and latency: ONE wide read (workload tier, or the pod
    // tier for per-pod rows / a pod filter), stitched from closed coarse
    // buckets + a fine open edge; restarts / churn from events.
    let now = now_secs();
    let src = if g == Group::Pod || f.pod.is_some() {
        Level::Pod
    } else {
        Level::Workload
    };
    let group = if g == Group::Pod {
        Level::Pod
    } else {
        Level::Workload
    };
    let parts = WSpan::plan_total(now, window.num_seconds(), 0);
    let secs = parts_secs(&parts, now) as f64;
    let q_rst = restarts_sql(&f, window, g);
    let fs = f.sql();
    let (totals, rst) = tokio::join!(
        queries::wide_totals(sink.as_ref(), &parts, now, src, group, &fs),
        sink.query_rows(&q_rst),
    );
    let (totals, rst) = (totals?, rst?);

    let mut rows: BTreeMap<RowKey, Row> = BTreeMap::new();
    let ensure = |rows: &mut BTreeMap<RowKey, Row>, k: RowKey| {
        rows.entry(k.clone()).or_insert_with(|| Row {
            cluster_id: k.0.clone(),
            namespace: k.1.clone(),
            workload: k.2.clone(),
            pod: k.3.clone(),
            ..Default::default()
        });
    };

    for (k, t) in &totals {
        ensure(&mut rows, k.clone());
        let row = rows.get_mut(k).expect("ensured");
        row.pods_n = t.pods;
        row.mem_last = t.mem_last;
        // A workload row's mean is the mean workload TOTAL per cycle (a sum
        // of per-pod means would double-count pods replaced mid-window).
        row.mem_avg = match src {
            Level::Workload if t.n > 0.0 => t.mem_sum / t.n,
            Level::Workload => 0.0,
            Level::Pod => t.mem_avg_per_pod(),
        };
        row.mem_max = t.mem_max;
        row.rps = t.req / secs;
        row.err_rps = t.err / secs;
        let (kind, ms) = t.latency();
        row.latency_kind = kind;
        row.latency_ms = ms;
    }
    for r in &rst {
        let k = row_key(r, g);
        ensure(&mut rows, k.clone());
        let row = rows.get_mut(&k).expect("ensured");
        row.pods.insert(str_of(r, "pod").to_string());
        let n = f64_of(r, "n") as u32;
        match (str_of(r, "kind"), str_of(r, "class")) {
            ("restart", "oom") => row.restarts.oom += n,
            ("restart", "crash") => row.restarts.crash += n,
            ("restart", "probe") => row.restarts.probe += n,
            ("restart", _) => row.restarts.unknown += n,
            ("churn", _) => row.churn += n,
            _ => {}
        }
    }

    let mut snap_rows: Vec<SnapshotRow> = Vec::with_capacity(rows.len());
    let mut sum_restarts = 0u64;
    let mut sum_oom = 0u64;
    let mut sum_crash = 0u64;
    let mut sum_probe = 0u64;
    let mut sum_unknown = 0u64;
    let mut sum_churn = 0u64;
    let mut sum_mem_last = 0.0f64;
    let mut sum_rps = 0.0f64;
    let mut sum_err_rps = 0.0f64;
    let mut sum_pods = 0u64;

    for (_, mut r) in rows {
        if g == Group::Pod {
            r.pods.clear();
            r.pods.insert(r.pod.clone());
        }
        r.pods.remove("");
        let pods_count = if g == Group::Pod {
            1
        } else {
            (r.pods_n as usize).max(r.pods.len())
        };
        let restarts_total = r.restarts.total();
        let err_pct = if r.rps > 0.0 {
            100.0 * r.err_rps / r.rps
        } else {
            0.0
        };
        sum_restarts += u64::from(restarts_total);
        sum_oom += u64::from(r.restarts.oom);
        sum_crash += u64::from(r.restarts.crash);
        sum_probe += u64::from(r.restarts.probe);
        sum_unknown += u64::from(r.restarts.unknown);
        sum_churn += u64::from(r.churn);
        sum_mem_last += r.mem_last;
        sum_rps += r.rps;
        sum_err_rps += r.err_rps;
        sum_pods += pods_count as u64;

        let cluster = cluster_json(names, &r.cluster_id);
        let cluster_name_lower = cluster
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&r.cluster_id)
            .to_lowercase();
        let mut search_haystack = String::with_capacity(
            cluster_name_lower.len() + r.namespace.len() + r.workload.len() + r.pod.len() + 3,
        );
        search_haystack.push_str(&cluster_name_lower);
        for part in [r.namespace.as_str(), r.workload.as_str(), r.pod.as_str()] {
            search_haystack.push(' ');
            if part.is_ascii() {
                let start = search_haystack.len();
                search_haystack.push_str(part);
                search_haystack[start..].make_ascii_lowercase();
            } else {
                for ch in part.chars() {
                    for lc in ch.to_lowercase() {
                        search_haystack.push(lc);
                    }
                }
            }
        }
        snap_rows.push(SnapshotRow {
            cluster,
            cluster_name_lower,
            cluster_id: r.cluster_id,
            namespace: r.namespace,
            workload: r.workload,
            pod: r.pod,
            search_haystack,
            pods: pods_count,
            restarts: r.restarts,
            restarts_total,
            churn: r.churn,
            mem_last: r.mem_last,
            mem_avg: r.mem_avg,
            mem_max: r.mem_max,
            rps: r.rps,
            err_pct,
            latency_kind: r.latency_kind,
            latency_ms: r.latency_ms,
        });
    }

    let summary = TableSummary {
        restarts: sum_restarts,
        oom: sum_oom,
        crash: sum_crash,
        probe: sum_probe,
        unknown: sum_unknown,
        churn: sum_churn,
        mem_last: sum_mem_last,
        rps: sum_rps,
        err_pct: if sum_rps > 0.0 {
            100.0 * sum_err_rps / sum_rps
        } else {
            0.0
        },
        pods: sum_pods,
        workloads: snap_rows.len(),
    };

    Ok(TableSnapshot {
        window: label,
        group: if g == Group::Pod { "pod" } else { "workload" },
        rows: snap_rows,
        summary,
        sorted_orders: std::sync::Mutex::new(HashMap::new()),
    })
}

/// `GET /k8s/monitor/fleet/series?metric=&by=&window=&step=&cluster=&ns=&workload=&pod=`.
async fn series(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<FleetQuery>,
) -> ApiResult<Json<Arc<Value>>> {
    let (q, _, names) = resolve_fleet_context(&ctx, &user, q).await?;
    // Cluster names / colours decorate the rows: a registry change is a new key.
    let key = format!("fleet:series:{q:?}:{}", registry_stamp(&names));
    cached(key, || series_body(ctx, q, names)).await
}

/// Most metrics one `series/batch` request may name.
const SERIES_BATCH_MAX: usize = 8;

#[derive(serde::Serialize)]
struct SeriesBatchResp {
    series: BTreeMap<String, Arc<Value>>,
}

/// `GET /k8s/monitor/fleet/series/batch?metrics=a,b,…` — the Fleet overview's
/// charts in ONE request (it was 5 parallel requests per tick, most of the
/// browser's connection budget). Each metric runs concurrently through the
/// same cache key + single-flight as `/series?metric=`.
async fn series_batch(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<FleetQuery>,
) -> ApiResult<Json<SeriesBatchResp>> {
    let (q, _, names) = resolve_fleet_context(&ctx, &user, q).await?;
    let mut list: Vec<String> = Vec::new();
    for m in q.metrics.as_deref().unwrap_or("").split(',').map(str::trim) {
        if !m.is_empty() && !list.iter().any(|x| x == m) {
            list.push(m.to_string());
        }
    }
    if list.is_empty() || list.len() > SERIES_BATCH_MAX {
        return Err(Error::Invalid(format!(
            "metrics must name 1–{SERIES_BATCH_MAX} series metrics"
        ))
        .into());
    }
    for m in &list {
        SeriesMetric::parse(m)?;
    }
    let stamp = registry_stamp(&names);
    let futs = list.into_iter().map(|m| {
        let mut one = q.clone();
        one.metrics = None;
        one.metric = Some(m.clone());
        // Byte-identical to the single route's key: both share one answer.
        let key = format!("fleet:series:{one:?}:{stamp}");
        let (ctx, names) = (ctx.clone(), names.clone());
        async move {
            cached(key, || series_body(ctx, one, names))
                .await
                .map(|Json(v)| (m, v))
        }
    });
    let out: BTreeMap<String, Arc<Value>> = futures_util::future::try_join_all(futs)
        .await?
        .into_iter()
        .collect();
    Ok(Json(SeriesBatchResp { series: out }))
}

async fn series_body(
    ctx: Arc<dyn K8sCtx>,
    q: FleetQuery,
    names: HashMap<String, Value>,
) -> ApiResult<Json<Value>> {
    let (label, window, f) = parse_common(&q, "24h")?;
    let metric = SeriesMetric::parse(q.metric.as_deref().unwrap_or("restarts"))?;
    let by = SeriesBy::parse(q.by.as_deref())?;
    // ~60 buckets by default; never finer than a minute (collector cadence),
    // and aligned to a rollup grain so the chart reads a rollup, not raw.
    // Whole hours from a day up, so a 24 h chart reads the hour tier.
    let step = queries::wide_step(
        q.step
            .unwrap_or_else(|| (window.num_seconds() / 60).clamp(60, 3600) as u32)
            .clamp(60, 86_400),
        window.num_seconds(),
    );
    let sink = sink_of(&ctx)?;
    let rows = sink
        .query_rows(&wide_series_sql(&f, window, metric, by, step))
        .await?;
    let mut series: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for r in &rows {
        let g = str_of(r, "g").to_string();
        series
            .entry(g)
            .or_default()
            .push(json!({"t": r.get("t").cloned().unwrap_or(Value::Null), "v": f64_of(r, "v")}));
    }
    let out: Vec<Value> = series
        .into_iter()
        .map(|(key, points)| {
            // Label: cluster ids → names when the key starts with one.
            let label = match metric {
                SeriesMetric::Restarts => key.clone(),
                _ => {
                    let (cid, rest) = key
                        .split_once('/')
                        .map(|(a, b)| (a, Some(b)))
                        .unwrap_or((key.as_str(), None));
                    let name = names
                        .get(cid)
                        .and_then(|c| c.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or(cid);
                    match rest {
                        Some(r) => format!("{name}/{r}"),
                        None => name.to_string(),
                    }
                }
            };
            json!({"key": key, "label": label, "points": points})
        })
        .collect();
    Ok(Json(json!({
        "window": label, "metric": metric.as_str(), "unit": metric.unit(),
        "by": if metric == SeriesMetric::Restarts { "class" } else { q.by.as_deref().unwrap_or("cluster") },
        "step_secs": step, "series": out,
    })))
}

/// `GET /k8s/monitor/fleet/events?window=&class=&sort=&dir=&limit=&offset=&cluster=&ns=&workload=&pod=`.
async fn events(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<FleetQuery>,
) -> ApiResult<Json<Arc<Value>>> {
    let (q, _, names) = resolve_fleet_context(&ctx, &user, q).await?;
    // Cluster names / colours decorate the rows: a registry change is a new key.
    let key = format!("fleet:events:{q:?}:{}", registry_stamp(&names));
    cached(key, || events_body(ctx, q, names)).await
}

async fn events_body(
    ctx: Arc<dyn K8sCtx>,
    q: FleetQuery,
    names: HashMap<String, Value>,
) -> ApiResult<Json<Value>> {
    let (label, window, f) = parse_common(&q, "24h")?;
    if let Some(c) = q.class.as_deref().filter(|c| !c.is_empty()) {
        if !ident_ok(c) {
            return Err(Error::Invalid("bad class".into()).into());
        }
    }
    let sort = q.sort.clone().unwrap_or_default();
    let desc = q.dir.as_deref().unwrap_or("desc") != "asc";
    let limit = q.limit.unwrap_or(200);
    let offset = q.offset.unwrap_or(0);
    let (page_sql, total_sql) =
        events_sql(&f, window, q.class.as_deref(), &sort, desc, limit, offset)?;
    let sink = sink_of(&ctx)?;
    let (rows, total) = tokio::join!(sink.query_rows(&page_sql), sink.query_rows(&total_sql));
    let rows: Vec<Value> = rows?
        .into_iter()
        .map(|mut r| {
            if let Some(d) = r.get("detail").and_then(Value::as_str) {
                r["detail"] = serde_json::from_str(d).unwrap_or(Value::Null);
            }
            let cid = str_of(&r, "cluster_id").to_string();
            r["cluster"] = cluster_json(&names, &cid);
            r
        })
        .collect();
    let total = total?.first().map(|r| f64_of(r, "n") as u64).unwrap_or(0);
    Ok(Json(json!({
        "window": label, "sort": if sort.is_empty() { "ts" } else { sort.as_str() }, "dir": if desc { "desc" } else { "asc" },
        "total": total, "offset": offset, "rows": rows,
    })))
}

/// `GET /k8s/monitor/fleet/requests?window=&cluster=&ns=&workload=&pod=`.
async fn requests(
    State(ctx): State<Arc<dyn K8sCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<FleetQuery>,
) -> ApiResult<Json<Value>> {
    let (q, clusters, names) = resolve_fleet_context(&ctx, &user, q).await?;
    requests_body(ctx, q, clusters, names).await
}

async fn requests_body(
    ctx: Arc<dyn K8sCtx>,
    q: FleetQuery,
    clusters: Vec<otto_state::K8sCluster>,
    names: HashMap<String, Value>,
) -> ApiResult<Json<Value>> {
    let (label, window, f) = parse_common(&q, "24h")?;
    let sink = sink_of(&ctx)?;
    // Which registered clusters keep request labels — so the page can say
    // "enable it on X" instead of showing an inexplicable empty table.
    let repo = otto_state::K8sMonitorRepo::new(ctx.pool());
    let mut enabled_on: Vec<Value> = Vec::new();
    let mut disabled_on: Vec<Value> = Vec::new();
    for c in clusters
        .into_iter()
        .filter(|c| scope_has_cluster(q.scope.as_ref(), c.id.as_str()))
    {
        let on = repo
            .get_config(c.id.as_str())
            .await
            .ok()
            .flatten()
            .map(|r| r.request_labels)
            .unwrap_or(false);
        let v = json!({"id": c.id, "name": c.name});
        if on {
            enabled_on.push(v);
        } else {
            disabled_on.push(v);
        }
    }
    // Only the ClickHouse half is cached — the enabled/disabled lists above
    // follow a config change at once.
    let key = format!("fleet:requests-rows:{q:?}:{}", registry_stamp(&names));
    let Json(raw) = cached(key, || async {
        Ok(Json(Value::Array(
            sink.query_rows(&requests_sql(&f, window)).await?,
        )))
    })
    .await?;
    let rows: Vec<Value> = raw
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .filter(|r| !str_of(r, "path").is_empty())
        .map(|r| {
            let rps = f64_of(r, "rps");
            let err = f64_of(r, "err_rps");
            json!({
                "path": str_of(r, "path"), "method": str_of(r, "method"),
                "rps": rps, "err_pct": if rps > 0.0 { 100.0 * err / rps } else { 0.0 },
                "avg_ms": f64_of(r, "avg_ms"),
            })
        })
        .collect();
    Ok(Json(json!({
        "window": label, "enabled_on": enabled_on, "disabled_on": disabled_on, "rows": rows,
    })))
}

/// `true` when the metric's per-path labels are worth keeping (requests +
/// latency sums/counts — never histogram buckets, they are the volume).
pub fn keeps_request_labels(metric: &str) -> bool {
    is_counter(metric)
        && !metric.ends_with("_bucket")
        && (REQUEST_COUNTERS.contains(&metric)
            || LATENCY_SUMS.contains(&metric)
            || LATENCY_COUNTS.contains(&metric))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f() -> FleetFilter {
        FleetFilter::parse(Some("c1,c2"), Some("shop"), Some("web"), None).unwrap()
    }

    #[test]
    fn filter_parses_and_rejects() {
        let x = f();
        assert_eq!(x.clusters, vec!["c1".to_string(), "c2".to_string()]);
        assert_eq!(
            x.sql(),
            " AND cluster_id IN ('c1', 'c2') AND namespace = 'shop' AND workload = 'web'"
        );
        assert!(FleetFilter::parse(Some("c1;drop"), None, None, None).is_err());
        assert!(FleetFilter::parse(None, Some("a b"), None, None).is_err());
        assert!(FleetFilter::parse(None, None, None, Some("p'1")).is_err());
        let empty = FleetFilter::parse(Some(" , "), None, None, None).unwrap();
        assert_eq!(empty.sql(), "");
    }

    #[test]
    fn scope_limits_every_fleet_query_to_granted_clusters_and_namespaces() {
        // S6-05: a user granted only `namespace:shop` on c1 and all of c2.
        let scope: FleetScope = vec![
            ("c1".into(), Some(vec!["shop".into()])),
            ("c2".into(), None),
        ];
        let mut x = FleetFilter::parse(None, None, None, None).unwrap();
        x.scope = Some(scope.clone());
        let s = x.sql();
        assert_eq!(
            s,
            " AND ((cluster_id = 'c1' AND namespace IN ('shop')) OR cluster_id = 'c2')"
        );
        let w = Duration::hours(1);
        for sql in [
            memory_sql(&x, w, Group::Workload),
            restarts_sql(&x, w, Group::Pod),
            rates_sql(&x, w, Group::Workload),
            latency_buckets_sql(&x, w, Group::Pod),
            latency_avg_sql(&x, w, Group::Workload),
            requests_sql(&x, w),
            pods_sql(&x, w, 10),
            series_sql(&x, w, SeriesMetric::Restarts, SeriesBy::Cluster, 60),
            wide_series_sql(&x, w, SeriesMetric::Mem, SeriesBy::Namespace, 60),
        ] {
            assert!(sql.contains("namespace IN ('shop')"), "{sql}");
        }
        assert!(scope_allows(Some(&scope), "c1", "shop"));
        assert!(!scope_allows(Some(&scope), "c1", "payments"));
        assert!(scope_allows(Some(&scope), "c2", "anything"));
        assert!(!scope_allows(Some(&scope), "c3", "shop"));
        assert!(scope_allows(None, "c3", "shop"));
        assert_eq!(scope_sql(&Vec::new()), " AND 0", "no grants ⇒ no rows");
        // The scope is part of the cache key (`{q:?}`), never of the query
        // string.
        let mut q = FleetQuery::default();
        let open = format!("{q:?}");
        q.scope = Some(scope);
        assert_ne!(open, format!("{q:?}"));
    }

    #[test]
    fn table_queries_group_and_filter() {
        let w = Duration::hours(1);
        let m = memory_sql(&f(), w, Group::Workload);
        assert!(m.contains("GROUP BY cluster_id, namespace, workload, pod, metric"));
        assert!(m.contains("multiIf(metric = 'mem_working_set_bytes', 0"));
        assert!(m.contains("cluster_id IN ('c1', 'c2')"));
        let p = memory_sql(&f(), w, Group::Pod);
        assert!(p.contains("GROUP BY cluster_id, namespace, workload, pod, pod, metric"));
        let r = restarts_sql(&f(), w, Group::Workload);
        assert!(r.contains("kind IN ('restart', 'churn')"));
        let rates = rates_sql(&f(), w, Group::Workload);
        assert!(rates.contains(" AS rps"));
        assert!(rates.contains("FROM k8s_samples_1m"), "1 h → minute tier");
        assert!(rates.contains("GROUP BY cluster_id, namespace, workload, pod, series"));
        assert!(rates.contains("startsWith("));
        assert!(latency_buckets_sql(&f(), w, Group::Workload).contains("lb['le'] AS le"));
        assert!(latency_avg_sql(&f(), w, Group::Workload).contains("1000 * sumIf"));
    }

    #[test]
    fn series_variants() {
        let w = Duration::hours(24);
        let s = series_sql(&f(), w, SeriesMetric::Restarts, SeriesBy::Cluster, 600);
        assert!(s.contains("class AS g"));
        assert!(s.contains("kind = 'restart'"));
        let m = series_sql(&f(), w, SeriesMetric::Mem, SeriesBy::Workload, 600);
        assert!(m.contains("concat(cluster_id, '/', namespace, '/', workload) AS g"));
        assert!(m.contains("argMin(v, rank)"));
        let r = series_sql(&f(), w, SeriesMetric::Rps, SeriesBy::Namespace, 5);
        assert!(r.contains("/ 10 AS v"), "step floors at 10s");
        assert!(series_sql(&f(), w, SeriesMetric::Err, SeriesBy::Pod, 60)
            .contains("100 * sumIf(d, startsWith("));
        assert!(
            m.contains("FROM k8s_samples_5m"),
            "24 h at a 600 s step → 5-minute tier"
        );
        assert!(
            series_sql(&f(), w, SeriesMetric::Latency, SeriesBy::Cluster, 60).contains("is_count")
        );
        assert!(SeriesMetric::parse("cpu").is_err());
        assert!(SeriesBy::parse(Some("node")).is_err());
    }

    #[test]
    fn events_sort_allowlist_and_paging() {
        let w = Duration::hours(1);
        let (page, total) = events_sql(&f(), w, Some("oom"), "class", false, 50, 100).unwrap();
        assert!(page.contains("ORDER BY class ASC, ts DESC LIMIT 50 OFFSET 100"));
        assert!(page.contains("class = 'oom'"));
        assert!(total.starts_with("SELECT count() AS n"));
        assert!(total.contains("class = 'oom'"));
        assert!(events_sql(&f(), w, None, "detail; DROP", true, 1, 0).is_err());
        let (churn, _) = events_sql(&f(), w, Some("churn"), "", true, 5000, 0).unwrap();
        assert!(churn.contains("kind = 'churn'"));
        assert!(churn.contains("LIMIT 1000"));
    }

    #[test]
    fn requests_query_needs_path_label() {
        let q = requests_sql(&f(), Duration::hours(1));
        assert!(q.contains("labels['path'] != ''"));
        assert!(q.contains("lb['method'] AS method"));
        assert!(q.contains("LIMIT 500"));
        assert!(keeps_request_labels("http_requests_total"));
        assert!(keeps_request_labels("http_server_requests_seconds_count"));
        assert!(!keeps_request_labels(
            "http_request_duration_seconds_bucket"
        ));
        assert!(!keeps_request_labels("mem_sys_bytes"));
    }

    #[test]
    fn filters_and_pods() {
        let q = filters_sql(Duration::hours(6));
        assert!(q.contains("UNION ALL"));
        assert!(q.contains("FROM k8s_pods_1h WHERE t >= toDateTime("));
        assert!(q.contains("INTERVAL 21600 SECOND"));
        let p = pods_sql(&f(), Duration::hours(1), 99_999);
        assert!(p.contains("LIMIT 5000"));
        assert!(p.contains("workload = 'web'"));
    }

    #[test]
    fn compare_snapshot_rows_maintains_total_order_with_nan_metrics() {
        let mk = |workload: &str, latency_ms: f64| SnapshotRow {
            cluster: Value::Null,
            cluster_name_lower: String::new(),
            cluster_id: String::new(),
            namespace: String::new(),
            workload: workload.into(),
            pod: String::new(),
            search_haystack: String::new(),
            pods: 1,
            restarts: RestartCounts::default(),
            restarts_total: 0,
            churn: 0,
            mem_last: 0.0,
            mem_avg: 0.0,
            mem_max: 0.0,
            rps: 0.0,
            err_pct: 0.0,
            latency_kind: "http",
            latency_ms,
        };
        let mut rows = [mk("c", 20.0), mk("a", f64::NAN), mk("b", 10.0)];
        rows.sort_by(|x, y| compare_snapshot_rows(x, y, "latency_ms", true));
        let names: Vec<&str> = rows.iter().map(|r| r.workload.as_str()).collect();
        assert_eq!(names, vec!["c", "b", "a"]);
    }
}
