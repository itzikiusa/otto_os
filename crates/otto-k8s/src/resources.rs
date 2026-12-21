//! Row normalisation — `kubectl get … -o json` → the flat `K8sRow` the UI
//! table renders (contract §3.2, §4.2–§4.5).
//!
//! Everything here is pure (JSON in → rows out) so it is unit-tested against
//! fixture files copied from real clusters (`testdata/*.json`). The only I/O is
//! in [`list`], [`detail`], [`nodes`], [`namespaces`], [`containers`] and
//! [`metrics`], which run kubectl through [`crate::cli::Kubectl`] and then call
//! the pure functions. Secrets are the one kind whose payload never leaves the
//! daemon: rows carry `type` + key NAMES only and the detail manifest has every
//! `data` / `stringData` value replaced by `<redacted>`.
//!
//! Metrics come from the metrics-server API (`get --raw /apis/metrics.k8s.io/…`)
//! rather than `kubectl top`'s text table — same data, already JSON, and
//! `Quantity` strings are parsed here (`parse_cpu_millicores` /
//! `parse_mem_bytes`).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::cli::Kubectl;
use crate::monitor::gateway::KubeProxy;

/// Resource kinds the console lists (contract §3.2) plus the two cluster-scoped
/// kinds the detail endpoint accepts (`nodes`, `namespaces`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Pods,
    Deployments,
    Statefulsets,
    Daemonsets,
    Replicasets,
    Jobs,
    Cronjobs,
    Services,
    Ingresses,
    Configmaps,
    Secrets,
    Pvcs,
    Hpas,
    Rollouts,
    Applications,
    Events,
    Nodes,
    Namespaces,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        let mut buf = [0u8; 32];
        if trimmed.len() > buf.len() || !trimmed.is_ascii() {
            return None;
        }
        for (dst, &b) in buf.iter_mut().zip(trimmed.as_bytes()) {
            *dst = b.to_ascii_lowercase();
        }
        let lower = std::str::from_utf8(&buf[..trimmed.len()]).ok()?;
        Some(match lower {
            "pods" | "pod" | "po" => Kind::Pods,
            "deployments" | "deployment" | "deploy" => Kind::Deployments,
            "statefulsets" | "statefulset" | "sts" => Kind::Statefulsets,
            "daemonsets" | "daemonset" | "ds" => Kind::Daemonsets,
            "replicasets" | "replicaset" | "rs" => Kind::Replicasets,
            "jobs" | "job" => Kind::Jobs,
            "cronjobs" | "cronjob" | "cj" => Kind::Cronjobs,
            "services" | "service" | "svc" => Kind::Services,
            "ingresses" | "ingress" | "ing" => Kind::Ingresses,
            "configmaps" | "configmap" | "cm" => Kind::Configmaps,
            "secrets" | "secret" => Kind::Secrets,
            "pvcs" | "pvc" | "persistentvolumeclaims" => Kind::Pvcs,
            "hpas" | "hpa" | "horizontalpodautoscalers" => Kind::Hpas,
            "rollouts" | "rollout" | "ro" => Kind::Rollouts,
            "applications" | "application" | "app" | "apps" => Kind::Applications,
            "events" | "event" | "ev" => Kind::Events,
            "nodes" | "node" | "no" => Kind::Nodes,
            "namespaces" | "namespace" | "ns" => Kind::Namespaces,
            _ => return None,
        })
    }

    /// Canonical wire name (what `K8sRow.kind` carries).
    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::Pods => "pods",
            Kind::Deployments => "deployments",
            Kind::Statefulsets => "statefulsets",
            Kind::Daemonsets => "daemonsets",
            Kind::Replicasets => "replicasets",
            Kind::Jobs => "jobs",
            Kind::Cronjobs => "cronjobs",
            Kind::Services => "services",
            Kind::Ingresses => "ingresses",
            Kind::Configmaps => "configmaps",
            Kind::Secrets => "secrets",
            Kind::Pvcs => "pvcs",
            Kind::Hpas => "hpas",
            Kind::Rollouts => "rollouts",
            Kind::Applications => "applications",
            Kind::Events => "events",
            Kind::Nodes => "nodes",
            Kind::Namespaces => "namespaces",
        }
    }

    /// The resource name handed to kubectl. CRDs are fully qualified so an
    /// unrelated CRD with the same short name can never be picked up.
    pub fn kubectl_resource(&self) -> &'static str {
        match self {
            Kind::Pvcs => "persistentvolumeclaims",
            Kind::Hpas => "horizontalpodautoscalers",
            Kind::Rollouts => "rollouts.argoproj.io",
            Kind::Applications => "applications.argoproj.io",
            other => other.as_str(),
        }
    }

    pub fn namespaced(&self) -> bool {
        !matches!(self, Kind::Nodes | Kind::Namespaces)
    }

    /// Maps the Argo `status.resources[].kind` workload kinds (Deployment,
    /// StatefulSet, DaemonSet, Rollout, Pod, CronJob) to a [`Kind`]; any other
    /// kind is `None`.
    pub fn from_k8s_kind(s: &str) -> Option<Self> {
        match s {
            "Deployment" => Some(Kind::Deployments),
            "StatefulSet" => Some(Kind::Statefulsets),
            "DaemonSet" => Some(Kind::Daemonsets),
            "Rollout" => Some(Kind::Rollouts),
            "Pod" => Some(Kind::Pods),
            "CronJob" => Some(Kind::Cronjobs),
            _ => None,
        }
    }
}

/// Health colouring the table uses (§4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Ok,
    Warn,
    Bad,
    Progressing,
}

/// One table row (contract §3.2 `K8sRow`). `cpu` is millicores, `mem` bytes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct K8sRow {
    pub name: String,
    pub namespace: String,
    pub kind: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restarts: Option<i64>,
    pub age_seconds: i64,
    /// Unix seconds the age counts from (`creationTimestamp`; an event's
    /// last-seen time) — the UI renders Age as `now - created_at`, so a 304
    /// (same rows kept) never freezes the column (perf R1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    /// `metadata.uid` / `metadata.resourceVersion`: the list's content
    /// version is built from these (never sent).
    #[serde(skip)]
    pub uid: String,
    #[serde(skip)]
    pub resource_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<String>>,
    pub labels: BTreeMap<String, String>,
    pub extra: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<Health>,
}

/// `GET /k8s/clusters/{id}/nodes` row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeRow {
    #[serde(default)]
    pub pressure: Vec<String>,
    pub name: String,
    pub status: String,
    pub roles: String,
    pub version: String,
    /// Millicores.
    pub cpu_capacity: i64,
    /// Bytes.
    pub mem_capacity: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_usage: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_usage: Option<i64>,
    pub age_seconds: i64,
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamespaceRow {
    pub name: String,
    pub status: String,
    pub age_seconds: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainerRow {
    pub name: String,
    pub image: String,
    pub ready: bool,
    pub state: String,
    pub restarts: i64,
    pub init: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRow {
    #[serde(rename = "type")]
    pub kind: String,
    pub reason: String,
    pub message: String,
    pub count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<String>,
    pub first_seen: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainerMetrics {
    pub name: String,
    pub cpu_millicores: i64,
    pub mem_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PodMetrics {
    pub name: String,
    pub namespace: String,
    pub cpu_millicores: i64,
    pub mem_bytes: i64,
    pub containers: Vec<ContainerMetrics>,
}

// ---------------------------------------------------------------------------
// JSON helpers
// ---------------------------------------------------------------------------

pub(crate) fn s<'a>(v: &'a Value, ptr: &str) -> Option<&'a str> {
    v.pointer(ptr).and_then(Value::as_str)
}

pub(crate) fn i(v: &Value, ptr: &str) -> Option<i64> {
    v.pointer(ptr).and_then(|x| {
        x.as_i64().or_else(|| {
            x.as_f64()
                .filter(|f| f.is_finite() && *f >= i64::MIN as f64 && *f < i64::MAX as f64)
                .map(|f| f as i64)
        })
    })
}

pub(crate) fn b(v: &Value, ptr: &str) -> Option<bool> {
    v.pointer(ptr).and_then(Value::as_bool)
}

pub(crate) fn arr<'a>(v: &'a Value, ptr: &str) -> &'a [Value] {
    v.pointer(ptr)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

pub(crate) fn string_map(v: Option<&Value>) -> BTreeMap<String, String> {
    v.and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn age_seconds(v: &Value, ptr: &str, now: DateTime<Utc>) -> i64 {
    s(v, ptr)
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| (now - t.with_timezone(&Utc)).num_seconds().max(0))
        .unwrap_or(0)
}

fn created_and_age(v: &Value, ptr: &str, now: DateTime<Utc>) -> (Option<i64>, i64) {
    match s(v, ptr).and_then(|t| DateTime::parse_from_rfc3339(t).ok()) {
        Some(t) => {
            let created = t.timestamp();
            let age = (now.timestamp() - created).max(0);
            (Some(created), age)
        }
        None => (None, 0),
    }
}

fn images(v: &Value) -> Option<Vec<String>> {
    // Order-preserving de-dupe without allocating duplicate Strings before dedup.
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for c in arr(v, "/spec/containers")
        .iter()
        .chain(arr(v, "/spec/template/spec/containers"))
        .chain(arr(v, "/spec/jobTemplate/spec/template/spec/containers"))
    {
        if let Some(im) = s(c, "/image") {
            if seen.insert(im) {
                out.push(im.to_string());
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

fn base_row(kind: Kind, item: &Value, now: DateTime<Utc>) -> K8sRow {
    let (created_at, age_seconds) = created_and_age(item, "/metadata/creationTimestamp", now);
    K8sRow {
        name: s(item, "/metadata/name").unwrap_or("").to_string(),
        namespace: s(item, "/metadata/namespace").unwrap_or("").to_string(),
        kind: kind.as_str().to_string(),
        status: String::new(),
        ready: None,
        restarts: None,
        age_seconds,
        created_at,
        uid: s(item, "/metadata/uid").unwrap_or("").to_string(),
        resource_version: s(item, "/metadata/resourceVersion")
            .unwrap_or("")
            .to_string(),
        node: None,
        ip: None,
        cpu: None,
        mem: None,
        images: None,
        labels: string_map(item.pointer("/metadata/labels")),
        extra: BTreeMap::new(),
        health: None,
    }
}

fn put(extra: &mut BTreeMap<String, String>, k: &str, v: impl ToString) {
    extra.insert(k.to_string(), v.to_string());
}

/// One `spec.selector.matchExpressions` requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectorOp {
    In(Vec<String>),
    NotIn(Vec<String>),
    Exists,
    DoesNotExist,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectorExpression {
    pub key: String,
    pub op: SelectorOp,
}

/// Parsed Kubernetes `metav1.LabelSelector` (`matchLabels` + `matchExpressions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkloadSelector {
    pub match_labels: BTreeMap<String, String>,
    pub match_expressions: Vec<SelectorExpression>,
}

impl WorkloadSelector {
    /// Parse `spec.selector` (`matchLabels` and/or `matchExpressions`) from a
    /// workload manifest, falling back to `status.selector` (used by Argo
    /// Rollouts with `spec.workloadRef` when `spec.selector` is omitted).
    /// Returns `None` when no selector requirements exist or when an
    /// expression has an invalid/unrecognized operator (fail closed rather
    /// than widening to unrelated pods).
    pub fn from_item(item: &Value) -> Option<Self> {
        Self::from_workload(item, false)
    }

    pub(crate) fn from_workload(item: &Value, rollout: bool) -> Option<Self> {
        if let Some(sel) = item.pointer("/spec/selector").and_then(Value::as_object) {
            let mut match_labels = BTreeMap::new();
            if let Some(ml) = sel.get("matchLabels").and_then(Value::as_object) {
                for (k, v) in ml {
                    if let Some(val) = v.as_str() {
                        match_labels.insert(k.clone(), val.to_string());
                    }
                }
            }
            let mut match_expressions = Vec::new();
            if let Some(exprs) = sel.get("matchExpressions").and_then(Value::as_array) {
                for expr in exprs {
                    let key = expr
                        .get("key")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|k| !k.is_empty())?;
                    let operator = expr.get("operator").and_then(Value::as_str)?;
                    let values: Vec<String> = expr
                        .get("values")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    let op = match operator {
                        "In" if !values.is_empty() => SelectorOp::In(values),
                        "NotIn" if !values.is_empty() => SelectorOp::NotIn(values),
                        "Exists" => SelectorOp::Exists,
                        "DoesNotExist" => SelectorOp::DoesNotExist,
                        _ => return None,
                    };
                    match_expressions.push(SelectorExpression {
                        key: key.to_string(),
                        op,
                    });
                }
            }
            if !match_labels.is_empty() || !match_expressions.is_empty() {
                return Some(Self {
                    match_labels,
                    match_expressions,
                });
            }
        }
        let mut fallback =
            Self::parse_selector_string(item.pointer("/status/selector")?.as_str()?)?;
        // Argo includes the active ReplicaSet hash in its status selector.
        // Keep preview pods visible, but never alter an explicit spec selector.
        if rollout {
            fallback.match_labels.remove("rollouts-pod-template-hash");
        }
        Some(fallback)
    }

    /// Parse a Kubernetes string label selector (`a=b,c!=d,tier in (x,y),!k`)
    /// such as `status.selector` on Argo Rollouts / HPAs. Fails closed on
    /// unrecognized syntax.
    pub fn parse_selector_string(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let mut parts: Vec<&str> = Vec::new();
        let mut depth = 0usize;
        let mut start = 0usize;
        for (idx, ch) in raw.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    if depth == 0 {
                        return None;
                    }
                    depth -= 1;
                }
                ',' if depth == 0 => {
                    let part = raw[start..idx].trim();
                    if !part.is_empty() {
                        parts.push(part);
                    }
                    start = idx + 1;
                }
                _ => {}
            }
        }
        if depth != 0 {
            return None;
        }
        let tail = raw[start..].trim();
        if !tail.is_empty() {
            parts.push(tail);
        }
        let mut match_labels = BTreeMap::new();
        let mut match_expressions = Vec::new();
        for part in parts {
            if let Some((k, v)) = part.split_once("!=") {
                let key = k.trim();
                let val = v.trim();
                if key.is_empty() || val.is_empty() {
                    return None;
                }
                match_expressions.push(SelectorExpression {
                    key: key.to_string(),
                    op: SelectorOp::NotIn(vec![val.to_string()]),
                });
            } else if let Some((k, v)) = part.split_once("==") {
                let key = k.trim();
                let val = v.trim();
                if key.is_empty() || val.is_empty() {
                    return None;
                }
                match_labels.insert(key.to_string(), val.to_string());
            } else if let Some((k, v)) = part.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if key.is_empty() || val.is_empty() {
                    return None;
                }
                match_labels.insert(key.to_string(), val.to_string());
            } else if let Some((k, rest)) = part.split_once(" notin ") {
                let key = k.trim();
                let inner = rest.trim().strip_prefix('(')?.strip_suffix(')')?;
                let vals: Vec<String> = inner
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                if key.is_empty() || vals.is_empty() {
                    return None;
                }
                match_expressions.push(SelectorExpression {
                    key: key.to_string(),
                    op: SelectorOp::NotIn(vals),
                });
            } else if let Some((k, rest)) = part.split_once(" in ") {
                let key = k.trim();
                let inner = rest.trim().strip_prefix('(')?.strip_suffix(')')?;
                let vals: Vec<String> = inner
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                if key.is_empty() || vals.is_empty() {
                    return None;
                }
                match_expressions.push(SelectorExpression {
                    key: key.to_string(),
                    op: SelectorOp::In(vals),
                });
            } else if let Some(key) = part.strip_prefix('!') {
                let key = key.trim();
                if key.is_empty() || key.contains(char::is_whitespace) {
                    return None;
                }
                match_expressions.push(SelectorExpression {
                    key: key.to_string(),
                    op: SelectorOp::DoesNotExist,
                });
            } else {
                if part.contains(char::is_whitespace) {
                    return None;
                }
                match_expressions.push(SelectorExpression {
                    key: part.to_string(),
                    op: SelectorOp::Exists,
                });
            }
        }
        if match_labels.is_empty() && match_expressions.is_empty() {
            return None;
        }
        Some(Self {
            match_labels,
            match_expressions,
        })
    }

    /// Format as a `kubectl -l` / Kubernetes `labelSelector` expression.
    pub fn to_selector_string(&self) -> String {
        let mut parts = Vec::with_capacity(self.match_labels.len() + self.match_expressions.len());
        for (k, v) in &self.match_labels {
            parts.push(format!("{k}={v}"));
        }
        for expr in &self.match_expressions {
            match &expr.op {
                SelectorOp::In(vals) => parts.push(format!("{} in ({})", expr.key, vals.join(","))),
                SelectorOp::NotIn(vals) => {
                    parts.push(format!("{} notin ({})", expr.key, vals.join(",")))
                }
                SelectorOp::Exists => parts.push(expr.key.clone()),
                SelectorOp::DoesNotExist => parts.push(format!("!{}", expr.key)),
            }
        }
        parts.join(",")
    }

    /// Evaluate whether `labels` satisfy every `matchLabels` and `matchExpressions` clause.
    pub fn matches_labels(&self, labels: &BTreeMap<String, String>) -> bool {
        if !self
            .match_labels
            .iter()
            .all(|(k, v)| labels.get(k).map(String::as_str) == Some(v.as_str()))
        {
            return false;
        }
        for expr in &self.match_expressions {
            let actual = labels.get(&expr.key);
            let ok = match &expr.op {
                SelectorOp::In(vals) => actual.is_some_and(|v| vals.iter().any(|c| c == v)),
                SelectorOp::NotIn(vals) => actual.is_none_or(|v| !vals.iter().any(|c| c == v)),
                SelectorOp::Exists => actual.is_some(),
                SelectorOp::DoesNotExist => actual.is_none(),
            };
            if !ok {
                return false;
            }
        }
        true
    }

    /// Evaluate whether a Kubernetes Pod JSON object satisfies this selector
    /// directly against `/metadata/labels` without allocating a temporary map.
    pub fn matches_pod(&self, pod: &Value) -> bool {
        let labels = pod.pointer("/metadata/labels").and_then(Value::as_object);
        let get = |k: &str| labels.and_then(|m| m.get(k)).and_then(Value::as_str);
        if !self
            .match_labels
            .iter()
            .all(|(k, v)| get(k) == Some(v.as_str()))
        {
            return false;
        }
        for expr in &self.match_expressions {
            let actual = get(&expr.key);
            let ok = match &expr.op {
                SelectorOp::In(vals) => actual.is_some_and(|v| vals.iter().any(|c| c == v)),
                SelectorOp::NotIn(vals) => actual.is_none_or(|v| !vals.iter().any(|c| c == v)),
                SelectorOp::Exists => actual.is_some(),
                SelectorOp::DoesNotExist => actual.is_none(),
            };
            if !ok {
                return false;
            }
        }
        true
    }
}

/// `spec.selector` (`matchLabels` + `matchExpressions`) as a Kubernetes label
/// selector string — what the UI feeds back as `?label=` to list a workload's
/// pods and `-l` for its logs.
pub fn label_selector(item: &Value) -> Option<String> {
    WorkloadSelector::from_item(item).map(|s| s.to_selector_string())
}

fn put_selector(row: &mut K8sRow, item: &Value) {
    put_opt(&mut row.extra, "selector", label_selector(item));
}

fn put_opt(extra: &mut BTreeMap<String, String>, k: &str, v: Option<impl ToString>) {
    if let Some(v) = v {
        extra.insert(k.to_string(), v.to_string());
    }
}

// ---------------------------------------------------------------------------
// Quantities
// ---------------------------------------------------------------------------

/// Parse a Kubernetes CPU quantity (`250m`, `1`, `1.5`, `1500u`, `12345678n`)
/// into millicores (rounded to nearest).
pub fn parse_cpu_millicores(q: &str) -> Option<i64> {
    cpu_millicores(q)
        .filter(|m| m.is_finite() && *m >= 0.0 && *m < i64::MAX as f64)
        .map(|m| m.round() as i64)
}

fn cpu_millicores(q: &str) -> Option<f64> {
    let q = q.trim();
    if q.is_empty() {
        return None;
    }
    let (num, suffix) = split_quantity(q);
    let n: f64 = num.parse().ok()?;
    let millis = match suffix {
        "" => n * 1000.0,
        "m" => n,
        "u" => n / 1_000.0,
        "n" => n / 1_000_000.0,
        "k" => n * 1_000_000.0,
        _ => return None,
    };
    Some(millis)
}

/// Parse a Kubernetes memory quantity (`128Mi`, `1Gi`, `20480Ki`, `1000000`,
/// `1G`, `1e3`) into bytes.
pub fn parse_mem_bytes(q: &str) -> Option<i64> {
    let q = q.trim();
    if q.is_empty() {
        return None;
    }
    let (num, suffix) = split_quantity(q);
    let n: f64 = num.parse().ok()?;
    let mult: f64 = match suffix {
        "" => 1.0,
        "Ki" => 1024.0,
        "Mi" => 1024f64.powi(2),
        "Gi" => 1024f64.powi(3),
        "Ti" => 1024f64.powi(4),
        "Pi" => 1024f64.powi(5),
        "Ei" => 1024f64.powi(6),
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "P" => 1e15,
        "E" => 1e18,
        "m" => 1e-3,
        _ => return None,
    };
    let bytes = n * mult;
    if !bytes.is_finite() || bytes < 0.0 || bytes >= i64::MAX as f64 {
        return None;
    }
    Some(bytes.round() as i64)
}

/// Split `12.5Gi` → (`12.5`, `Gi`); exponent forms (`1e3`) keep the exponent in
/// the numeric part.
fn split_quantity(q: &str) -> (&str, &str) {
    let bytes = q.as_bytes();
    let mut end = 0;
    while end < bytes.len() {
        let c = bytes[end] as char;
        let numeric = c.is_ascii_digit() || c == '.' || c == '-' || c == '+';
        let exponent = (c == 'e' || c == 'E')
            && end + 1 < bytes.len()
            && (bytes[end + 1].is_ascii_digit()
                || bytes[end + 1] == b'-'
                || bytes[end + 1] == b'+')
            && bytes[end + 1..]
                .iter()
                .all(|b| b.is_ascii_digit() || *b == b'-' || *b == b'+');
        if !(numeric || exponent) {
            break;
        }
        end += 1;
    }
    (&q[..end], &q[end..])
}

// ---------------------------------------------------------------------------
// Per-kind normalisation
// ---------------------------------------------------------------------------

/// Normalise one `kubectl get -o json` item of `kind` into a row.
pub fn normalize(kind: Kind, item: &Value, now: DateTime<Utc>) -> K8sRow {
    let mut row = base_row(kind, item, now);
    match kind {
        Kind::Pods => pod(&mut row, item),
        Kind::Deployments => {
            deployment(&mut row, item);
            put_selector(&mut row, item);
        }
        Kind::Statefulsets => {
            statefulset(&mut row, item);
            put_selector(&mut row, item);
        }
        Kind::Daemonsets => {
            daemonset(&mut row, item);
            put_selector(&mut row, item);
        }
        Kind::Replicasets => {
            replicaset(&mut row, item);
            put_selector(&mut row, item);
        }
        Kind::Jobs => {
            job(&mut row, item);
            put_selector(&mut row, item);
        }
        Kind::Cronjobs => cronjob(&mut row, item),
        Kind::Services => service(&mut row, item),
        Kind::Ingresses => ingress(&mut row, item),
        Kind::Configmaps => configmap(&mut row, item),
        Kind::Secrets => secret(&mut row, item),
        Kind::Pvcs => pvc(&mut row, item),
        Kind::Hpas => hpa(&mut row, item),
        Kind::Rollouts => {
            rollout(&mut row, item);
            if let Some(sel) = WorkloadSelector::from_workload(item, true) {
                let s = sel.to_selector_string();
                if !s.is_empty() {
                    row.extra.insert("selector".into(), s);
                }
            }
        }
        Kind::Applications => application(&mut row, item),
        Kind::Events => event(&mut row, item, now),
        Kind::Nodes => {
            let n = node(item, now);
            row.status = n.status;
            row.health = Some(if row.status.starts_with("Ready") {
                Health::Ok
            } else {
                Health::Bad
            });
            put(&mut row.extra, "roles", n.roles);
            put(&mut row.extra, "version", n.version);
        }
        Kind::Namespaces => {
            row.status = s(item, "/status/phase").unwrap_or("").to_string();
            row.health = Some(if row.status == "Active" {
                Health::Ok
            } else {
                Health::Warn
            });
        }
    }
    row
}

/// Waiting/terminated reasons that mean "this pod is broken" (§4.2 `bad`).
const BAD_REASONS: &[&str] = &[
    "CrashLoopBackOff",
    "ImagePullBackOff",
    "ErrImagePull",
    "InvalidImageName",
    "CreateContainerConfigError",
    "CreateContainerError",
    "RunContainerError",
    "Error",
    "OOMKilled",
    "Evicted",
    "Failed",
    "DeadlineExceeded",
];

fn container_reason(status: &Value) -> Option<String> {
    s(status, "/state/waiting/reason")
        .or_else(|| s(status, "/state/terminated/reason"))
        .map(str::to_string)
}

pub(crate) fn is_terminating(item: &Value) -> bool {
    s(item, "/metadata/deletionTimestamp").is_some_and(|ts| !ts.is_empty())
}

fn pod(row: &mut K8sRow, item: &Value) {
    let phase = s(item, "/status/phase").unwrap_or("Unknown").to_string();
    let statuses = arr(item, "/status/containerStatuses");
    let init_statuses = arr(item, "/status/initContainerStatuses");
    // Restartable init containers remain in the pod as sidecars. Ordinary
    // init containers finish before startup and never count toward readiness.
    let sidecars: Vec<_> = arr(item, "/spec/initContainers")
        .iter()
        .filter(|c| s(c, "/restartPolicy") == Some("Always"))
        .filter_map(|c| s(c, "/name"))
        .collect();
    let total = arr(item, "/spec/containers").len().max(statuses.len()) + sidecars.len();
    let ready = statuses
        .iter()
        .chain(
            init_statuses
                .iter()
                .filter(|c| s(c, "/name").is_some_and(|n| sidecars.contains(&n))),
        )
        .filter(|c| b(c, "/ready") == Some(true))
        .count();
    let restarts: i64 = statuses
        .iter()
        .chain(init_statuses)
        .filter_map(|c| i(c, "/restartCount"))
        .sum();

    // Reason precedence: bad container reason > init progress > waiting reason > phase.
    let bad = statuses
        .iter()
        .filter_map(container_reason)
        .find(|r| BAD_REASONS.contains(&r.as_str()));
    let init_bad = init_statuses
        .iter()
        .filter_map(container_reason)
        .find(|r| BAD_REASONS.contains(&r.as_str()));
    // A restartable init container lets the next init run as soon as
    // startup succeeds. It normally stays running for the pod's lifetime.
    let init_done = init_statuses
        .iter()
        .filter(|c| {
            if s(c, "/name").is_some_and(|n| sidecars.contains(&n)) {
                b(c, "/started") == Some(true)
            } else {
                i(c, "/state/terminated/exitCode") == Some(0)
            }
        })
        .count();
    let waiting = statuses
        .iter()
        .filter_map(|c| s(c, "/state/waiting/reason"))
        .next();

    let mut status = if is_terminating(item) {
        "Terminating".to_string()
    } else if let Some(r) = bad {
        r
    } else if let Some(r) = init_bad {
        format!("Init:{r}")
    } else if init_done < init_statuses.len() && phase == "Pending" {
        format!("Init:{init_done}/{}", init_statuses.len())
    } else if let Some(r) = waiting.filter(|_| phase == "Pending" || phase == "Running") {
        r.to_string()
    } else if phase == "Succeeded" {
        "Completed".to_string()
    } else {
        phase.clone()
    };
    if phase == "Failed" {
        if let Some(r) = s(item, "/status/reason") {
            status = r.to_string();
        }
    }

    let all_ready = total > 0
        && ready == total
        && !arr(item, "/status/conditions")
            .iter()
            .any(|c| s(c, "/type") == Some("Ready") && s(c, "/status") != Some("True"));
    let health = if status == "Completed" || (status == "Running" && all_ready) {
        Health::Ok
    } else if BAD_REASONS.contains(&status.as_str())
        || status.starts_with("Init:") && BAD_REASONS.iter().any(|r| status.ends_with(r))
        || phase == "Failed"
    {
        Health::Bad
    } else if status == "Pending"
        || status == "ContainerCreating"
        || status == "PodInitializing"
        || status.starts_with("Init:")
    {
        Health::Progressing
    } else {
        Health::Warn
    };

    row.status = status;
    row.ready = Some(format!("{ready}/{total}"));
    row.restarts = Some(restarts);
    row.node = s(item, "/spec/nodeName").map(str::to_string);
    row.ip = s(item, "/status/podIP").map(str::to_string);
    row.images = images(item);
    row.health = Some(health);
    put_opt(&mut row.extra, "uid", s(item, "/metadata/uid"));
    let ready = arr(item, "/status/conditions")
        .iter()
        .find(|c| s(c, "/type") == Some("Ready"));
    put_opt(
        &mut row.extra,
        "pod_ready",
        ready.and_then(|c| s(c, "/status")),
    );
    put(&mut row.extra, "phase", phase);
    put_opt(&mut row.extra, "qos", s(item, "/status/qosClass"));
    put(&mut row.extra, "containers", total);
    if let Some(r) = statuses
        .iter()
        .filter_map(|c| s(c, "/state/waiting/message"))
        .next()
    {
        put(&mut row.extra, "message", r);
    }
}

/// Shared readiness math for replica-managed workloads (§4.3).
fn workload(
    row: &mut K8sRow,
    desired: i64,
    updated: i64,
    ready: i64,
    available: i64,
    paused: bool,
) {
    row.ready = Some(format!("{ready}/{desired}"));
    put(&mut row.extra, "desired", desired);
    put(&mut row.extra, "updated", updated);
    put(&mut row.extra, "ready", ready);
    put(&mut row.extra, "available", available);
    if paused {
        put(&mut row.extra, "paused", "true");
    }
    let (status, health) = if desired == 0 {
        ("ScaledDown", Health::Warn)
    } else if paused {
        ("Paused", Health::Warn)
    } else if available >= desired && updated >= desired && ready >= desired {
        ("Available", Health::Ok)
    } else if available == 0 {
        ("Unavailable", Health::Bad)
    } else if updated < desired {
        ("Updating", Health::Progressing)
    } else {
        ("Progressing", Health::Progressing)
    };
    row.status = status.to_string();
    row.health = Some(health);
}

fn deployment(row: &mut K8sRow, item: &Value) {
    let desired = i(item, "/spec/replicas").unwrap_or(1);
    workload(
        row,
        desired,
        i(item, "/status/updatedReplicas").unwrap_or(0),
        i(item, "/status/readyReplicas").unwrap_or(0),
        i(item, "/status/availableReplicas").unwrap_or(0),
        b(item, "/spec/paused").unwrap_or(false),
    );
    // A Progressing=False condition (ProgressDeadlineExceeded) is a hard failure
    // even when some replicas are still available.
    let stalled = arr(item, "/status/conditions")
        .iter()
        .any(|c| s(c, "/type") == Some("Progressing") && s(c, "/status") == Some("False"));
    // Until the controller has seen the new spec, both the replica
    // counts and any failure condition still describe the old deployment.
    let stale = i(item, "/metadata/generation")
        .zip(i(item, "/status/observedGeneration"))
        .is_some_and(|(generation, observed)| observed < generation);
    if stale && desired > 0 && b(item, "/spec/paused") != Some(true) {
        row.status = "Updating".into();
        row.health = Some(Health::Progressing);
    } else if !stale && stalled && desired > 0 {
        row.status = "Failed".into();
        row.health = Some(Health::Bad);
        if let Some(r) = arr(item, "/status/conditions")
            .iter()
            .find(|c| s(c, "/type") == Some("Progressing"))
            .and_then(|c| s(c, "/reason"))
        {
            put(&mut row.extra, "reason", r);
        }
    }
    row.images = images(item);
}

fn statefulset(row: &mut K8sRow, item: &Value) {
    let desired = i(item, "/spec/replicas").unwrap_or(1);
    let ready = i(item, "/status/readyReplicas").unwrap_or(0);
    workload(
        row,
        desired,
        i(item, "/status/updatedReplicas").unwrap_or(0),
        ready,
        i(item, "/status/availableReplicas").unwrap_or(ready),
        false,
    );
    row.images = images(item);
}

fn daemonset(row: &mut K8sRow, item: &Value) {
    workload(
        row,
        i(item, "/status/desiredNumberScheduled").unwrap_or(0),
        i(item, "/status/updatedNumberScheduled").unwrap_or(0),
        i(item, "/status/numberReady").unwrap_or(0),
        i(item, "/status/numberAvailable").unwrap_or(0),
        false,
    );
    if row.status == "ScaledDown" {
        row.status = "NoNodes".into();
    }
    put_opt(
        &mut row.extra,
        "misscheduled",
        i(item, "/status/numberMisscheduled"),
    );
    row.images = images(item);
}

fn replicaset(row: &mut K8sRow, item: &Value) {
    let desired = i(item, "/spec/replicas").unwrap_or(0);
    let ready = i(item, "/status/readyReplicas").unwrap_or(0);
    workload(
        row,
        desired,
        i(item, "/status/replicas").unwrap_or(0),
        ready,
        i(item, "/status/availableReplicas").unwrap_or(0),
        false,
    );
    if desired == 0 {
        // Old ReplicaSets kept for rollback history are not a warning.
        row.status = "Inactive".into();
        row.health = Some(Health::Ok);
    }
    row.images = images(item);
}

fn job(row: &mut K8sRow, item: &Value) {
    let completions = i(item, "/spec/completions").unwrap_or(1);
    let succeeded = i(item, "/status/succeeded").unwrap_or(0);
    let failed = i(item, "/status/failed").unwrap_or(0);
    let active = i(item, "/status/active").unwrap_or(0);
    let cond = |t: &str| {
        arr(item, "/status/conditions")
            .iter()
            .any(|c| s(c, "/type") == Some(t) && s(c, "/status") == Some("True"))
    };
    let (status, health) = if cond("Complete") {
        ("Complete", Health::Ok)
    } else if cond("Failed") {
        ("Failed", Health::Bad)
    } else if active > 0 {
        ("Running", Health::Progressing)
    } else if b(item, "/spec/suspend") == Some(true) {
        ("Suspended", Health::Warn)
    } else {
        ("Pending", Health::Progressing)
    };
    row.status = status.into();
    row.health = Some(health);
    row.ready = Some(format!("{succeeded}/{completions}"));
    put(
        &mut row.extra,
        "completions",
        format!("{succeeded}/{completions}"),
    );
    put(&mut row.extra, "active", active);
    put(&mut row.extra, "failed", failed);
    if let (Some(start), Some(end)) = (
        s(item, "/status/startTime").and_then(|t| DateTime::parse_from_rfc3339(t).ok()),
        s(item, "/status/completionTime").and_then(|t| DateTime::parse_from_rfc3339(t).ok()),
    ) {
        put(
            &mut row.extra,
            "duration_seconds",
            (end - start).num_seconds(),
        );
    }
    row.images = images(item);
}

fn cronjob(row: &mut K8sRow, item: &Value) {
    let suspended = b(item, "/spec/suspend").unwrap_or(false);
    let active = arr(item, "/status/active").len();
    row.status = if suspended {
        "Suspended".into()
    } else if active > 0 {
        "Active".into()
    } else {
        "Scheduled".into()
    };
    row.health = Some(if suspended { Health::Warn } else { Health::Ok });
    put_opt(&mut row.extra, "schedule", s(item, "/spec/schedule"));
    put(&mut row.extra, "suspend", suspended);
    put(&mut row.extra, "active", active);
    put_opt(
        &mut row.extra,
        "last_schedule",
        s(item, "/status/lastScheduleTime"),
    );
    put_opt(
        &mut row.extra,
        "last_successful",
        s(item, "/status/lastSuccessfulTime"),
    );
    row.images = images(item);
}

fn service(row: &mut K8sRow, item: &Value) {
    let ty = s(item, "/spec/type").unwrap_or("ClusterIP").to_string();
    let ports: Vec<String> = arr(item, "/spec/ports")
        .iter()
        .map(|p| {
            let port = i(p, "/port").unwrap_or(0);
            let proto = s(p, "/protocol").unwrap_or("TCP");
            match i(p, "/nodePort") {
                Some(np) => format!("{port}:{np}/{proto}"),
                None => format!("{port}/{proto}"),
            }
        })
        .collect();
    let external: Vec<String> = arr(item, "/status/loadBalancer/ingress")
        .iter()
        .filter_map(|e| s(e, "/ip").or_else(|| s(e, "/hostname")))
        .map(str::to_string)
        .chain(
            arr(item, "/spec/externalIPs")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string),
        )
        .collect();
    row.status = ty.clone();
    row.ip = s(item, "/spec/clusterIP").map(str::to_string);
    row.health = Some(if ty == "LoadBalancer" && external.is_empty() {
        Health::Progressing
    } else {
        Health::Ok
    });
    put(&mut row.extra, "type", ty);
    put(&mut row.extra, "ports", ports.join(","));
    if !external.is_empty() {
        put(&mut row.extra, "external_ip", external.join(","));
    }
    let selector = string_map(item.pointer("/spec/selector"));
    if !selector.is_empty() {
        let sel: Vec<String> = selector.iter().map(|(k, v)| format!("{k}={v}")).collect();
        put(&mut row.extra, "selector", sel.join(","));
    }
}

fn ingress(row: &mut K8sRow, item: &Value) {
    let hosts: Vec<&str> = arr(item, "/spec/rules")
        .iter()
        .filter_map(|r| s(r, "/host"))
        .collect();
    let address: Vec<&str> = arr(item, "/status/loadBalancer/ingress")
        .iter()
        .filter_map(|e| s(e, "/ip").or_else(|| s(e, "/hostname")))
        .collect();
    row.status = if address.is_empty() {
        "Pending".into()
    } else {
        "Ready".into()
    };
    row.health = Some(if address.is_empty() {
        Health::Progressing
    } else {
        Health::Ok
    });
    put_opt(&mut row.extra, "class", s(item, "/spec/ingressClassName"));
    put(
        &mut row.extra,
        "hosts",
        if hosts.is_empty() {
            "*".to_string()
        } else {
            hosts.join(",")
        },
    );
    put(&mut row.extra, "address", address.join(","));
    put(&mut row.extra, "tls", !arr(item, "/spec/tls").is_empty());
}

fn key_names(item: &Value) -> Vec<String> {
    let mut keys: Vec<String> = item
        .pointer("/data")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    if let Some(bd) = item.pointer("/binaryData").and_then(Value::as_object) {
        keys.extend(bd.keys().cloned());
    }
    keys.sort();
    keys
}

fn configmap(row: &mut K8sRow, item: &Value) {
    let keys = key_names(item);
    row.status = match keys.len() {
        1 => "1 key".to_string(),
        n => format!("{n} keys"),
    };
    row.health = Some(Health::Ok);
    put(&mut row.extra, "keys", keys.join(","));
    put(&mut row.extra, "key_count", keys.len());
}

/// Secrets: `type` + key NAMES only — values never leave the daemon.
fn secret(row: &mut K8sRow, item: &Value) {
    let keys = key_names(item);
    row.status = s(item, "/type").unwrap_or("Opaque").to_string();
    row.health = Some(Health::Ok);
    put(&mut row.extra, "type", &row.status);
    put(&mut row.extra, "keys", keys.join(","));
    put(&mut row.extra, "key_count", keys.len());
}

fn pvc(row: &mut K8sRow, item: &Value) {
    let phase = s(item, "/status/phase").unwrap_or("Unknown").to_string();
    row.health = Some(match phase.as_str() {
        "Bound" => Health::Ok,
        "Pending" => Health::Progressing,
        "Lost" => Health::Bad,
        _ => Health::Warn,
    });
    row.status = phase;
    put_opt(
        &mut row.extra,
        "storage_class",
        s(item, "/spec/storageClassName"),
    );
    put_opt(&mut row.extra, "volume", s(item, "/spec/volumeName"));
    put_opt(
        &mut row.extra,
        "capacity",
        s(item, "/status/capacity/storage").or_else(|| s(item, "/spec/resources/requests/storage")),
    );
    let modes: Vec<&str> = arr(item, "/spec/accessModes")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    put(&mut row.extra, "access_modes", modes.join(","));
}

fn hpa(row: &mut K8sRow, item: &Value) {
    let min = i(item, "/spec/minReplicas").unwrap_or(1);
    let max = i(item, "/spec/maxReplicas").unwrap_or(0);
    let current = i(item, "/status/currentReplicas").unwrap_or(0);
    let desired = i(item, "/status/desiredReplicas").unwrap_or(current);
    let reference = format!(
        "{}/{}",
        s(item, "/spec/scaleTargetRef/kind").unwrap_or(""),
        s(item, "/spec/scaleTargetRef/name").unwrap_or("")
    );
    // Targets: "cpu: 45%/80%" pairs (current from status.currentMetrics, target
    // from spec.metrics), autoscaling/v2 shapes; v1 falls back to the CPU fields.
    let mut targets: Vec<String> = Vec::new();
    let currents: Vec<&Value> = arr(item, "/status/currentMetrics").iter().collect();
    for (idx, m) in arr(item, "/spec/metrics").iter().enumerate() {
        let name = s(m, "/resource/name")
            .or_else(|| s(m, "/pods/metric/name"))
            .or_else(|| s(m, "/external/metric/name"))
            .or_else(|| s(m, "/object/metric/name"))
            .unwrap_or("metric");
        let target = i(m, "/resource/target/averageUtilization")
            .map(|t| format!("{t}%"))
            .or_else(|| s(m, "/resource/target/averageValue").map(str::to_string))
            .or_else(|| s(m, "/pods/target/averageValue").map(str::to_string))
            .or_else(|| s(m, "/external/target/averageValue").map(str::to_string))
            .or_else(|| s(m, "/external/target/value").map(str::to_string))
            .or_else(|| s(m, "/object/target/value").map(str::to_string))
            .unwrap_or_else(|| "?".into());
        let cur = currents
            .get(idx)
            .and_then(|c| {
                i(c, "/resource/current/averageUtilization")
                    .map(|t| format!("{t}%"))
                    .or_else(|| s(c, "/resource/current/averageValue").map(str::to_string))
                    .or_else(|| s(c, "/pods/current/averageValue").map(str::to_string))
                    .or_else(|| s(c, "/external/current/averageValue").map(str::to_string))
                    .or_else(|| s(c, "/external/current/value").map(str::to_string))
                    .or_else(|| s(c, "/object/current/value").map(str::to_string))
            })
            .unwrap_or_else(|| "<unknown>".into());
        targets.push(format!("{name}: {cur}/{target}"));
    }
    if targets.is_empty() {
        if let Some(t) = i(item, "/spec/targetCPUUtilizationPercentage") {
            let cur = i(item, "/status/currentCPUUtilizationPercentage")
                .map(|c| format!("{c}%"))
                .unwrap_or_else(|| "<unknown>".into());
            targets.push(format!("cpu: {cur}/{t}%"));
        }
    }
    row.status = format!("{current}/{max}");
    row.ready = Some(format!("{current}/{max}"));
    row.health = Some(if max > 0 && current >= max {
        Health::Warn
    } else if desired != current {
        Health::Progressing
    } else {
        Health::Ok
    });
    put(&mut row.extra, "reference", reference);
    put(&mut row.extra, "min", min);
    put(&mut row.extra, "max", max);
    put(&mut row.extra, "replicas", current);
    put(&mut row.extra, "desired", desired);
    put(&mut row.extra, "targets", targets.join(", "));
}

/// §4.4 Argo Rollouts.
fn rollout(row: &mut K8sRow, item: &Value) {
    let desired = i(item, "/spec/replicas").unwrap_or(1);
    let ready = i(item, "/status/readyReplicas").unwrap_or(0);
    let updated = i(item, "/status/updatedReplicas").unwrap_or(0);
    let available = i(item, "/status/availableReplicas").unwrap_or(0);
    let paused = b(item, "/spec/paused").unwrap_or(false);
    let phase = s(item, "/status/phase").unwrap_or("").to_string();
    let strategy = if item.pointer("/spec/strategy/canary").is_some() {
        "canary"
    } else if item.pointer("/spec/strategy/blueGreen").is_some() {
        "blueGreen"
    } else {
        "unknown"
    };
    let steps = arr(item, "/spec/strategy/canary/steps").len();
    row.ready = Some(format!("{ready}/{desired}"));
    row.status = if desired == 0 {
        "ScaledDown".into()
    } else if phase.is_empty() {
        if paused {
            "Paused".into()
        } else {
            "Unknown".into()
        }
    } else {
        phase.clone()
    };
    row.health = Some(match row.status.as_str() {
        "Healthy" => Health::Ok,
        "Degraded" => Health::Bad,
        "Paused" | "ScaledDown" => Health::Warn,
        "Progressing" => Health::Progressing,
        _ => Health::Warn,
    });
    if let (Some(ref_kind), Some(ref_name)) = (
        s(item, "/spec/workloadRef/kind").filter(|v| !v.is_empty()),
        s(item, "/spec/workloadRef/name").filter(|v| !v.is_empty()),
    ) {
        put(
            &mut row.extra,
            "workload_ref",
            format!("{ref_kind}/{ref_name}"),
        );
    }
    put(&mut row.extra, "strategy", strategy);
    put(&mut row.extra, "phase", phase);
    if strategy == "canary" {
        let idx = i(item, "/status/currentStepIndex").unwrap_or(0);
        put(&mut row.extra, "step", format!("{idx}/{steps}"));
    }
    put_opt(
        &mut row.extra,
        "weight",
        i(item, "/status/canary/weights/canary/weight"),
    );
    put(&mut row.extra, "paused", paused);
    put_opt(&mut row.extra, "message", s(item, "/status/message"));
    put(&mut row.extra, "desired", desired);
    put(&mut row.extra, "updated", updated);
    put(&mut row.extra, "ready", ready);
    put(&mut row.extra, "available", available);
    row.images = images(item);
}

/// §4.5 ArgoCD Applications.
fn application(row: &mut K8sRow, item: &Value) {
    let sync = s(item, "/status/sync/status")
        .unwrap_or("Unknown")
        .to_string();
    let health = s(item, "/status/health/status")
        .unwrap_or("Unknown")
        .to_string();
    let operation = s(item, "/status/operationState/phase").map(str::to_string);
    let revision = s(item, "/status/sync/revision")
        .filter(|r| !r.is_empty())
        .or_else(|| s(item, "/status/sync/revisions/0"))
        .map(|r| r.chars().take(8).collect::<String>())
        .unwrap_or_default();
    row.status = health.clone();
    row.health = Some(
        match (health.as_str(), sync.as_str(), operation.as_deref()) {
            (_, _, Some("Running")) => Health::Progressing,
            ("Healthy", "Synced", _) => Health::Ok,
            ("Degraded", _, _) | ("Missing", _, _) => Health::Bad,
            ("Progressing", _, _) => Health::Progressing,
            _ => Health::Warn,
        },
    );
    put(&mut row.extra, "sync", sync);
    put(&mut row.extra, "health", health);
    put(&mut row.extra, "revision", revision);
    if let Some(src) = item
        .pointer("/spec/source")
        .filter(|v| v.as_object().is_some_and(|obj| !obj.is_empty()))
        .or_else(|| item.pointer("/spec/sources/0"))
    {
        put_opt(&mut row.extra, "repo", s(src, "/repoURL"));
        put_opt(&mut row.extra, "path", s(src, "/path"));
        put_opt(&mut row.extra, "target_revision", s(src, "/targetRevision"));
    }
    put_opt(
        &mut row.extra,
        "dest_ns",
        s(item, "/spec/destination/namespace"),
    );
    put_opt(&mut row.extra, "project", s(item, "/spec/project"));
    put_opt(&mut row.extra, "operation", operation);
}

fn event_count(item: &Value) -> i64 {
    i(item, "/series/count")
        .or_else(|| i(item, "/count"))
        .unwrap_or(1)
}

pub(crate) fn event_last_seen(item: &Value) -> Option<&str> {
    s(item, "/series/lastObservedTime")
        .or_else(|| s(item, "/lastTimestamp"))
        .or_else(|| s(item, "/eventTime"))
        .or_else(|| s(item, "/metadata/creationTimestamp"))
}

fn event(row: &mut K8sRow, item: &Value, now: DateTime<Utc>) {
    let ty = s(item, "/type").unwrap_or("Normal").to_string();
    let last = event_last_seen(item);
    if let Some(t) = last.and_then(|t| DateTime::parse_from_rfc3339(t).ok()) {
        row.age_seconds = (now - t.with_timezone(&Utc)).num_seconds().max(0);
        row.created_at = Some(t.timestamp());
    }
    row.status = ty.clone();
    row.health = Some(if ty == "Warning" {
        Health::Warn
    } else {
        Health::Ok
    });
    put_opt(&mut row.extra, "reason", s(item, "/reason"));
    put_opt(&mut row.extra, "message", s(item, "/message"));
    put(
        &mut row.extra,
        "object",
        format!(
            "{}/{}",
            s(item, "/involvedObject/kind").unwrap_or(""),
            s(item, "/involvedObject/name").unwrap_or("")
        ),
    );
    put(&mut row.extra, "count", event_count(item));
    put_opt(&mut row.extra, "last_seen", last);
    put_opt(
        &mut row.extra,
        "source",
        s(item, "/source/component").or_else(|| s(item, "/reportingComponent")),
    );
}

/// Node row from a `Node` item (usage merged later by [`merge_node_metrics`]).
pub fn node(item: &Value, now: DateTime<Utc>) -> NodeRow {
    let ready = arr(item, "/status/conditions")
        .iter()
        .any(|c| s(c, "/type") == Some("Ready") && s(c, "/status") == Some("True"));
    let mut status = if ready {
        "Ready".to_string()
    } else {
        "NotReady".to_string()
    };
    if b(item, "/spec/unschedulable") == Some(true) {
        status.push_str(",SchedulingDisabled");
    }
    let labels = string_map(item.pointer("/metadata/labels"));
    let mut roles: Vec<String> = labels
        .keys()
        .filter_map(|k| k.strip_prefix("node-role.kubernetes.io/"))
        .filter(|r| !r.is_empty())
        .map(str::to_string)
        .collect();
    if let Some(r) = labels.get("kubernetes.io/role") {
        if !roles.contains(r) {
            roles.push(r.clone());
        }
    }
    roles.sort();
    NodeRow {
        pressure: arr(item, "/status/conditions")
            .iter()
            .filter(|c| s(c, "/status") == Some("True"))
            .filter_map(|c| {
                s(c, "/type")
                    .filter(|v| v.ends_with("Pressure"))
                    .map(str::to_owned)
            })
            .collect(),
        name: s(item, "/metadata/name").unwrap_or("").to_string(),
        status,
        roles: if roles.is_empty() {
            "<none>".into()
        } else {
            roles.join(",")
        },
        version: s(item, "/status/nodeInfo/kubeletVersion")
            .unwrap_or("")
            .to_string(),
        cpu_capacity: s(item, "/status/capacity/cpu")
            .and_then(parse_cpu_millicores)
            .unwrap_or(0),
        mem_capacity: s(item, "/status/capacity/memory")
            .and_then(parse_mem_bytes)
            .unwrap_or(0),
        cpu_usage: None,
        mem_usage: None,
        age_seconds: age_seconds(item, "/metadata/creationTimestamp", now),
        labels,
    }
}

/// Parse a `PodMetricsList` (metrics.k8s.io) into per-pod totals.
pub fn parse_pod_metrics(list: &Value) -> Vec<PodMetrics> {
    arr(list, "/items")
        .iter()
        .map(|m| {
            // Preserve sub-millicore sidecars until the pod total is rounded.
            let mut cpu_total = 0.0_f64;
            let containers: Vec<ContainerMetrics> = arr(m, "/containers")
                .iter()
                .map(|c| {
                    let cpu = s(c, "/usage/cpu")
                        .and_then(cpu_millicores)
                        .filter(|v| v.is_finite() && *v >= 0.0 && *v < i64::MAX as f64)
                        .unwrap_or(0.0);
                    cpu_total += cpu;
                    ContainerMetrics {
                        name: s(c, "/name").unwrap_or("").to_string(),
                        cpu_millicores: cpu.round() as i64,
                        mem_bytes: s(c, "/usage/memory").and_then(parse_mem_bytes).unwrap_or(0),
                    }
                })
                .collect();
            let pod_cpu =
                if cpu_total.is_finite() && cpu_total >= 0.0 && cpu_total < i64::MAX as f64 {
                    cpu_total.round() as i64
                } else {
                    i64::MAX
                };
            PodMetrics {
                name: s(m, "/metadata/name").unwrap_or("").to_string(),
                namespace: s(m, "/metadata/namespace").unwrap_or("").to_string(),
                cpu_millicores: pod_cpu,
                mem_bytes: containers
                    .iter()
                    .fold(0i64, |acc, c| acc.saturating_add(c.mem_bytes)),
                containers,
            }
        })
        .collect()
}

/// Fill `cpu` / `mem` on pod rows from a metrics list (matched by ns + name).
/// O(N + M) hash lookup instead of O(N * M) linear scan.
pub fn merge_pod_metrics(rows: &mut [K8sRow], metrics: &[PodMetrics]) {
    if rows.is_empty() || metrics.is_empty() {
        return;
    }
    let mut by_key: std::collections::HashMap<(&str, &str), (i64, i64)> =
        std::collections::HashMap::with_capacity(metrics.len());
    for m in metrics {
        by_key.insert(
            (m.namespace.as_str(), m.name.as_str()),
            (m.cpu_millicores, m.mem_bytes),
        );
    }
    for row in rows.iter_mut() {
        if let Some(&(cpu, mem)) = by_key.get(&(row.namespace.as_str(), row.name.as_str())) {
            row.cpu = Some(cpu);
            row.mem = Some(mem);
        }
    }
}

/// Fill node usage from a `NodeMetricsList` in O(N + M).
pub fn merge_node_metrics(rows: &mut [NodeRow], list: &Value) {
    let items = arr(list, "/items");
    if rows.is_empty() || items.is_empty() {
        return;
    }
    let mut by_name: std::collections::HashMap<&str, (Option<i64>, Option<i64>)> =
        std::collections::HashMap::with_capacity(items.len());
    for m in items {
        if let Some(name) = s(m, "/metadata/name") {
            by_name.insert(
                name,
                (
                    s(m, "/usage/cpu").and_then(parse_cpu_millicores),
                    s(m, "/usage/memory").and_then(parse_mem_bytes),
                ),
            );
        }
    }
    for row in rows.iter_mut() {
        if let Some(&(cpu, mem)) = by_name.get(row.name.as_str()) {
            row.cpu_usage = cpu;
            row.mem_usage = mem;
        }
    }
}

/// Container table for the pod drawer.
pub fn pod_containers(pod: &Value) -> Vec<ContainerRow> {
    let mut out = Vec::new();
    for (spec_ptr, status_ptr, init) in [
        (
            "/spec/initContainers",
            "/status/initContainerStatuses",
            true,
        ),
        ("/spec/containers", "/status/containerStatuses", false),
    ] {
        let statuses = arr(pod, status_ptr);
        for c in arr(pod, spec_ptr) {
            let name = s(c, "/name").unwrap_or("").to_string();
            let st = statuses
                .iter()
                .find(|st| s(st, "/name") == Some(name.as_str()));
            let state = st
                .and_then(|st| {
                    st.pointer("/state")
                        .and_then(Value::as_object)
                        .and_then(|m| {
                            m.iter().next().map(|(k, v)| match s(v, "/reason") {
                                Some(r) => format!("{k}:{r}"),
                                None => k.clone(),
                            })
                        })
                })
                .unwrap_or_else(|| "unknown".into());
            out.push(ContainerRow {
                image: s(c, "/image").unwrap_or("").to_string(),
                name,
                ready: st.and_then(|st| b(st, "/ready")).unwrap_or(false),
                state,
                restarts: st.and_then(|st| i(st, "/restartCount")).unwrap_or(0),
                init,
            });
        }
    }
    out
}

/// Strip `managedFields` and, for Secrets, blank every data value (§3.2).
pub fn sanitize_manifest(mut manifest: Value) -> Value {
    if let Some(meta) = manifest
        .pointer_mut("/metadata")
        .and_then(Value::as_object_mut)
    {
        meta.remove("managedFields");
    }
    if manifest.get("kind").and_then(Value::as_str) == Some("Secret") {
        for field in ["data", "stringData"] {
            if let Some(data) = manifest.get_mut(field).and_then(Value::as_object_mut) {
                let redacted: Map<String, Value> = data
                    .keys()
                    .map(|k| (k.clone(), Value::String("<redacted>".into())))
                    .collect();
                *data = redacted;
            }
        }
        // `last-applied-configuration` embeds the full secret too.
        if let Some(ann) = manifest
            .pointer_mut("/metadata/annotations")
            .and_then(Value::as_object_mut)
        {
            if ann.contains_key("kubectl.kubernetes.io/last-applied-configuration") {
                ann.insert(
                    "kubectl.kubernetes.io/last-applied-configuration".into(),
                    Value::String("<redacted>".into()),
                );
            }
        }
    }
    manifest
}

/// Events for one object, newest first (by parsed RFC 3339 timestamp when
/// available, preferring `series.lastObservedTime` over the initial `eventTime`).
pub fn parse_events(list: &Value) -> Vec<EventRow> {
    let mut evs: Vec<(i64, String, EventRow)> = arr(list, "/items")
        .iter()
        .map(|e| {
            let last = event_last_seen(e).map(str::to_string);
            let ts = last
                .as_deref()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp_millis())
                .unwrap_or(i64::MIN);
            (
                ts,
                last.clone().unwrap_or_default(),
                EventRow {
                    kind: s(e, "/type").unwrap_or("Normal").to_string(),
                    reason: s(e, "/reason").unwrap_or("").to_string(),
                    message: s(e, "/message").unwrap_or("").to_string(),
                    count: event_count(e),
                    first_seen: s(e, "/firstTimestamp")
                        .or_else(|| s(e, "/eventTime"))
                        .or_else(|| s(e, "/metadata/creationTimestamp"))
                        .map(str::to_owned),
                    last_seen: last,
                },
            )
        })
        .collect();
    evs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    evs.into_iter().map(|(_, _, e)| e).collect()
}

/// Zero-allocation ASCII case-insensitive substring check (`needle` is ASCII
/// lowercase).
#[inline]
fn contains_ascii_icase(haystack: &str, needle_lower: &[u8]) -> bool {
    let hb = haystack.as_bytes();
    let n = needle_lower.len();
    if n == 0 {
        return true;
    }
    if hb.len() < n {
        return false;
    }
    let first = needle_lower[0];
    hb.windows(n).any(|w| {
        w[0].to_ascii_lowercase() == first && w[1..].eq_ignore_ascii_case(&needle_lower[1..])
    })
}

/// Case-insensitive free-text filter over the visible columns with a
/// pre-trimmed, pre-lowercased ASCII `needle`.
pub fn matches_query_lower(row: &K8sRow, needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    let hay = |s: &str| contains_ascii_icase(s, needle);
    hay(&row.name)
        || hay(&row.namespace)
        || hay(&row.status)
        || row.node.as_deref().is_some_and(hay)
        || row.ip.as_deref().is_some_and(hay)
        || row.images.iter().flatten().any(|s| hay(s))
        || row.extra.values().any(|v| hay(v))
        || row.labels.iter().any(|(k, v)| hay(k) || hay(v))
}

/// Case-insensitive free-text filter over the visible columns.
pub fn matches_query(row: &K8sRow, q: &str) -> bool {
    let q = q.trim();
    if q.is_empty() {
        return true;
    }
    let q_lower = q.to_ascii_lowercase();
    matches_query_lower(row, q_lower.as_bytes())
}

// ---------------------------------------------------------------------------
// kubectl-backed operations
// ---------------------------------------------------------------------------

/// Namespace selector flags: empty ⇒ `-A` (all namespaces) for namespaced kinds.
fn ns_flags(kind: Kind, ns: Option<&str>) -> Vec<String> {
    if !kind.namespaced() {
        return vec![];
    }
    match ns.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => vec!["-n".into(), n.to_string()],
        None => vec!["-A".into()],
    }
}

/// The API collection path of a listable `kind` — cluster-wide, or in `ns`
/// (a valid DNS label). `None` for kinds the console lists another way.
pub fn api_collection_path(kind: Kind, ns: Option<&str>) -> Option<String> {
    let (prefix, plural) = match kind {
        Kind::Pods => ("/api/v1", "pods"),
        Kind::Services => ("/api/v1", "services"),
        Kind::Configmaps => ("/api/v1", "configmaps"),
        Kind::Secrets => ("/api/v1", "secrets"),
        Kind::Pvcs => ("/api/v1", "persistentvolumeclaims"),
        Kind::Events => ("/api/v1", "events"),
        Kind::Deployments => ("/apis/apps/v1", "deployments"),
        Kind::Statefulsets => ("/apis/apps/v1", "statefulsets"),
        Kind::Daemonsets => ("/apis/apps/v1", "daemonsets"),
        Kind::Replicasets => ("/apis/apps/v1", "replicasets"),
        Kind::Jobs => ("/apis/batch/v1", "jobs"),
        Kind::Cronjobs => ("/apis/batch/v1", "cronjobs"),
        Kind::Ingresses => ("/apis/networking.k8s.io/v1", "ingresses"),
        Kind::Hpas => ("/apis/autoscaling/v2", "horizontalpodautoscalers"),
        Kind::Rollouts => ("/apis/argoproj.io/v1alpha1", "rollouts"),
        Kind::Applications => ("/apis/argoproj.io/v1alpha1", "applications"),
        Kind::Nodes | Kind::Namespaces => return None,
    };
    match ns.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) if is_dns_name(n) => Some(format!("{prefix}/namespaces/{n}/{plural}")),
        Some(_) => None,
        None => Some(format!("{prefix}/{plural}")),
    }
}

/// `[a-z0-9.-]`, 1–253 chars, no `..`, starting with an alphanumeric — safe
/// to put in an API path AND as a kubectl positional (a leading `-` would be
/// parsed as a flag: `--context=…` / `-A` / `--server=…` re-target the call).
pub(crate) fn is_dns_name(x: &str) -> bool {
    !x.is_empty()
        && x.len() <= 253
        && x.as_bytes()[0].is_ascii_alphanumeric()
        && x.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        && !x.contains("..")
}

/// Default max rows returned by one inventory list call (`GET …/resources`).
/// Larger clusters page via `limit` + `continue` tokens instead of buffering
/// an unbounded all-namespace response in daemon RAM.
pub const DEFAULT_INVENTORY_LIMIT: usize = 2000;
/// Hard ceiling on caller-supplied `?limit=` for `/resources`.
pub const MAX_INVENTORY_LIMIT: usize = 5000;
/// Cap on upstream API-server pages drained during one `/resources` request
/// (protects against needle-in-a-haystack `?q=` scans across huge clusters).
pub const MAX_INVENTORY_PAGES: usize = 10;
/// Overall wall-clock deadline covering every upstream page in one inventory request.
pub const INVENTORY_DEADLINE: Duration = Duration::from_secs(30);
/// Short deadline for optional inline pod-metrics enrichment on pod lists so a
/// slow metrics-server never stalls a healthy pod inventory.
pub const METRICS_INLINE_DEADLINE: Duration = Duration::from_secs(2);
/// Maximum extra wait for in-flight pod metrics after the pod list itself lands.
pub const METRICS_INLINE_GRACE: Duration = Duration::from_millis(1200);
const POD_METRICS_CACHE_TTL: Duration = Duration::from_secs(15);
const POD_METRICS_STALE_TTL: Duration = Duration::from_secs(60);
const POD_METRICS_CACHE_CAP: usize = 64;

/// Bounded page returned by [`list_page`].
#[derive(Debug, Clone)]
pub struct ListPage {
    pub items: Vec<K8sRow>,
    pub has_metrics: bool,
    pub continue_token: Option<String>,
    pub truncated: bool,
}

struct CachedPodMetrics {
    at: Instant,
    pods: std::sync::Arc<Vec<PodMetrics>>,
}

fn pod_metrics_cache() -> &'static Mutex<HashMap<String, CachedPodMetrics>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedPodMetrics>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn pod_metrics_cache_key(k: &Kubectl, ns: Option<&str>) -> String {
    format!("{}\u{1f}{}", k.cluster_key(), ns.map_or("", str::trim))
}

fn get_cached_pod_metrics(key: &str, max_age: Duration) -> Option<Vec<PodMetrics>> {
    let pods = {
        let m = pod_metrics_cache().lock().ok()?;
        let entry = m.get(key)?;
        (entry.at.elapsed() < max_age).then(|| std::sync::Arc::clone(&entry.pods))?
    };
    Some((*pods).clone())
}

fn put_cached_pod_metrics(key: String, pods: Vec<PodMetrics>) {
    let pods = std::sync::Arc::new(pods);
    let Ok(mut m) = pod_metrics_cache().lock() else {
        return;
    };
    if m.len() >= POD_METRICS_CACHE_CAP && !m.contains_key(&key) {
        m.retain(|_, e| e.at.elapsed() < POD_METRICS_STALE_TTL);
        if m.len() >= POD_METRICS_CACHE_CAP {
            if let Some(oldest) = m.iter().min_by_key(|(_, e)| e.at).map(|(k, _)| k.clone()) {
                m.remove(&oldest);
            }
        }
    }
    m.insert(
        key,
        CachedPodMetrics {
            at: Instant::now(),
            pods,
        },
    );
}

/// Store a freshly fetched sample. A sample that *came from* the cache is
/// never written back: that would re-stamp it as fresh and, with the UI
/// polling, keep an old sample alive forever.
fn remember_pod_metrics(key: &str, pods: &[PodMetrics], from_cache: bool) {
    if !from_cache {
        put_cached_pod_metrics(key.to_string(), pods.to_vec());
    }
}

pub(crate) fn clear_pod_metrics_cache() {
    pod_metrics_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// Upstream `limit` for the next page: never more rows than still fit under
/// `row_cap`. The continue token advances past the *whole* fetched page, so
/// over-fetching then truncating would silently drop rows from the listing.
fn next_page_limit(upstream_page: usize, row_cap: usize, have: usize) -> usize {
    upstream_page.min(row_cap.saturating_sub(have)).max(1)
}

/// Page a collection straight off the API server through the console's
/// list gateway (perf R3): `limit`/`continue` chunks, each parsed +
/// normalised on the blocking pool, bounded by `row_cap`, page budget, and an
/// overall [`INVENTORY_DEADLINE`]. Any non-200 / truncated upstream page is an
/// error — the caller then uses kubectl, which maps errors exactly.
async fn list_via_gateway(
    gw: &KubeProxy,
    path: &str,
    kind: Kind,
    label: Option<&str>,
    q: Option<&str>,
    limit: Option<usize>,
    continue_token: Option<&str>,
) -> Result<(Vec<K8sRow>, Option<String>, bool)> {
    use crate::list_gateway::{encode_query, MAX_PAGE_BYTES, PAGE, PAGE_TIMEOUT};
    let deadline = tokio::time::Instant::now() + INVENTORY_DEADLINE;
    let row_cap = limit
        .unwrap_or(DEFAULT_INVENTORY_LIMIT)
        .clamp(1, MAX_INVENTORY_LIMIT);
    let upstream_page = limit.map(|l| l.clamp(1, PAGE)).unwrap_or(PAGE);
    let mut rows: Vec<K8sRow> = Vec::new();
    let mut cont = continue_token.unwrap_or("").trim().to_string();
    let mut pages = 0usize;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            if rows.is_empty() {
                return Err(Error::Upstream(format!(
                    "list gateway timed out after {}s",
                    INVENTORY_DEADLINE.as_secs()
                )));
            }
            return Ok((rows, (!cont.is_empty()).then_some(cont), true));
        }
        let requested = next_page_limit(upstream_page, row_cap, rows.len());
        let mut url = format!("{path}?limit={requested}");
        if let Some(l) = label.map(str::trim).filter(|l| !l.is_empty()) {
            url.push_str("&labelSelector=");
            url.push_str(&encode_query(l));
        }
        if !cont.is_empty() {
            url.push_str("&continue=");
            url.push_str(&encode_query(&cont));
        }
        let r = gw
            .request(
                hyper::Method::GET,
                &url,
                &[("accept".into(), "application/json".into())],
                None,
                remaining.min(PAGE_TIMEOUT),
                MAX_PAGE_BYTES,
            )
            .await?;
        if r.status != 200 || r.truncated {
            return Err(Error::Upstream(format!(
                "list gateway: HTTP {}{}",
                r.status,
                if r.truncated { " (truncated)" } else { "" }
            )));
        }
        let q_lower = q
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let body = r.body;
        let (page, next) = tokio::task::spawn_blocking(move || -> Result<(Vec<K8sRow>, String)> {
            let list: Value = serde_json::from_slice(&body)
                .map_err(|e| Error::Upstream(format!("list gateway: bad JSON: {e}")))?;
            let now = Utc::now();
            let needle = q_lower.as_deref().map(str::as_bytes);
            let page = arr(&list, "/items")
                .iter()
                .map(|item| normalize(kind, item, now))
                .filter(|r| needle.is_none_or(|n| matches_query_lower(r, n)))
                .collect();
            Ok((
                page,
                s(&list, "/metadata/continue").unwrap_or("").to_string(),
            ))
        })
        .await
        .map_err(|e| Error::Internal(format!("k8s list task: {e}")))??;
        pages += 1;
        if rows.len().saturating_add(page.len()) > row_cap {
            return Err(Error::Upstream(
                "Kubernetes server exceeded the requested page size".into(),
            ));
        }
        rows.extend(page);
        if next.is_empty() {
            return Ok((rows, None, false));
        }
        if limit.is_some() || rows.len() >= row_cap || pages >= MAX_INVENTORY_PAGES {
            return Ok((rows, Some(next), true));
        }
        cont = next;
    }
}

/// metrics-server pod metrics through the list gateway, parsed off the
/// runtime, bounded by `timeout`.
async fn pod_metrics_via_gateway(
    gw: &KubeProxy,
    ns: Option<&str>,
    timeout: Duration,
) -> Result<Vec<PodMetrics>> {
    let path = match ns.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) if is_dns_name(n) => format!("/apis/metrics.k8s.io/v1beta1/namespaces/{n}/pods"),
        Some(_) => return Err(Error::Invalid("invalid namespace".into())),
        None => "/apis/metrics.k8s.io/v1beta1/pods".to_string(),
    };
    let r = gw
        .request(
            hyper::Method::GET,
            &path,
            &[],
            None,
            timeout,
            crate::list_gateway::MAX_PAGE_BYTES,
        )
        .await?;
    if r.status != 200 || r.truncated {
        return Err(Error::Upstream(format!(
            "metrics gateway: HTTP {}",
            r.status
        )));
    }
    tokio::task::spawn_blocking(move || {
        serde_json::from_slice::<Value>(&r.body)
            .map(|v| parse_pod_metrics(&v))
            .map_err(|e| Error::Upstream(format!("metrics gateway: bad JSON: {e}")))
    })
    .await
    .map_err(|e| Error::Internal(format!("k8s metrics task: {e}")))?
}

/// Single-object API path for `kind`/`ns`/`name` (for GET through the console's
/// read-only list gateway).
fn api_object_path(kind: Kind, ns: Option<&str>, name: &str) -> Option<String> {
    if !is_dns_name(name) {
        return None;
    }
    let base = match kind {
        Kind::Nodes => "/api/v1/nodes".to_string(),
        Kind::Namespaces => "/api/v1/namespaces".to_string(),
        _ => api_collection_path(kind, ns)?,
    };
    Some(format!("{base}/{name}"))
}

/// Fetch raw JSON from the list gateway and parse it off the async runtime.
async fn gateway_json(gw: &KubeProxy, path: &str) -> Result<Value> {
    let r = gw
        .request(
            hyper::Method::GET,
            path,
            &[("accept".into(), "application/json".into())],
            None,
            crate::list_gateway::PAGE_TIMEOUT,
            crate::list_gateway::MAX_PAGE_BYTES,
        )
        .await?;
    if r.status != 200 || r.truncated {
        return Err(Error::Upstream(format!(
            "list gateway: HTTP {}{}",
            r.status,
            if r.truncated { " (truncated)" } else { "" }
        )));
    }
    tokio::task::spawn_blocking(move || {
        serde_json::from_slice::<Value>(&r.body)
            .map_err(|e| Error::Upstream(format!("list gateway: bad JSON: {e}")))
    })
    .await
    .map_err(|e| Error::Internal(format!("k8s gateway parse task: {e}")))?
}

/// `GET /k8s/clusters/{id}/resources` — bounded list + normalise + filter (+ metrics).
/// With the console's list gateway (`gw`) the list is paged off the API
/// server directly under [`INVENTORY_DEADLINE`]; without it, or when it fails,
/// `kubectl get -o json`. For Pods with `metrics_server`, metrics come from a
/// short-lived cache or a shorter-deadline concurrent read so a slow metrics
/// server never holds a healthy pod list.
#[allow(clippy::too_many_arguments)]
pub async fn list_page(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    kind: Kind,
    ns: Option<&str>,
    label: Option<&str>,
    q: Option<&str>,
    metrics_server: bool,
    limit: Option<usize>,
    continue_token: Option<&str>,
) -> Result<ListPage> {
    let list_fut = async {
        if let (Some(gw), Some(path)) = (gw, api_collection_path(kind, ns)) {
            match list_via_gateway(gw, &path, kind, label, q, limit, continue_token).await {
                Ok(page) => return Ok::<_, otto_core::Error>(page),
                Err(e) if continue_token.is_some_and(|token| !token.trim().is_empty()) => {
                    return Err(e)
                }
                Err(e) => tracing::debug!("k8s list gateway failed, using kubectl: {e}"),
            }
        }
        let (rows, truncated) = list_via_kubectl(k, kind, ns, label, q, limit).await?;
        Ok((rows, None, truncated))
    };

    let want_metrics = kind == Kind::Pods && metrics_server;
    let mkey = want_metrics.then(|| pod_metrics_cache_key(k, ns));
    let cached_fresh = mkey
        .as_deref()
        .and_then(|key| get_cached_pod_metrics(key, POD_METRICS_CACHE_TTL));
    let has_cached_fresh = cached_fresh.is_some();

    let metrics_fut = async {
        if !want_metrics || has_cached_fresh {
            return None;
        }
        let m_deadline = tokio::time::Instant::now() + METRICS_INLINE_DEADLINE;
        // Best-effort under one tight budget: never chain a slow gateway
        // timeout into a second slow kubectl call.
        let res = match gw {
            Some(gw) => match pod_metrics_via_gateway(gw, ns, METRICS_INLINE_DEADLINE).await {
                Ok(m) => Ok(m),
                Err(_) => {
                    let rem = m_deadline.saturating_duration_since(tokio::time::Instant::now());
                    if rem < Duration::from_millis(250) {
                        Err(Error::Upstream("metrics deadline reached".into()))
                    } else {
                        pod_metrics_timeout(k, ns, rem).await
                    }
                }
            },
            None => pod_metrics_timeout(k, ns, METRICS_INLINE_DEADLINE).await,
        };
        res.ok()
    };

    let (rows_res, mut metrics_opt) = if !want_metrics || has_cached_fresh {
        (list_fut.await, cached_fresh)
    } else {
        tokio::pin!(list_fut);
        tokio::pin!(metrics_fut);
        let mut early_metrics: Option<Option<Vec<PodMetrics>>> = None;
        let rows_res = loop {
            tokio::select! {
                r = &mut list_fut => break r,
                m = &mut metrics_fut, if early_metrics.is_none() => {
                    early_metrics = Some(m);
                }
            }
        };
        let metrics_opt = match early_metrics {
            Some(m) => m,
            None => {
                // Give already-in-flight metrics a short grace window after
                // the pod list completes, then return the pod list promptly.
                tokio::time::timeout(METRICS_INLINE_GRACE, metrics_fut)
                    .await
                    .ok()
                    .flatten()
            }
        };
        (rows_res, metrics_opt)
    };

    if let (Some(key), Some(m)) = (mkey.as_ref(), metrics_opt.as_ref()) {
        remember_pod_metrics(key, m, has_cached_fresh);
    } else if metrics_opt.is_none() {
        // If metrics timed out / hiccuped, reuse a recent sample if available.
        metrics_opt = mkey
            .as_deref()
            .and_then(|key| get_cached_pod_metrics(key, POD_METRICS_STALE_TTL));
    }

    let (mut rows, continue_token, truncated) = rows_res?;
    let mut has_metrics = false;
    if !rows.is_empty() {
        if let Some(m) = metrics_opt {
            merge_pod_metrics(&mut rows, &m);
            has_metrics = true;
        }
    }
    Ok(ListPage {
        items: rows,
        has_metrics,
        continue_token,
        truncated,
    })
}

pub(crate) fn is_scaled_down_deployment(row: &K8sRow) -> bool {
    row.extra.get("desired").map(String::as_str) == Some("0") || row.status == "ScaledDown"
}

/// Enrich Deployment rows whose `spec.replicas` is 0 because an Argo Rollout
/// owns them via `spec.workloadRef` (`Deployment/<name>`). Standalone
/// Deployments — and clusters without Argo Rollouts — are left untouched.
pub fn enrich_deployments_with_rollouts(deployments: &mut [K8sRow], rollouts: &[K8sRow]) {
    if deployments.is_empty() || rollouts.is_empty() {
        return;
    }
    let mut by_target: HashMap<(&str, &str), &K8sRow> = HashMap::with_capacity(rollouts.len());
    for r in rollouts {
        if let Some(wref) = r.extra.get("workload_ref") {
            if let Some((k, name)) = wref.split_once('/') {
                if k.eq_ignore_ascii_case("Deployment") && !name.is_empty() {
                    by_target.insert((r.namespace.as_str(), name), r);
                }
            }
        }
    }
    if by_target.is_empty() {
        return;
    }
    for d in deployments
        .iter_mut()
        .filter(|d| is_scaled_down_deployment(d))
    {
        let Some(ro) = by_target.get(&(d.namespace.as_str(), d.name.as_str())) else {
            continue;
        };
        d.extra
            .insert("managed_by_rollout".to_string(), ro.name.clone());
        if !d.extra.contains_key("selector") {
            if let Some(sel) = ro.extra.get("selector") {
                d.extra.insert("selector".to_string(), sel.clone());
            }
        }
        d.ready = ro.ready.clone();
        d.status = format!("Rollout ({})", ro.status);
        d.health = ro.health;
        for key in ["desired", "updated", "ready", "available"] {
            if let Some(v) = ro.extra.get(key) {
                d.extra.insert(key.to_string(), v.clone());
            }
        }
    }
}

/// Compatibility wrapper returning `(items, has_metrics)` for callers that
/// don't inspect pagination metadata.
pub async fn list(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    kind: Kind,
    ns: Option<&str>,
    label: Option<&str>,
    q: Option<&str>,
    metrics_server: bool,
) -> Result<(Vec<K8sRow>, bool)> {
    let page = list_page(k, gw, kind, ns, label, q, metrics_server, None, None).await?;
    Ok((page.items, page.has_metrics))
}

async fn list_via_kubectl(
    k: &Kubectl,
    kind: Kind,
    ns: Option<&str>,
    label: Option<&str>,
    q: Option<&str>,
    limit: Option<usize>,
) -> Result<(Vec<K8sRow>, bool)> {
    let row_cap = limit
        .unwrap_or(DEFAULT_INVENTORY_LIMIT)
        .clamp(1, MAX_INVENTORY_LIMIT);
    let mut args: Vec<String> = vec![
        "get".into(),
        kind.kubectl_resource().into(),
        "-o".into(),
        "json".into(),
    ];
    args.extend(ns_flags(kind, ns));
    if let Some(l) = label.map(str::trim).filter(|l| !l.is_empty()) {
        args.push("-l".into());
        args.push(l.to_string());
    }
    // Parse + normalize off the async runtime: 5k pods is ~42 MB of JSON and
    // ~120 ms into a `Value` (every 10 s with auto-refresh on).
    let out = k.run_timeout(args, INVENTORY_DEADLINE).await?;
    let q_lower = q
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    tokio::task::spawn_blocking(move || -> Result<(Vec<K8sRow>, bool)> {
        let list = crate::cli::parse_json(&out.stdout)?;
        let now = Utc::now();
        let needle = q_lower.as_deref().map(str::as_bytes);
        let mut rows: Vec<K8sRow> = arr(&list, "/items")
            .iter()
            .map(|item| normalize(kind, item, now))
            .filter(|r| needle.is_none_or(|n| matches_query_lower(r, n)))
            .collect();
        let truncated = rows.len() > row_cap;
        if truncated {
            rows.truncate(row_cap);
        }
        Ok((rows, truncated))
    })
    .await
    .map_err(|e| Error::Internal(format!("k8s list task: {e}")))?
}

/// Raw metrics-server pod list for `ns` (or all). The JSON (an all-namespace
/// list is MBs on a big cluster) is parsed on the blocking pool, not a
/// runtime worker (perf R3).
pub async fn pod_metrics(k: &Kubectl, ns: Option<&str>) -> Result<Vec<PodMetrics>> {
    pod_metrics_via(k, None, ns).await
}

/// [`pod_metrics`] routed through the console's `list_gateway` when available
/// (falling back to `kubectl` so error classification stays identical).
pub async fn pod_metrics_via(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    ns: Option<&str>,
) -> Result<Vec<PodMetrics>> {
    if let Some(gw) = gw {
        if let Ok(m) = pod_metrics_via_gateway(gw, ns, crate::cli::DEFAULT_TIMEOUT).await {
            return Ok(m);
        }
    }
    pod_metrics_timeout(k, ns, crate::cli::DEFAULT_TIMEOUT).await
}

async fn pod_metrics_timeout(
    k: &Kubectl,
    ns: Option<&str>,
    timeout: Duration,
) -> Result<Vec<PodMetrics>> {
    let path = match ns.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("/apis/metrics.k8s.io/v1beta1/namespaces/{n}/pods"),
        None => "/apis/metrics.k8s.io/v1beta1/pods".to_string(),
    };
    let raw_path = k.raw_path(&path);
    let out = k
        .run_timeout(["get", "--raw", raw_path.as_str()], timeout)
        .await?;
    tokio::task::spawn_blocking(move || {
        crate::cli::parse_json(&out.stdout).map(|v| parse_pod_metrics(&v))
    })
    .await
    .map_err(|e| Error::Internal(format!("k8s metrics task: {e}")))?
}

/// Detailed response for `GET /k8s/clusters/{id}/metrics`, distinguishing an
/// absent metrics-server (`"unsupported"`) from transient upstream failures
/// (`"unavailable"` + `error`).
#[derive(Debug, Clone, Serialize)]
pub struct MetricsResult {
    pub pods: Vec<PodMetrics>,
    pub available: bool,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_metrics_unsupported(err: &Error) -> bool {
    match err {
        Error::NotFound(m) => {
            let l = m.to_ascii_lowercase();
            l.contains("could not find the requested resource")
                || l.contains("metrics.k8s.io")
                || !l.contains("podmetrics")
        }
        Error::Invalid(m) => {
            let l = m.to_ascii_lowercase();
            l.contains("the server could not find the requested resource")
                || l.contains("no matches for kind")
                || l.contains("could not find the requested resource")
        }
        _ => false,
    }
}

/// ONE pod's metrics (`…/namespaces/{ns}/pods/{pod}`) — the drawer's Metrics
/// tab, instead of the whole namespace every 10 s (perf R5). `Ok(None)` when
/// metrics-server has no sample for it yet.
pub async fn one_pod_metrics(k: &Kubectl, ns: &str, pod: &str) -> Result<Option<PodMetrics>> {
    one_pod_metrics_via(k, None, ns, pod).await
}

/// [`one_pod_metrics`] routed through the console's `list_gateway` when available.
pub async fn one_pod_metrics_via(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    ns: &str,
    pod: &str,
) -> Result<Option<PodMetrics>> {
    if !is_dns_name(ns) || !is_dns_name(pod) {
        return Err(Error::Invalid("invalid namespace or pod name".into()));
    }
    let rel = format!("/apis/metrics.k8s.io/v1beta1/namespaces/{ns}/pods/{pod}");
    if let Some(gw) = gw {
        if let Ok(r) = gw
            .request(
                hyper::Method::GET,
                &rel,
                &[("accept".into(), "application/json".into())],
                None,
                crate::cli::DEFAULT_TIMEOUT,
                crate::list_gateway::MAX_PAGE_BYTES,
            )
            .await
        {
            if r.status == 200 && !r.truncated {
                if let Ok(v) = serde_json::from_slice::<Value>(&r.body) {
                    return Ok(parse_pod_metrics(&serde_json::json!({ "items": [v] }))
                        .into_iter()
                        .next());
                }
            } else if r.status == 404
                && String::from_utf8_lossy(&r.body)
                    .to_ascii_lowercase()
                    .contains("podmetrics")
            {
                return Ok(None);
            }
        }
    }
    let path = k.raw_path(&rel);
    match k.json(["get", "--raw", path.as_str()]).await {
        Ok(v) => Ok(parse_pod_metrics(&serde_json::json!({ "items": [v] }))
            .into_iter()
            .next()),
        // The pod has no sample yet (metrics-server itself answered).
        Err(Error::NotFound(m)) if m.contains("podmetrics") => Ok(None),
        Err(e) => Err(e),
    }
}

/// `GET /k8s/clusters/{id}/metrics` — pods + structured status distinguishing
/// unsupported (not installed) from transient unavailability.
pub async fn metrics_detailed(
    k: &Kubectl,
    ns: Option<&str>,
    pod: Option<&str>,
) -> Result<MetricsResult> {
    metrics_detailed_via(k, None, ns, pod).await
}

/// [`metrics_detailed`] routed through the console's `list_gateway` when available.
pub async fn metrics_detailed_via(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    ns: Option<&str>,
    pod: Option<&str>,
) -> Result<MetricsResult> {
    let ns_s = ns.map(str::trim).filter(|n| !n.is_empty());
    let pod_s = pod.map(str::trim).filter(|p| !p.is_empty());
    let res = match (ns_s, pod_s) {
        (Some(n), Some(p)) => one_pod_metrics_via(k, gw, n, p)
            .await
            .map(|m| m.into_iter().collect()),
        (None, Some(_)) => return Err(Error::Invalid("pod needs ns".into())),
        _ => pod_metrics_via(k, gw, ns).await,
    };
    match res {
        Ok(pods) => Ok(MetricsResult {
            pods,
            available: true,
            status: "ok",
            error: None,
        }),
        Err(Error::Forbidden(m)) => Err(Error::Forbidden(m)),
        Err(e) if is_metrics_unsupported(&e) => {
            tracing::debug!("metrics-server unsupported: {e}");
            Ok(MetricsResult {
                pods: vec![],
                available: false,
                status: "unsupported",
                error: None,
            })
        }
        Err(Error::Invalid(m)) if m == "invalid namespace or pod name" || m == "pod needs ns" => {
            Err(Error::Invalid(m))
        }
        Err(e) => {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(error = %e, "k8s metrics internal error");
            } else {
                tracing::debug!("metrics transiently unavailable: {e}");
            }
            Ok(MetricsResult {
                pods: vec![],
                available: false,
                status: "unavailable",
                error: Some(e.public_message()),
            })
        }
    }
}

/// `GET /k8s/clusters/{id}/metrics` — compatibility wrapper returning
/// `(pods, available)`.
pub async fn metrics(
    k: &Kubectl,
    ns: Option<&str>,
    pod: Option<&str>,
) -> Result<(Vec<PodMetrics>, bool)> {
    let r = metrics_detailed(k, ns, pod).await?;
    Ok((r.pods, r.available))
}

/// `GET /k8s/clusters/{id}/nodes` — `get nodes` merged with node metrics,
/// routed concurrently through the console's `list_gateway` when available.
pub async fn nodes(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    metrics_server: bool,
) -> Result<Vec<NodeRow>> {
    let nodes_fut = async {
        if let Some(gw) = gw {
            if let Ok(v) = gateway_json(gw, "/api/v1/nodes").await {
                return Ok(v);
            }
        }
        k.json(["get", "nodes", "-o", "json"]).await
    };
    let metrics_fut = async {
        if !metrics_server {
            return None;
        }
        if let Some(gw) = gw {
            if let Ok(v) = gateway_json(gw, "/apis/metrics.k8s.io/v1beta1/nodes").await {
                return Some(v);
            }
        }
        let node_metrics_path = k.raw_path("/apis/metrics.k8s.io/v1beta1/nodes");
        k.json(["get", "--raw", node_metrics_path.as_str()])
            .await
            .ok()
    };
    let (list_res, metrics_opt) = tokio::join!(nodes_fut, metrics_fut);
    let list = list_res?;
    let now = Utc::now();
    let mut rows: Vec<NodeRow> = arr(&list, "/items").iter().map(|n| node(n, now)).collect();
    if let Some(m) = metrics_opt {
        merge_node_metrics(&mut rows, &m);
    }
    Ok(rows)
}

/// `GET /k8s/clusters/{id}/namespaces`.
pub async fn namespaces(k: &Kubectl) -> Result<Vec<NamespaceRow>> {
    namespaces_via(k, None).await
}

/// [`namespaces`] routed through the console's `list_gateway` when available.
pub async fn namespaces_via(k: &Kubectl, gw: Option<&KubeProxy>) -> Result<Vec<NamespaceRow>> {
    let list = if let Some(gw) = gw {
        match gateway_json(gw, "/api/v1/namespaces").await {
            Ok(v) => v,
            Err(_) => k.json(["get", "namespaces", "-o", "json"]).await?,
        }
    } else {
        k.json(["get", "namespaces", "-o", "json"]).await?
    };
    let now = Utc::now();
    Ok(arr(&list, "/items")
        .iter()
        .map(|n| NamespaceRow {
            name: s(n, "/metadata/name").unwrap_or("").to_string(),
            status: s(n, "/status/phase").unwrap_or("").to_string(),
            age_seconds: age_seconds(n, "/metadata/creationTimestamp", now),
        })
        .collect())
}

/// Reject an object / container name that is not a DNS-1123 name. Every
/// user-supplied name reaches kubectl as a positional; one shaped like a flag
/// (`--context=other`, `-A`, `--server=https://evil`) would bypass the
/// cluster/namespace grant or ship the kubeconfig credentials elsewhere.
pub fn validate_name(what: &str, name: &str) -> Result<()> {
    if is_dns_name(name) {
        Ok(())
    } else {
        Err(Error::Invalid(format!("invalid Kubernetes {what} name")))
    }
}

/// `-n <ns>` as one `--namespace=<ns>` token (validated), for namespaced kinds.
fn ns_flag(kind: Kind, ns: Option<&str>) -> Result<Vec<String>> {
    if !kind.namespaced() {
        return Ok(vec![]);
    }
    match ns.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => {
            validate_name("namespace", n)?;
            Ok(vec![format!("--namespace={n}")])
        }
        None => Ok(vec![]),
    }
}

/// `get <kind> -o json [--namespace=ns] -- <name>` — flags first, then `--`
/// so the name can never be read as a flag (belt to `validate_name`'s braces).
fn get_one_args(kind: Kind, ns: Option<&str>, name: &str) -> Result<Vec<String>> {
    validate_name("object", name)?;
    let mut args: Vec<String> = vec![
        "get".into(),
        kind.kubectl_resource().into(),
        "-o".into(),
        "json".into(),
    ];
    args.extend(ns_flag(kind, ns)?);
    args.push("--".into());
    args.push(name.into());
    Ok(args)
}

/// Fetch one object's JSON.
pub async fn get_one(k: &Kubectl, kind: Kind, ns: Option<&str>, name: &str) -> Result<Value> {
    get_one_via(k, None, kind, ns, name).await
}

/// [`get_one`] routed through the console's `list_gateway` when available.
pub async fn get_one_via(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    kind: Kind,
    ns: Option<&str>,
    name: &str,
) -> Result<Value> {
    validate_name("object", name)?;
    if let (Some(gw), Some(path)) = (gw, api_object_path(kind, ns, name)) {
        if let Ok(v) = gateway_json(gw, &path).await {
            return Ok(v);
        }
    }
    k.json(get_one_args(kind, ns, name)?).await
}

/// `GET /k8s/clusters/{id}/pods/{ns}/{name}/containers`.
pub async fn containers(k: &Kubectl, ns: &str, name: &str) -> Result<Vec<ContainerRow>> {
    containers_via(k, None, ns, name).await
}

/// [`containers`] routed through the console's `list_gateway` when available.
pub async fn containers_via(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    ns: &str,
    name: &str,
) -> Result<Vec<ContainerRow>> {
    let pod = get_one_via(k, gw, Kind::Pods, Some(ns), name).await?;
    Ok(pod_containers(&pod))
}

/// `describe <kind> [--namespace=ns] -- <name>` (name validated by `get_one`).
fn describe_args(kind: Kind, ns_args: &[String], name: &str) -> Vec<String> {
    let mut a: Vec<String> = vec!["describe".into(), kind.kubectl_resource().into()];
    a.extend(ns_args.iter().cloned());
    a.push("--".into());
    a.push(name.into());
    a
}

/// Estimate disruption exposure from the template, without disclosing
/// unrelated budgets, selectors or their labels. A v1 empty selector covers
/// every pod in the namespace, a null selector covers none.
pub(crate) fn budgets_for(manifest: &Value, list: &Value) -> Option<Vec<Value>> {
    let labels = manifest.pointer("/spec/template/metadata/labels")?;
    let labels = string_map(Some(labels));
    let ns = s(manifest, "/metadata/namespace")?;
    let mut result = Vec::new();
    for pdb in list.get("items")?.as_array()? {
        if s(pdb, "/metadata/namespace") != Some(ns) {
            continue;
        }
        let Some(selector) = pdb.pointer("/spec/selector").and_then(Value::as_object) else {
            continue;
        };
        if selector.is_empty() {
            if s(pdb, "/apiVersion") != Some("policy/v1") {
                continue;
            }
        } else if !WorkloadSelector::from_item(pdb)?.matches_labels(&labels) {
            continue;
        }
        let current = i(pdb, "/status/observedGeneration")
            .is_some_and(|g| Some(g) == i(pdb, "/metadata/generation"));
        result.push(json!({
            "name": s(pdb, "/metadata/name"),
            "allowed": if current { i(pdb, "/status/disruptionsAllowed") } else { None },
            "required": if current { i(pdb, "/status/desiredHealthy") } else { None },
        }));
    }
    Some(result)
}

/// Which sections of `GET /k8s/clusters/{id}/resource` to fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetailSections {
    pub manifest: bool,
    pub describe: bool,
    pub events: bool,
}

impl DetailSections {
    pub const fn all() -> Self {
        Self {
            manifest: true,
            describe: true,
            events: true,
        }
    }

    pub fn parse(raw: Option<&str>) -> Result<Self> {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(Self::all());
        };
        let mut s = Self {
            manifest: false,
            describe: false,
            events: false,
        };
        for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match part {
                "manifest" => s.manifest = true,
                "describe" => s.describe = true,
                "events" => s.events = true,
                other => {
                    return Err(Error::Invalid(format!(
                        "unknown resource detail section '{other}'"
                    )));
                }
            }
        }
        if !s.manifest && !s.describe && !s.events {
            return Ok(Self::all());
        }
        Ok(s)
    }

    fn as_names(self) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(3);
        if self.manifest {
            out.push("manifest");
        }
        if self.describe {
            out.push("describe");
        }
        if self.events {
            out.push("events");
        }
        out
    }
}

async fn fetch_events_for(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    kind: Kind,
    ns: Option<&str>,
    ns_args: &[String],
    name: &str,
    uid: Option<&str>,
) -> Result<Vec<EventRow>> {
    let selector = events_selector(kind, name, uid)?;
    if let Some(gw) = gw {
        if let Some(base) =
            api_collection_path(Kind::Events, if kind.namespaced() { ns } else { None })
        {
            let path = format!(
                "{base}?fieldSelector={}",
                crate::list_gateway::encode_query(&selector)
            );
            if let Ok(v) = gateway_json(gw, &path).await {
                return Ok(parse_events(&v));
            }
        }
    }
    let mut events_args: Vec<String> =
        vec!["get".into(), "events".into(), "-o".into(), "json".into()];
    events_args.extend(ns_args.iter().cloned());
    events_args.push("--field-selector".into());
    events_args.push(selector);
    k.json(events_args).await.map(|v| parse_events(&v))
}

/// The events field selector. The UID must come from the *authorized*
/// manifest (never a caller hint). Without one, namespaced kinds fall back to
/// the namespace-scoped name selector; a cluster-scoped kind has no namespace
/// to confine a name match to (the query is cluster-wide), so it is refused.
fn events_selector(kind: Kind, name: &str, uid: Option<&str>) -> Result<String> {
    match uid {
        Some(u) if valid_uid(u) => Ok(format!("involvedObject.uid={u}")),
        _ if kind.namespaced() => Ok(format!("involvedObject.name={name}")),
        _ => Err(Error::Invalid(
            "object uid unavailable; cluster-scoped events need the manifest uid".into(),
        )),
    }
}

/// The UID to query events by: the authorized manifest's own `metadata.uid`.
/// A caller-supplied hint is only validated (shape) — it is never trusted, so
/// it cannot widen the event query to another object.
fn event_uid(manifest: Option<&Value>) -> Option<String> {
    manifest.and_then(|m| s(m, "/metadata/uid").map(str::to_string))
}

fn valid_uid(u: &str) -> bool {
    !u.is_empty()
        && u.len() <= 128
        && u.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// `GET /k8s/clusters/{id}/resource` — sanitized manifest + describe + events.
pub async fn detail(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    kind: Kind,
    ns: Option<&str>,
    name: &str,
) -> Result<Value> {
    detail_sections(k, gw, kind, ns, name, DetailSections::all(), None).await
}

/// `GET /k8s/clusters/{id}/resource` with selective section loading:
/// - `sections=manifest` fetches only the object (fast Overview/Manifest open);
/// - `sections=describe` runs only `kubectl describe`;
/// - `sections=events` derives the UID from the authorized object manifest
///   and reports event fetch failures in `events_error`.
///
/// When all sections are requested, events start as soon as manifest arrives
/// without waiting for `kubectl describe` to finish.
pub async fn detail_sections(
    k: &Kubectl,
    gw: Option<&KubeProxy>,
    kind: Kind,
    ns: Option<&str>,
    name: &str,
    sections: DetailSections,
    uid_hint: Option<&str>,
) -> Result<Value> {
    validate_name("object", name)?;
    let ns_args = ns_flag(kind, ns)?;
    let uid_hint = uid_hint.map(str::trim).filter(|u| !u.is_empty());
    if let Some(u) = uid_hint {
        if !valid_uid(u) {
            return Err(Error::Invalid("invalid object uid".into()));
        }
    }

    // Events always derive their UID from the authorized manifest, so the
    // manifest is fetched whenever events are requested; `uid_hint` is never
    // trusted for the query.
    let need_manifest = sections.manifest || sections.events;
    let manifest_and_events_fut = async {
        let manifest = if need_manifest {
            let m = if let (Some(gw), Some(path)) = (gw, api_object_path(kind, ns, name)) {
                match gateway_json(gw, &path).await {
                    Ok(v) => v,
                    Err(_) => get_one(k, kind, ns, name).await?,
                }
            } else {
                get_one(k, kind, ns, name).await?
            };
            Some(m)
        } else {
            None
        };
        let events_res = if sections.events {
            let uid = event_uid(manifest.as_ref());
            Some(fetch_events_for(k, gw, kind, ns, &ns_args, name, uid.as_deref()).await)
        } else {
            None
        };
        Ok::<_, Error>((manifest, events_res))
    };

    let describe_fut = async {
        if !sections.describe {
            return None;
        }
        let d_args = describe_args(kind, &ns_args, name);
        Some(k.run(d_args).await)
    };

    let (me_res, describe_opt) = tokio::join!(manifest_and_events_fut, describe_fut);
    let (manifest_opt, events_opt) = me_res?;

    let mut out = Map::new();
    out.insert(
        "manifest".into(),
        match manifest_opt.filter(|_| sections.manifest) {
            Some(m) => sanitize_manifest(m),
            None => Value::Null,
        },
    );
    match describe_opt {
        Some(Ok(o)) => {
            out.insert(
                "describe".into(),
                Value::String(sanitize_describe(kind, &o.stdout)),
            );
        }
        Some(Err(e)) => {
            let msg = e.to_string();
            out.insert(
                "describe".into(),
                Value::String(format!("(describe failed: {msg})")),
            );
            out.insert("describe_error".into(), Value::String(msg));
        }
        None => {
            out.insert("describe".into(), Value::String(String::new()));
        }
    }
    match events_opt {
        Some(Ok(events)) => {
            out.insert("events".into(), json!(events));
        }
        Some(Err(e)) => {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(error = %e, "k8s resource events internal error");
            }
            out.insert("events".into(), json!([]));
            out.insert("events_error".into(), Value::String(e.public_message()));
        }
        None => {
            out.insert("events".into(), json!([]));
        }
    }
    out.insert("sections".into(), json!(sections.as_names()));
    Ok(Value::Object(out))
}

/// `kubectl describe secret` only prints sizes, but keep the invariant explicit:
/// any `Data` section of a Secret is dropped.
fn sanitize_describe(kind: Kind, text: &str) -> String {
    if kind != Kind::Secrets {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut in_data = false;
    for line in text.lines() {
        if line.starts_with("Data") {
            in_data = true;
            out.push_str("Data\n====\n<redacted>\n");
            continue;
        }
        if in_data
            && !line.starts_with(' ')
            && !line.starts_with('=')
            && !line.trim().is_empty()
            && line.contains(':')
            && !line.contains("bytes")
        {
            in_data = false;
        }
        if !in_data {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-09-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn disruption_checks_match_namespace_template_and_generation() {
        let workload = json!({"metadata":{"namespace":"red"},"spec":{"template":{"metadata":{"labels":{"app":"api"}}}}});
        let mut pdb = json!({"apiVersion":"policy/v1","metadata":{"name":"guard","namespace":"red","generation":1},
            "spec":{"selector":{"matchLabels":{"app":"api"}}},"status":{"observedGeneration":1,"desiredHealthy":1,"disruptionsAllowed":0}});
        let check = |p: &Value| budgets_for(&workload, &json!({"items":[p]})).unwrap();
        assert_eq!(check(&pdb)[0]["allowed"], 0);
        pdb["metadata"]["namespace"] = json!("blue");
        assert!(check(&pdb).is_empty());
        pdb["metadata"]["namespace"] = json!("red");
        pdb["spec"]["selector"]["matchLabels"]["app"] = json!("other");
        assert!(check(&pdb).is_empty());
        pdb["spec"]["selector"] = json!({});
        pdb["metadata"]["generation"] = json!(2);
        assert!(check(&pdb)[0]["allowed"].is_null());
    }

    #[test]
    fn events_uid_comes_from_manifest_never_hint() {
        let manifest = json!({"metadata": {"uid": "uid-own", "name": "n"}});
        assert_eq!(event_uid(Some(&manifest)).as_deref(), Some("uid-own"));
        assert_eq!(event_uid(None), None);
        assert_eq!(event_uid(Some(&json!({"metadata": {}}))), None);
        assert_eq!(
            events_selector(Kind::Pods, "p", Some("uid-own")).unwrap(),
            "involvedObject.uid=uid-own"
        );
        // Namespaced + no uid: namespace-scoped name fallback.
        assert_eq!(
            events_selector(Kind::Pods, "p", None).unwrap(),
            "involvedObject.name=p"
        );
        // Cluster-scoped + no uid would be a cluster-wide name match: refused.
        assert!(events_selector(Kind::Nodes, "n", None).is_err());
        assert!(events_selector(Kind::Nodes, "n", Some("bad uid;")).is_err());
    }

    #[test]
    fn page_limit_never_overfetches_past_row_cap() {
        // 2000 cap, 500/page: the 5th page asks for 0 more -> clamped to 1,
        // and mid-way pages shrink to exactly what still fits.
        assert_eq!(next_page_limit(500, 2000, 0), 500);
        assert_eq!(next_page_limit(500, 2000, 1800), 200);
        assert_eq!(next_page_limit(500, 2000, 1999), 1);
        assert_eq!(next_page_limit(500, 2000, 2000), 1);
        assert_eq!(next_page_limit(500, 300, 0), 300);
    }

    #[test]
    fn metrics_cache_hit_does_not_refresh_timestamp() {
        let key = "test-metrics-cache-hit\u{1f}ns";
        let sample = vec![PodMetrics {
            name: "p".into(),
            namespace: "ns".into(),
            cpu_millicores: 1,
            mem_bytes: 1,
            containers: vec![],
        }];
        let old = Instant::now()
            .checked_sub(Duration::from_secs(40))
            .expect("monotonic clock far enough from boot");
        pod_metrics_cache().lock().unwrap().insert(
            key.to_string(),
            CachedPodMetrics {
                at: old,
                pods: std::sync::Arc::new(sample.clone()),
            },
        );
        remember_pod_metrics(key, &sample, true);
        let at = pod_metrics_cache().lock().unwrap().get(key).unwrap().at;
        assert_eq!(at, old, "cache hit must not re-stamp the entry");
        assert!(get_cached_pod_metrics(key, POD_METRICS_CACHE_TTL).is_none());
        remember_pod_metrics(key, &sample, false);
        assert!(get_cached_pod_metrics(key, POD_METRICS_CACHE_TTL).is_some());
        pod_metrics_cache().lock().unwrap().remove(key);
    }

    #[test]
    fn images_dedupe_non_adjacent_repeats_in_order() {
        let pod = json!({"spec": {"containers": [
            {"name": "web", "image": "app:1.4"},
            {"name": "proxy", "image": "envoy:1.30"},
            {"name": "worker", "image": "app:1.4"},
        ]}});
        assert_eq!(
            images(&pod).unwrap(),
            vec!["app:1.4".to_string(), "envoy:1.30".to_string()]
        );
        assert_eq!(images(&json!({"spec": {"containers": []}})), None);
    }

    #[test]
    fn flag_shaped_object_names_never_reach_kubectl() {
        for bad in [
            "--context=x",
            "-A",
            "--server=https://evil.example",
            "a b",
            "",
        ] {
            assert!(
                get_one_args(Kind::Pods, Some("shop"), bad).is_err(),
                "{bad:?}"
            );
            assert!(get_one_args(Kind::Pods, Some(bad), "web-1").is_err() || bad.is_empty());
        }
        assert_eq!(
            get_one_args(Kind::Pods, Some("shop"), "web-1").unwrap(),
            vec![
                "get",
                "pods",
                "-o",
                "json",
                "--namespace=shop",
                "--",
                "web-1"
            ]
        );
        // Cluster-scoped kinds ignore ns.
        assert_eq!(
            get_one_args(Kind::Nodes, Some("shop"), "node-1.eu").unwrap(),
            vec!["get", "nodes", "-o", "json", "--", "node-1.eu"]
        );
        assert_eq!(
            describe_args(Kind::Pods, &["--namespace=shop".into()], "web-1"),
            vec!["describe", "pods", "--namespace=shop", "--", "web-1"]
        );
    }

    fn fixture(name: &str) -> Value {
        let text = match name {
            "pods" => include_str!("../testdata/pods.json"),
            "deployments" => include_str!("../testdata/deployments.json"),
            "rollouts" => include_str!("../testdata/rollouts.json"),
            "applications" => include_str!("../testdata/applications.json"),
            "secrets" => include_str!("../testdata/secret_list.json"),
            "pod_metrics" => include_str!("../testdata/pod_metrics.json"),
            "nodes" => include_str!("../testdata/nodes.json"),
            "node_metrics" => include_str!("../testdata/node_metrics.json"),
            _ => panic!("no fixture {name}"),
        };
        serde_json::from_str(text).unwrap()
    }

    fn rows(kind: Kind, name: &str) -> Vec<K8sRow> {
        arr(&fixture(name), "/items")
            .iter()
            .map(|i| normalize(kind, i, now()))
            .collect()
    }

    fn by_name<'a>(rows: &'a [K8sRow], name: &str) -> &'a K8sRow {
        rows.iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("row {name}"))
    }

    #[test]
    fn pod_status_and_health_rules() {
        let rows = rows(Kind::Pods, "pods");
        let running = by_name(&rows, "web-5d4c-abcde");
        assert_eq!(running.status, "Running");
        assert_eq!(running.ready.as_deref(), Some("2/2"));
        assert_eq!(running.restarts, Some(3));
        assert_eq!(running.health, Some(Health::Ok));
        assert_eq!(running.node.as_deref(), Some("ip-10-0-1-5"));
        assert_eq!(running.ip.as_deref(), Some("10.244.1.7"));
        assert_eq!(
            running.images.as_ref().unwrap(),
            &["registry/web:1.2.3", "registry/sidecar:0.9"]
        );
        assert_eq!(running.age_seconds, 7200);
        assert_eq!(running.labels["app"], "web");
        assert_eq!(running.extra["qos"], "Burstable");

        let crash = by_name(&rows, "worker-crash");
        assert_eq!(crash.status, "CrashLoopBackOff");
        assert_eq!(crash.health, Some(Health::Bad));
        assert_eq!(crash.restarts, Some(17));
        assert_eq!(crash.ready.as_deref(), Some("0/1"));
        assert!(crash.extra["message"].contains("back-off"));

        let pending = by_name(&rows, "api-pending");
        assert_eq!(pending.status, "Pending");
        assert_eq!(pending.health, Some(Health::Progressing));
        assert_eq!(pending.ready.as_deref(), Some("0/1"));
        assert!(pending.node.is_none());

        let term = by_name(&rows, "old-terminating");
        assert_eq!(term.status, "Terminating");
        assert_eq!(term.health, Some(Health::Warn));

        let done = by_name(&rows, "report-1-xyz");
        assert_eq!(done.status, "Completed");
        assert_eq!(done.health, Some(Health::Ok));

        let img = by_name(&rows, "img-broken");
        assert_eq!(img.status, "ImagePullBackOff");
        assert_eq!(img.health, Some(Health::Bad));
        assert_eq!(img.restarts, Some(3), "init container restarts count too");

        let init = by_name(&rows, "init-wait");
        assert_eq!(init.status, "Init:0/1");
        assert_eq!(init.health, Some(Health::Progressing));
    }

    #[test]
    fn deployment_math() {
        let rows = rows(Kind::Deployments, "deployments");
        let web = by_name(&rows, "web");
        assert_eq!(web.status, "Available");
        assert_eq!(web.health, Some(Health::Ok));
        assert_eq!(web.ready.as_deref(), Some("3/3"));
        assert_eq!(web.extra["desired"], "3");
        assert_eq!(web.extra["updated"], "3");
        assert_eq!(web.extra["available"], "3");
        assert_eq!(web.images.as_ref().unwrap()[0], "registry/web:1.2.3");

        let api = by_name(&rows, "api");
        assert_eq!(api.status, "Updating");
        assert_eq!(api.health, Some(Health::Progressing));
        assert_eq!(api.ready.as_deref(), Some("2/4"));

        let broken = by_name(&rows, "broken");
        assert_eq!(broken.status, "Failed");
        assert_eq!(broken.health, Some(Health::Bad));
        assert_eq!(broken.extra["reason"], "ProgressDeadlineExceeded");
        assert_eq!(broken.extra["available"], "0");

        let parked = by_name(&rows, "parked");
        assert_eq!(parked.status, "ScaledDown");
        assert_eq!(parked.extra["paused"], "true");
        assert_eq!(parked.health, Some(Health::Warn));
    }

    #[test]
    fn rollout_extras() {
        let rows = rows(Kind::Rollouts, "rollouts");
        let c = by_name(&rows, "checkout");
        assert_eq!(c.status, "Paused");
        assert_eq!(c.health, Some(Health::Warn));
        assert_eq!(c.extra["strategy"], "canary");
        assert_eq!(c.extra["step"], "1/4");
        assert_eq!(c.extra["weight"], "20");
        assert_eq!(c.extra["paused"], "true");
        assert_eq!(c.extra["message"], "CanaryPauseStep");
        assert_eq!(c.ready.as_deref(), Some("5/5"));
        let p = by_name(&rows, "payments");
        assert_eq!(p.extra["strategy"], "blueGreen");
        assert!(!p.extra.contains_key("step"));
        assert_eq!(p.health, Some(Health::Ok));
    }

    #[test]
    fn application_extras() {
        let rows = rows(Kind::Applications, "applications");
        let a = &rows[0];
        assert_eq!(a.namespace, "argocd");
        assert_eq!(a.status, "Healthy");
        assert_eq!(a.health, Some(Health::Warn), "OutOfSync but healthy ⇒ warn");
        assert_eq!(a.extra["sync"], "OutOfSync");
        assert_eq!(a.extra["health"], "Healthy");
        assert_eq!(a.extra["revision"], "01234567");
        assert_eq!(a.extra["repo"], "https://github.com/acme/deploy.git");
        assert_eq!(a.extra["path"], "apps/shop/overlays/prod");
        assert_eq!(a.extra["dest_ns"], "shop");
        assert_eq!(a.extra["operation"], "Succeeded");
        assert_eq!(a.extra["target_revision"], "main");
    }

    #[test]
    fn secrets_never_expose_values() {
        let rows = rows(Kind::Secrets, "secrets");
        let r = &rows[0];
        assert_eq!(r.status, "Opaque");
        assert_eq!(r.extra["type"], "Opaque");
        assert_eq!(r.extra["keys"], "password,username");
        let ser = serde_json::to_string(r).unwrap();
        assert!(!ser.contains("aHVudGVyMg=="), "{ser}");
        assert!(!ser.contains("YWRtaW4="));

        let item = fixture("secrets")["items"][0].clone();
        let m = sanitize_manifest(item);
        assert_eq!(m["data"]["password"], "<redacted>");
        assert_eq!(m["data"]["username"], "<redacted>");
        assert!(m["metadata"].get("managedFields").is_none());
        assert!(!m.to_string().contains("aHVudGVyMg=="));
    }

    #[test]
    fn quantities() {
        assert_eq!(parse_cpu_millicores("250m"), Some(250));
        assert_eq!(parse_cpu_millicores("1"), Some(1000));
        assert_eq!(parse_cpu_millicores("1.5"), Some(1500));
        assert_eq!(parse_cpu_millicores("1500u"), Some(2));
        assert_eq!(parse_cpu_millicores("12345678n"), Some(12));
        assert_eq!(parse_cpu_millicores("x"), None);
        assert_eq!(parse_mem_bytes("128Mi"), Some(128 * 1024 * 1024));
        assert_eq!(parse_mem_bytes("1Gi"), Some(1 << 30));
        assert_eq!(parse_mem_bytes("20480Ki"), Some(20480 * 1024));
        assert_eq!(parse_mem_bytes("1000000"), Some(1_000_000));
        assert_eq!(parse_mem_bytes("1G"), Some(1_000_000_000));
        assert_eq!(parse_mem_bytes("1e3"), Some(1000));
        assert_eq!(parse_mem_bytes("8000000Ki"), Some(8_000_000 * 1024));
    }

    #[test]
    fn top_merge_into_pod_rows() {
        let mut rows = rows(Kind::Pods, "pods");
        let m = parse_pod_metrics(&fixture("pod_metrics"));
        assert_eq!(m.len(), 2);
        let web = m.iter().find(|p| p.name == "web-5d4c-abcde").unwrap();
        assert_eq!(web.cpu_millicores, 252);
        assert_eq!(web.mem_bytes, 128 * 1024 * 1024 + 20480 * 1024);
        assert_eq!(web.containers.len(), 2);
        merge_pod_metrics(&mut rows, &m);
        assert_eq!(by_name(&rows, "web-5d4c-abcde").cpu, Some(252));
        assert_eq!(by_name(&rows, "worker-crash").mem, Some(1 << 30));
        assert_eq!(by_name(&rows, "api-pending").cpu, None);
    }

    #[test]
    fn nodes_and_top_nodes() {
        let list = fixture("nodes");
        let mut rows: Vec<NodeRow> = arr(&list, "/items")
            .iter()
            .map(|n| node(n, now()))
            .collect();
        assert_eq!(rows[0].status, "Ready");
        assert_eq!(rows[0].roles, "control-plane");
        assert_eq!(rows[0].version, "v1.30.2");
        assert_eq!(rows[0].cpu_capacity, 8000);
        assert_eq!(rows[0].mem_capacity, 16 << 30);
        assert_eq!(rows[1].status, "NotReady,SchedulingDisabled");
        assert_eq!(rows[1].roles, "<none>");
        merge_node_metrics(&mut rows, &fixture("node_metrics"));
        assert_eq!(rows[0].cpu_usage, Some(1200));
        assert_eq!(rows[0].mem_usage, Some(4 << 30));
        assert_eq!(rows[1].cpu_usage, None);
    }

    #[test]
    fn containers_table_includes_init_containers() {
        let pod = fixture("pods")["items"][5].clone();
        let c = pod_containers(&pod);
        assert_eq!(c.len(), 2);
        assert!(c[0].init);
        assert_eq!(c[0].name, "init-db");
        assert_eq!(c[0].state, "terminated:Completed");
        assert_eq!(c[0].restarts, 3);
        assert!(!c[1].init);
        assert_eq!(c[1].state, "waiting:ImagePullBackOff");
        assert!(!c[1].ready);
    }

    #[test]
    fn repeated_event_age_matches_the_detail() {
        let item = json!({"eventTime":"2026-09-01T10:00:00Z",
            "series":{"count":7,"lastObservedTime":"2026-09-01T11:59:00Z"}});
        let row = normalize(Kind::Events, &item, now());
        let detail = parse_events(&json!({"items":[item]}));
        assert_eq!(row.age_seconds, 60);
        assert_eq!(row.extra.get("last_seen"), detail[0].last_seen.as_ref());
    }

    #[test]
    fn application_row_includes_first_multi_source() {
        let app = json!({"spec":{"sources":[{"repoURL":"charts","path":"app","targetRevision":"main"}]},
            "status":{"sync":{"revisions":["abcdef1234","v2"]}}});
        let row = normalize(Kind::Applications, &app, now());
        assert_eq!(row.extra["revision"], "abcdef12");
        assert_eq!(row.extra["repo"], "charts");
        assert_eq!(row.extra["path"], "app");
        assert_eq!(row.extra["target_revision"], "main");
    }

    #[test]
    fn round_cpu_after_adding_containers() {
        let metrics = parse_pod_metrics(&json!({"items":[{"containers":[
            {"usage":{"cpu":"400000n"}},{"usage":{"cpu":"400u"}}]}]}));
        assert_eq!(metrics[0].cpu_millicores, 1);
    }

    #[test]
    fn null_deletion_timestamp_does_not_terminate_a_running_pod() {
        let item = json!({"metadata":{"deletionTimestamp":null},"status":{"phase":"Running",
            "containerStatuses":[{"ready":true}]}});
        let row = normalize(Kind::Pods, &item, now());
        assert_eq!(row.status, "Running");
        assert_eq!(row.health, Some(Health::Ok));
    }

    #[test]
    fn restartable_sidecars_contribute_to_pod_readiness() {
        let item = json!({"spec":{"initContainers":[{"name":"setup"},{"name":"proxy","restartPolicy":"Always"}]},
            "status":{"phase":"Running","containerStatuses":[{"ready":true}],
                "initContainerStatuses":[{"name":"setup","ready":false,"state":{"terminated":{"exitCode":0}}},
                    {"name":"proxy","ready":false,"state":{"running":{}}}]}});
        let row = normalize(Kind::Pods, &item, now());
        assert_eq!(row.ready.as_deref(), Some("1/2"));
        assert_eq!(row.health, Some(Health::Warn));
    }

    #[test]
    fn rollout_preview_survives_an_empty_spec_selector() {
        for selector in [Value::Null, json!({}), json!({"matchLabels":{}})] {
            let item = json!({"spec":{"selector":selector},"status":{"selector":"app=a,rollouts-pod-template-hash=old"}});
            let row = normalize(Kind::Rollouts, &item, now());
            assert_eq!(row.extra["selector"], "app=a");
        }
        let item =
            json!({"spec":{"selector":{"matchLabels":{"rollouts-pod-template-hash":"explicit"}}}});
        assert_eq!(
            normalize(Kind::Rollouts, &item, now()).extra["selector"],
            "rollouts-pod-template-hash=explicit"
        );
    }

    #[test]
    fn repeated_event_count_uses_current_series() {
        let item = json!({"count":1, "series":{"count":9}});
        let row = normalize(Kind::Events, &item, now());
        let detail = parse_events(&json!({"items":[item]}));
        assert_eq!(row.extra["count"], "9");
        assert_eq!(detail[0].count, 9);
    }

    #[test]
    fn events_sorted_newest_first() {
        let list = json!({"items": [
            {"type": "Normal", "reason": "Pulled", "message": "ok", "count": 1, "lastTimestamp": "2026-09-01T10:00:00Z"},
            {"type": "Warning", "reason": "BackOff", "message": "back-off", "count": 9, "lastTimestamp": "2026-09-01T11:00:00Z"},
            {"type": "Normal", "reason": "Scheduled", "message": "s", "eventTime": "2026-09-01T09:00:00Z"}
        ]});
        let e = parse_events(&list);
        assert_eq!(e[0].reason, "BackOff");
        assert_eq!(e[0].kind, "Warning");
        assert_eq!(e[0].count, 9);
        assert_eq!(e[2].reason, "Scheduled");
        assert_eq!(e[2].count, 1);
        let ser = serde_json::to_value(&e[0]).unwrap();
        assert_eq!(ser["type"], "Warning");
    }

    #[test]
    fn kind_parsing_and_kubectl_names() {
        assert_eq!(Kind::parse("PVC"), Some(Kind::Pvcs));
        assert_eq!(Kind::Pvcs.kubectl_resource(), "persistentvolumeclaims");
        assert_eq!(Kind::Hpas.kubectl_resource(), "horizontalpodautoscalers");
        assert_eq!(Kind::Rollouts.kubectl_resource(), "rollouts.argoproj.io");
        assert_eq!(
            Kind::Applications.kubectl_resource(),
            "applications.argoproj.io"
        );
        assert_eq!(Kind::parse("nope"), None);
        assert!(!Kind::Nodes.namespaced());
        assert_eq!(Kind::from_k8s_kind("StatefulSet"), Some(Kind::Statefulsets));
        assert_eq!(ns_flags(Kind::Pods, None), vec!["-A"]);
        assert_eq!(ns_flags(Kind::Pods, Some("")), vec!["-A"]);
        assert_eq!(ns_flags(Kind::Pods, Some("shop")), vec!["-n", "shop"]);
        assert!(ns_flags(Kind::Nodes, Some("shop")).is_empty());
    }

    #[test]
    fn query_filter() {
        let rows = rows(Kind::Pods, "pods");
        assert!(matches_query(by_name(&rows, "worker-crash"), "crashloop"));
        assert!(matches_query(
            by_name(&rows, "web-5d4c-abcde"),
            "sidecar:0.9"
        ));
        assert!(!matches_query(by_name(&rows, "web-5d4c-abcde"), "app=web"));
        assert!(matches_query(by_name(&rows, "web-5d4c-abcde"), "web"));
        assert!(!matches_query(by_name(&rows, "api-pending"), "zzz"));
        assert!(matches_query(by_name(&rows, "api-pending"), "  "));
    }

    #[test]
    fn other_kinds_smoke() {
        let svc = json!({"metadata": {"name": "web", "namespace": "shop", "creationTimestamp": "2026-09-01T00:00:00Z"},
            "spec": {"type": "LoadBalancer", "clusterIP": "10.0.0.5", "ports": [{"port": 80, "protocol": "TCP", "nodePort": 30080}], "selector": {"app": "web"}},
            "status": {"loadBalancer": {"ingress": [{"hostname": "abc.elb.amazonaws.com"}]}}});
        let r = normalize(Kind::Services, &svc, now());
        assert_eq!(r.status, "LoadBalancer");
        assert_eq!(r.extra["ports"], "80:30080/TCP");
        assert_eq!(r.extra["external_ip"], "abc.elb.amazonaws.com");
        assert_eq!(r.extra["selector"], "app=web");
        assert_eq!(r.ip.as_deref(), Some("10.0.0.5"));

        let cj = json!({"metadata": {"name": "nightly", "namespace": "batch"}, "spec": {"schedule": "0 2 * * *", "suspend": true}, "status": {}});
        let r = normalize(Kind::Cronjobs, &cj, now());
        assert_eq!(r.status, "Suspended");
        assert_eq!(r.extra["schedule"], "0 2 * * *");
        assert_eq!(r.health, Some(Health::Warn));

        let job = json!({"metadata": {"name": "j"}, "spec": {"completions": 2}, "status": {"succeeded": 2, "startTime": "2026-09-01T00:00:00Z", "completionTime": "2026-09-01T00:01:30Z", "conditions": [{"type": "Complete", "status": "True"}]}});
        let r = normalize(Kind::Jobs, &job, now());
        assert_eq!(r.status, "Complete");
        assert_eq!(r.extra["completions"], "2/2");
        assert_eq!(r.extra["duration_seconds"], "90");

        let pvc = json!({"metadata": {"name": "data"}, "spec": {"storageClassName": "gp3", "accessModes": ["ReadWriteOnce"], "resources": {"requests": {"storage": "10Gi"}}}, "status": {"phase": "Bound", "capacity": {"storage": "10Gi"}}});
        let r = normalize(Kind::Pvcs, &pvc, now());
        assert_eq!(r.status, "Bound");
        assert_eq!(r.extra["capacity"], "10Gi");
        assert_eq!(r.extra["access_modes"], "ReadWriteOnce");

        let hpa = json!({"metadata": {"name": "web"}, "spec": {"minReplicas": 2, "maxReplicas": 10, "scaleTargetRef": {"kind": "Deployment", "name": "web"},
            "metrics": [{"type": "Resource", "resource": {"name": "cpu", "target": {"type": "Utilization", "averageUtilization": 80}}}]},
            "status": {"currentReplicas": 10, "desiredReplicas": 10, "currentMetrics": [{"type": "Resource", "resource": {"name": "cpu", "current": {"averageUtilization": 93}}}]}});
        let r = normalize(Kind::Hpas, &hpa, now());
        assert_eq!(r.extra["reference"], "Deployment/web");
        assert_eq!(r.extra["targets"], "cpu: 93%/80%");
        assert_eq!(r.health, Some(Health::Warn), "pinned at max");

        let ing = json!({"metadata": {"name": "web"}, "spec": {"ingressClassName": "nginx", "rules": [{"host": "shop.example.com"}], "tls": [{"hosts": ["shop.example.com"]}]}, "status": {"loadBalancer": {"ingress": [{"ip": "1.2.3.4"}]}}});
        let r = normalize(Kind::Ingresses, &ing, now());
        assert_eq!(r.extra["hosts"], "shop.example.com");
        assert_eq!(r.extra["address"], "1.2.3.4");
        assert_eq!(r.extra["tls"], "true");
        assert_eq!(r.status, "Ready");

        let cm = json!({"metadata": {"name": "cfg"}, "data": {"a": "1", "b": "2"}, "binaryData": {"c": "AA=="}});
        let r = normalize(Kind::Configmaps, &cm, now());
        assert_eq!(r.extra["keys"], "a,b,c");
        assert_eq!(r.status, "3 keys");

        let ds = json!({"metadata": {"name": "fluentd"}, "status": {"desiredNumberScheduled": 3, "updatedNumberScheduled": 3, "numberReady": 2, "numberAvailable": 2}});
        let r = normalize(Kind::Daemonsets, &ds, now());
        assert_eq!(r.status, "Progressing");
        assert_eq!(r.ready.as_deref(), Some("2/3"));

        let rs = json!({"metadata": {"name": "web-old"}, "spec": {"replicas": 0}, "status": {"replicas": 0}});
        let r = normalize(Kind::Replicasets, &rs, now());
        assert_eq!(r.status, "Inactive");
        assert_eq!(r.health, Some(Health::Ok));

        let ev = json!({"metadata": {"name": "web.1", "namespace": "shop", "creationTimestamp": "2026-09-01T11:00:00Z"}, "type": "Warning", "reason": "BackOff", "message": "m", "count": 4, "lastTimestamp": "2026-09-01T11:59:00Z", "involvedObject": {"kind": "Pod", "name": "web-1"}});
        let r = normalize(Kind::Events, &ev, now());
        assert_eq!(r.status, "Warning");
        assert_eq!(r.extra["object"], "Pod/web-1");
        assert_eq!(r.age_seconds, 60);
        assert_eq!(r.extra["count"], "4");
    }

    #[test]
    fn label_selector_handles_match_labels_and_match_expressions() {
        // Expression-only workload (no matchLabels) still yields a valid selector.
        let expr_only = json!({
            "spec": {
                "selector": {
                    "matchExpressions": [
                        {"key": "tier", "operator": "In", "values": ["frontend", "api"]},
                        {"key": "env", "operator": "NotIn", "values": ["sandbox"]},
                        {"key": "release", "operator": "Exists"},
                        {"key": "canary", "operator": "DoesNotExist"}
                    ]
                }
            }
        });
        assert_eq!(
            label_selector(&expr_only).as_deref(),
            Some("tier in (frontend,api),env notin (sandbox),release,!canary")
        );

        // Combined matchLabels + matchExpressions preserves both.
        let combined = json!({
            "spec": {
                "selector": {
                    "matchLabels": {"app": "shop"},
                    "matchExpressions": [
                        {"key": "track", "operator": "NotIn", "values": ["canary"]}
                    ]
                }
            }
        });
        assert_eq!(
            label_selector(&combined).as_deref(),
            Some("app=shop,track notin (canary)")
        );
        let ws = WorkloadSelector::from_item(&combined).unwrap();
        let mut ok_labels = BTreeMap::new();
        ok_labels.insert("app".into(), "shop".into());
        ok_labels.insert("track".into(), "stable".into());
        assert!(ws.matches_labels(&ok_labels));

        let mut canary_labels = BTreeMap::new();
        canary_labels.insert("app".into(), "shop".into());
        canary_labels.insert("track".into(), "canary".into());
        assert!(!ws.matches_labels(&canary_labels));

        // Evaluates all four operators accurately.
        let ws_expr = WorkloadSelector::from_item(&expr_only).unwrap();
        let mut good = BTreeMap::from([
            ("tier".into(), "api".into()),
            ("env".into(), "prod".into()),
            ("release".into(), "v2".into()),
        ]);
        assert!(ws_expr.matches_labels(&good));
        good.insert("canary".into(), "true".into());
        assert!(!ws_expr.matches_labels(&good), "DoesNotExist must reject");
        good.remove("canary");
        good.remove("release");
        assert!(
            !ws_expr.matches_labels(&good),
            "Exists must reject missing key"
        );
        good.insert("release".into(), "v2".into());
        good.insert("tier".into(), "worker".into());
        assert!(!ws_expr.matches_labels(&good), "In must reject non-member");

        // Unknown / empty-values In operator fails closed instead of widening.
        let bad = json!({
            "spec": {
                "selector": {
                    "matchLabels": {"app": "shop"},
                    "matchExpressions": [{"key": "tier", "operator": "In", "values": []}]
                }
            }
        });
        assert!(label_selector(&bad).is_none());
    }

    #[test]
    fn workload_selector_falls_back_to_status_selector_and_parses_expressions() {
        let rollout = json!({
            "spec": {
                "workloadRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": "alea"}
            },
            "status": {
                "selector": "app=alea,tier in (web,api),!canary"
            }
        });
        let ws = WorkloadSelector::from_item(&rollout).expect("status.selector fallback");
        assert_eq!(ws.match_labels.get("app").map(String::as_str), Some("alea"));
        let labels = BTreeMap::from([("app".into(), "alea".into()), ("tier".into(), "api".into())]);
        assert!(ws.matches_labels(&labels));
        let bad = BTreeMap::from([
            ("app".into(), "alea".into()),
            ("tier".into(), "api".into()),
            ("canary".into(), "true".into()),
        ]);
        assert!(!ws.matches_labels(&bad));
    }

    #[test]
    fn active_deployment_keeps_its_own_http_target_on_a_mixed_page() {
        let dep = |name: &str, replicas| {
            normalize(
                Kind::Deployments,
                &json!({"metadata":{"name":name},"spec":{"replicas":replicas}}),
                now(),
            )
        };
        let mut deployments = [dep("api", 2), dep("parked", 0)];
        let ro = normalize(
            Kind::Rollouts,
            &json!({"metadata":{"name":"api-preview"},
            "spec":{"workloadRef":{"kind":"Deployment","name":"api"}}}),
            now(),
        );
        enrich_deployments_with_rollouts(&mut deployments, &[ro]);
        assert!(!deployments[0].extra.contains_key("managed_by_rollout"));
    }

    #[test]
    fn scaled_down_rollout_does_not_show_healthy_zero_replicas() {
        let row = normalize(
            Kind::Rollouts,
            &json!({"spec":{"replicas":0},"status":{"phase":"Healthy"}}),
            now(),
        );
        assert_eq!(row.status, "ScaledDown");
        assert_eq!(row.health, Some(Health::Warn));
        assert_eq!(row.extra["phase"], "Healthy");
    }

    #[test]
    fn deployment_waits_for_the_new_generation() {
        let mut item = json!({"metadata":{"generation":4},"spec":{"replicas":2},
            "status":{"observedGeneration":3,"readyReplicas":2,"availableReplicas":2,"updatedReplicas":2}});
        let row = normalize(Kind::Deployments, &item, now());
        assert_eq!(row.health, Some(Health::Progressing));
        item["status"]["conditions"] = json!([{"type":"Progressing","status":"False"}]);
        assert_eq!(
            normalize(Kind::Deployments, &item, now()).status,
            "Updating"
        );
        item["status"]["observedGeneration"] = json!(4);
        assert_eq!(normalize(Kind::Deployments, &item, now()).status, "Failed");
    }

    #[test]
    fn pod_readiness_gate_overrides_container_health() {
        let pod = json!({"status":{"phase":"Running","conditions":[{"type":"Ready","status":"False"}],
            "containerStatuses":[{"ready":true}]}});
        let row = normalize(Kind::Pods, &pod, now());
        assert_eq!(row.ready.as_deref(), Some("1/1"));
        assert_eq!(row.health, Some(Health::Warn));
    }

    #[test]
    fn started_sidecar_does_not_hold_init_progress() {
        let mut item = json!({"spec":{"initContainers":[{"name":"proxy","restartPolicy":"Always"},{"name":"db"}]},
            "status":{"phase":"Pending","initContainerStatuses":[
                {"name":"proxy","state":{"running":{}},"started":true},
                {"name":"db","state":{"running":{}}}],
                "containerStatuses":[{"state":{"waiting":{"reason":"ContainerCreating"}}}]}});
        assert_eq!(normalize(Kind::Pods, &item, now()).status, "Init:1/2");
        item["status"]["initContainerStatuses"][1]["state"] = json!({"terminated":{"exitCode":0}});
        assert_eq!(
            normalize(Kind::Pods, &item, now()).status,
            "ContainerCreating"
        );
    }

    #[test]
    fn rollout_extracts_workload_ref_and_enriches_scaled_down_deployments_only() {
        let now = Utc::now();
        let ro_item = json!({
            "metadata": {"name": "alea", "namespace": "prod"},
            "spec": {
                "replicas": 4,
                "workloadRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": "alea"},
                "strategy": {"canary": {"steps": []}}
            },
            "status": {
                "phase": "Healthy",
                "readyReplicas": 4,
                "updatedReplicas": 4,
                "availableReplicas": 4,
                "selector": "app=alea"
            }
        });
        let dep_managed = json!({
            "metadata": {"name": "alea", "namespace": "prod"},
            "spec": {"replicas": 0},
            "status": {}
        });
        let dep_standalone = json!({
            "metadata": {"name": "standalone", "namespace": "prod"},
            "spec": {"replicas": 2, "selector": {"matchLabels": {"app": "standalone"}}},
            "status": {"readyReplicas": 2, "updatedReplicas": 2, "availableReplicas": 2}
        });
        let ro_row = normalize(Kind::Rollouts, &ro_item, now);
        assert_eq!(
            ro_row.extra.get("workload_ref").map(String::as_str),
            Some("Deployment/alea")
        );
        assert_eq!(
            ro_row.extra.get("selector").map(String::as_str),
            Some("app=alea")
        );

        let mut deps = vec![
            normalize(Kind::Deployments, &dep_managed, now),
            normalize(Kind::Deployments, &dep_standalone, now),
        ];
        let mut other_ns = dep_managed.clone();
        other_ns["metadata"]["namespace"] = json!("other");
        deps.push(normalize(Kind::Deployments, &other_ns, now));
        assert_eq!(deps[0].status, "ScaledDown");
        assert_eq!(deps[0].ready.as_deref(), Some("0/0"));
        enrich_deployments_with_rollouts(&mut deps, &[ro_row]);

        assert_eq!(deps[0].status, "Rollout (Healthy)");
        assert_eq!(deps[0].ready.as_deref(), Some("4/4"));
        assert_eq!(deps[0].health, Some(Health::Ok));
        for count in ["desired", "updated", "ready", "available"] {
            assert_eq!(deps[0].extra.get(count).map(String::as_str), Some("4"));
        }
        assert_eq!(
            deps[0].extra.get("managed_by_rollout").map(String::as_str),
            Some("alea")
        );
        assert_eq!(
            deps[0].extra.get("selector").map(String::as_str),
            Some("app=alea")
        );

        // Standalone Deployment is untouched.
        assert_eq!(deps[1].status, "Available");
        assert_eq!(deps[1].ready.as_deref(), Some("2/2"));
        assert!(!deps[1].extra.contains_key("managed_by_rollout"));
        assert_eq!(deps[2].status, "ScaledDown");
        assert!(!deps[2].extra.contains_key("managed_by_rollout"));

        let mut kind_only_ref = ro_item;
        kind_only_ref["spec"]["workloadRef"]
            .as_object_mut()
            .unwrap()
            .remove("apiVersion");
        let mut dep = [normalize(Kind::Deployments, &dep_managed, now)];
        enrich_deployments_with_rollouts(
            &mut dep,
            &[normalize(Kind::Rollouts, &kind_only_ref, now)],
        );
        assert_eq!(dep[0].status, "Rollout (Healthy)");
    }

    #[test]
    fn json_i_helper_rejects_out_of_range_floats() {
        assert_eq!(i(&json!({"n": 42.0}), "/n"), Some(42));
        assert_eq!(i(&json!({"n": -7.0}), "/n"), Some(-7));
        assert_eq!(i(&json!({"n": 1e30}), "/n"), None);
        assert_eq!(i(&json!({"n": -1e30}), "/n"), None);
    }

    #[test]
    fn resource_quantity_parsers_reject_negative_non_finite_and_overflow() {
        assert_eq!(parse_cpu_millicores("250m"), Some(250));
        assert_eq!(parse_cpu_millicores("-250m"), None);
        assert_eq!(parse_cpu_millicores("NaN"), None);
        assert_eq!(parse_cpu_millicores("inf"), None);
        assert_eq!(parse_cpu_millicores("1e20"), None);
        assert_eq!(parse_mem_bytes("1Gi"), Some(1024 * 1024 * 1024));
        assert_eq!(parse_mem_bytes("-1Gi"), None);
        assert_eq!(parse_mem_bytes("NaN"), None);
        assert_eq!(parse_mem_bytes("100Ei"), None);
    }

    #[test]
    fn parse_pod_metrics_guards_bad_cpu_and_saturates_mem_sum() {
        let list = json!({
            "items": [{
                "metadata": {"name": "p1", "namespace": "default"},
                "containers": [
                    {"name": "c1", "usage": {"cpu": "-500m", "memory": "7Ei"}},
                    {"name": "c2", "usage": {"cpu": "NaN", "memory": "7Ei"}},
                    {"name": "c3", "usage": {"cpu": "250m", "memory": "1Mi"}}
                ]
            }]
        });
        let pods = parse_pod_metrics(&list);
        assert_eq!(pods.len(), 1);
        assert_eq!(pods[0].cpu_millicores, 250);
        assert_eq!(pods[0].mem_bytes, i64::MAX);
    }
}
