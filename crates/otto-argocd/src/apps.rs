//! The reads (contract "Argo CD"): Argo CD's objects mapped to the few
//! fields the page and the agent tools show. Mappers are pure functions over
//! the JSON Argo CD returns (`v1alpha1Application`, `ApplicationTree`,
//! `EventList`, `ManagedResourcesResponse`, …, swagger `assets/swagger.json`).

use futures_util::future::join_all;
use serde::Serialize;
use serde_json::Value;

use crate::client::{AResult, ArgoClient};

/// String at a JSON pointer (non-empty).
fn s(v: &Value, ptr: &str) -> Option<String> {
    v.pointer(ptr)
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty())
        .map(str::to_string)
}

fn b(v: &Value, ptr: &str) -> bool {
    v.pointer(ptr).and_then(Value::as_bool).unwrap_or(false)
}

fn i(v: &Value, ptr: &str) -> Option<i64> {
    v.pointer(ptr)
        .and_then(|x| x.as_i64().or_else(|| x.as_str()?.parse().ok()))
}

fn arr<'a>(v: &'a Value, ptr: &str) -> &'a [Value] {
    v.pointer(ptr)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn strings(v: &Value, ptr: &str) -> Vec<String> {
    arr(v, ptr)
        .iter()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Destination {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Operation {
    pub phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// `GET …/apps` row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArgoCdApp {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_namespace: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub previous_names: Vec<String>,
    pub project: String,
    pub sync: String,
    pub health: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chart: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_revision: Option<String>,
    pub images: Vec<String>,
    pub destination: Destination,
    pub auto_sync: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<Operation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reconciled_at: Option<String>,
}

fn operation(st: &Value) -> Option<Operation> {
    Some(Operation {
        phase: s(st, "/phase")?,
        message: s(st, "/message"),
        started_at: s(st, "/startedAt"),
        finished_at: s(st, "/finishedAt"),
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chart: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_revision: Option<String>,
}

/// `source`, else the first of `sources` (a multi-source app), under `at`.
fn source(v: &Value, at: &str) -> Option<SourceRef> {
    let src = v
        .pointer(&format!("{at}/source"))
        .filter(|src| src.as_object().is_some_and(|obj| !obj.is_empty()))
        .or_else(|| v.pointer(&format!("{at}/sources/0")))?;
    Some(SourceRef {
        repo: s(src, "/repoURL"),
        path: s(src, "/path"),
        chart: s(src, "/chart"),
        target_revision: s(src, "/targetRevision"),
    })
}

/// One application as a list row.
pub fn app_row(v: &Value) -> ArgoCdApp {
    let src = source(v, "/spec");
    let automated = v
        .pointer("/spec/syncPolicy/automated")
        .filter(|a| a.is_object());
    ArgoCdApp {
        name: s(v, "/metadata/name").unwrap_or_default(),
        app_namespace: s(v, "/metadata/namespace"),
        previous_names: s(v, "/metadata/annotations/otto.dev~1previous-names")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|name| {
                !name.is_empty()
                    && name.len() <= 253
                    && name.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'
                    })
            })
            .take(12)
            .map(str::to_owned)
            .collect(),
        project: s(v, "/spec/project").unwrap_or_else(|| "default".into()),
        sync: s(v, "/status/sync/status").unwrap_or_else(|| "Unknown".into()),
        health: s(v, "/status/health/status").unwrap_or_else(|| "Unknown".into()),
        health_message: s(v, "/status/health/message"),
        revision: s(v, "/status/sync/revision").or_else(|| s(v, "/status/sync/revisions/0")),
        repo: src.as_ref().and_then(|x| x.repo.clone()),
        path: src.as_ref().and_then(|x| x.path.clone()),
        chart: src.as_ref().and_then(|x| x.chart.clone()),
        target_revision: src.and_then(|x| x.target_revision),
        images: strings(v, "/status/summary/images"),
        destination: Destination {
            server: s(v, "/spec/destination/server"),
            name: s(v, "/spec/destination/name"),
            namespace: s(v, "/spec/destination/namespace"),
        },
        auto_sync: automated
            .is_some_and(|a| a.get("enabled").and_then(Value::as_bool) != Some(false)),
        operation: v.pointer("/status/operationState").and_then(operation),
        reconciled_at: s(v, "/status/reconciledAt"),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Initiator {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub automated: bool,
}

fn initiator(v: &Value, ptr: &str) -> Option<Initiator> {
    let x = v.pointer(ptr)?;
    Some(Initiator {
        username: s(x, "/username"),
        automated: b(x, "/automated"),
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deployed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deploy_started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initiated_by: Option<Initiator>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Condition {
    #[serde(rename = "type")]
    pub kind: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_transition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResourceStatus {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub version: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_message: Option<String>,
    pub hook: bool,
    pub requires_pruning: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wave: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SyncResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook_phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_phase: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LastOperation {
    #[serde(flatten)]
    pub op: Operation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub dry_run: bool,
    pub prune: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initiated_by: Option<Initiator>,
    pub results: Vec<SyncResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SyncPolicy {
    pub automated: bool,
    pub prune: bool,
    pub self_heal: bool,
}

/// `GET …/apps/{app}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArgoCdAppDetail {
    #[serde(flatten)]
    pub app: ArgoCdApp,
    pub history: Vec<HistoryEntry>,
    pub conditions: Vec<Condition>,
    pub resources: Vec<ResourceStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_operation: Option<LastOperation>,
    pub external_urls: Vec<String>,
    pub sync_policy: SyncPolicy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows: Option<SyncWindows>,
    pub selective_sync: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SyncWindows {
    can_sync: Option<bool>,
    assigned: Vec<SyncWindow>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
struct SyncWindow {
    kind: String,
    schedule: String,
    duration: String,
    timezone: Option<String>,
}

pub fn sync_windows(v: &Value) -> SyncWindows {
    SyncWindows {
        can_sync: v.get("canSync").and_then(Value::as_bool),
        assigned: arr(v, "/assignedWindows")
            .iter()
            .map(|w| SyncWindow {
                kind: s(w, "/kind").unwrap_or_default(),
                schedule: s(w, "/schedule").unwrap_or_default(),
                duration: s(w, "/duration").unwrap_or_default(),
                timezone: s(w, "/timeZone"),
            })
            .collect(),
    }
}

pub fn app_detail(v: &Value) -> ArgoCdAppDetail {
    let app = app_row(v);
    let mut history: Vec<HistoryEntry> = arr(v, "/status/history")
        .iter()
        .map(|h| HistoryEntry {
            id: i(h, "/id").unwrap_or_default(),
            revision: s(h, "/revision")
                .or_else(|| s(h, "/revisions/0"))
                .unwrap_or_default(),
            deployed_at: s(h, "/deployedAt"),
            deploy_started_at: s(h, "/deployStartedAt"),
            initiated_by: initiator(h, "/initiatedBy"),
            source: source(h, ""),
        })
        .collect();
    history.sort_by_key(|h| std::cmp::Reverse(h.id));
    let last_operation = v.pointer("/status/operationState").and_then(|st| {
        Some(LastOperation {
            op: operation(st)?,
            revision: s(st, "/syncResult/revision")
                .or_else(|| s(st, "/syncResult/revisions/0"))
                .or_else(|| s(st, "/operation/sync/revision"))
                .or_else(|| s(st, "/operation/sync/revisions/0")),
            dry_run: b(st, "/operation/sync/dryRun"),
            prune: b(st, "/operation/sync/prune"),
            initiated_by: initiator(st, "/operation/initiatedBy"),
            results: arr(st, "/syncResult/resources")
                .iter()
                .map(|r| SyncResult {
                    group: s(r, "/group"),
                    kind: s(r, "/kind").unwrap_or_default(),
                    namespace: s(r, "/namespace"),
                    name: s(r, "/name").unwrap_or_default(),
                    status: s(r, "/status"),
                    message: s(r, "/message"),
                    hook_phase: s(r, "/hookPhase"),
                    sync_phase: s(r, "/syncPhase"),
                })
                .collect(),
        })
    });
    let automated = app.auto_sync;
    ArgoCdAppDetail {
        history,
        conditions: arr(v, "/status/conditions")
            .iter()
            .map(|c| Condition {
                kind: s(c, "/type").unwrap_or_default(),
                message: s(c, "/message").unwrap_or_default(),
                last_transition: s(c, "/lastTransitionTime"),
            })
            .collect(),
        resources: arr(v, "/status/resources")
            .iter()
            .map(|r| ResourceStatus {
                group: s(r, "/group"),
                version: s(r, "/version").unwrap_or_default(),
                kind: s(r, "/kind").unwrap_or_default(),
                namespace: s(r, "/namespace"),
                name: s(r, "/name").unwrap_or_default(),
                status: s(r, "/status"),
                health: s(r, "/health/status"),
                health_message: s(r, "/health/message"),
                hook: b(r, "/hook"),
                requires_pruning: b(r, "/requiresPruning"),
                wave: i(r, "/syncWave"),
            })
            .collect(),
        last_operation,
        external_urls: strings(v, "/status/summary/externalURLs"),
        windows: None,
        selective_sync: true,
        sync_policy: SyncPolicy {
            automated,
            prune: automated && b(v, "/spec/syncPolicy/automated/prune"),
            self_heal: automated && b(v, "/spec/syncPolicy/automated/selfHeal"),
        },
        app,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Health {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InfoItem {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    pub uid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub version: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub name: String,
    pub parents: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<Health>,
    pub images: Vec<String>,
    pub info: Vec<InfoItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArgoCdTree {
    pub nodes: Vec<Node>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observations: Option<Vec<crate::inspection::Observation>>,
}

/// `resource-tree` without orphaned nodes.
pub fn tree(v: &Value) -> ArgoCdTree {
    ArgoCdTree {
        observations: None,
        nodes: arr(v, "/nodes")
            .iter()
            .map(|n| Node {
                uid: s(n, "/uid").unwrap_or_default(),
                group: s(n, "/group"),
                version: s(n, "/version").unwrap_or_default(),
                kind: s(n, "/kind").unwrap_or_default(),
                namespace: s(n, "/namespace"),
                name: s(n, "/name").unwrap_or_default(),
                parents: arr(n, "/parentRefs")
                    .iter()
                    .filter_map(|p| s(p, "/uid"))
                    .collect(),
                health: s(n, "/health/status").map(|status| Health {
                    status,
                    message: s(n, "/health/message"),
                }),
                images: strings(n, "/images"),
                info: arr(n, "/info")
                    .iter()
                    .map(|x| InfoItem {
                        name: s(x, "/name").unwrap_or_default(),
                        value: s(x, "/value").unwrap_or_default(),
                    })
                    .collect(),
                created_at: s(n, "/createdAt"),
            })
            .collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventObject {
    pub kind: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArgoCdEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub reason: String,
    pub message: String,
    pub count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<String>,
    pub object: EventObject,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// The most events one read returns.
pub const MAX_EVENTS: usize = 200;

/// `EventList` newest first (last seen, else the event time), at most
/// [`MAX_EVENTS`].
pub fn events(v: &Value) -> Vec<ArgoCdEvent> {
    let mut out: Vec<ArgoCdEvent> = arr(v, "/items")
        .iter()
        .map(|e| ArgoCdEvent {
            kind: s(e, "/type").unwrap_or_else(|| "Normal".into()),
            reason: s(e, "/reason").unwrap_or_default(),
            message: s(e, "/message").unwrap_or_default(),
            count: i(e, "/series/count")
                .or_else(|| i(e, "/count"))
                .unwrap_or(1),
            first_seen: s(e, "/firstTimestamp").or_else(|| s(e, "/eventTime")),
            last_seen: s(e, "/series/lastObservedTime")
                .or_else(|| s(e, "/lastTimestamp"))
                .or_else(|| s(e, "/eventTime")),
            object: EventObject {
                kind: s(e, "/involvedObject/kind").unwrap_or_default(),
                name: s(e, "/involvedObject/name").unwrap_or_default(),
                namespace: s(e, "/involvedObject/namespace"),
            },
            source: s(e, "/source/component").or_else(|| s(e, "/reportingComponent")),
        })
        .collect();
    // Event times may have a fractional second while legacy timestamps omit it.
    out.sort_by_cached_key(|e| {
        std::cmp::Reverse(
            e.last_seen
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()),
        )
    });
    out.truncate(MAX_EVENTS);
    out
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArgoCdDiffItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub name: String,
    pub modified: bool,
    pub hook: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desired: Option<String>,
}

/// `managed-resources`: modified first, then by kind and name. Argo CD
/// sends an absent side as `"null"`.
pub fn diff(v: &Value, modified_only: bool) -> Vec<ArgoCdDiffItem> {
    let state = |r: &Value, ptr: &str| s(r, ptr).filter(|x| x != "null");
    let mut out: Vec<ArgoCdDiffItem> = arr(v, "/items")
        .iter()
        .map(|r| ArgoCdDiffItem {
            group: s(r, "/group"),
            kind: s(r, "/kind").unwrap_or_default(),
            namespace: s(r, "/namespace"),
            name: s(r, "/name").unwrap_or_default(),
            modified: b(r, "/modified"),
            hook: b(r, "/hook"),
            live: state(r, "/normalizedLiveState").or_else(|| state(r, "/liveState")),
            desired: state(r, "/predictedLiveState").or_else(|| state(r, "/targetState")),
        })
        .filter(|d| d.modified || !modified_only)
        .collect();
    out.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArgoCdManifests {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_type: Option<String>,
    pub manifests: Vec<String>,
}

pub fn manifests(v: &Value) -> ArgoCdManifests {
    ArgoCdManifests {
        revision: s(v, "/revision"),
        source_type: s(v, "/sourceType"),
        manifests: strings(v, "/manifests"),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LogLine {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pod: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArgoCdLogs {
    pub lines: Vec<LogLine>,
    pub truncated: bool,
}

/// The log stream's newline-delimited `{"result": logEntry}` /
/// `{"error": …}` records, each line redacted; `last` entries carry no text.
pub fn logs(body: &[u8], tail: usize) -> AResult<ArgoCdLogs> {
    let mut ring: std::collections::VecDeque<(Option<String>, Option<String>, String)> =
        std::collections::VecDeque::with_capacity(tail.min(4096));
    let mut truncated = false;
    for raw in body.split(|c| *c == b'\n').filter(|l| !l.is_empty()) {
        let Ok(rec) = serde_json::from_slice::<Value>(raw) else {
            continue;
        };
        if let Some(msg) = s(&rec, "/error/message") {
            return Err(crate::client::ArgoError::Upstream(format!(
                "Argo CD could not read the log: {msg}"
            )));
        }
        let Some(e) = rec.get("result") else { continue };
        if b(e, "/last") {
            continue;
        }
        if tail == 0 {
            truncated = true;
            continue;
        }
        if ring.len() == tail {
            ring.pop_front();
            truncated = true;
        }
        ring.push_back((
            s(e, "/podName"),
            s(e, "/timeStampStr").or_else(|| s(e, "/timeStamp")),
            e.get("content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ));
    }
    let lines = ring
        .into_iter()
        .map(|(pod, time, content)| LogLine {
            pod,
            time,
            text: otto_core::redact::redact_data_text(&content).value,
        })
        .collect();
    Ok(ArgoCdLogs { lines, truncated })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActionInfo {
    pub name: String,
    pub disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArgoCdRollout {
    pub namespace: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_message: Option<String>,
    pub strategy: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub paused: bool,
    pub aborted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stable_rs: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_rs: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replicas: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_weight: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analysis: Option<String>,
    pub actions: Vec<ActionInfo>,
}

/// A live Rollout object (argoproj.io/v1alpha1) as a status row.
pub fn rollout(node: &Node, live: &Value, actions: &Value) -> ArgoCdRollout {
    let strategy = if live.pointer("/spec/strategy/canary").is_some() {
        "canary"
    } else if live.pointer("/spec/strategy/blueGreen").is_some() {
        "blue_green"
    } else {
        "other"
    };
    ArgoCdRollout {
        namespace: node.namespace.clone().unwrap_or_default(),
        name: node.name.clone(),
        health: node.health.as_ref().map(|h| h.status.clone()),
        health_message: node.health.as_ref().and_then(|h| h.message.clone()),
        strategy,
        phase: s(live, "/status/phase"),
        message: s(live, "/status/message"),
        paused: !arr(live, "/status/pauseConditions").is_empty() || b(live, "/spec/paused"),
        aborted: b(live, "/status/abort"),
        step: i(live, "/status/currentStepIndex"),
        steps: live
            .pointer("/spec/strategy/canary/steps")
            .and_then(Value::as_array)
            .map(|x| x.len() as i64),
        stable_rs: s(live, "/status/stableRS"),
        current_rs: s(live, "/status/currentPodHash"),
        replicas: i(live, "/status/replicas"),
        ready: i(live, "/status/readyReplicas"),
        updated: i(live, "/status/updatedReplicas"),
        available: i(live, "/status/availableReplicas"),
        weight: i(live, "/status/canary/weights/canary/weight"),
        next_weight: i(live, "/status/currentStepIndex")
            .and_then(|idx| usize::try_from(idx).ok())
            .and_then(|idx| arr(live, "/spec/strategy/canary/steps").get(idx.saturating_add(1)..))
            .and_then(|steps| steps.iter().find_map(|step| i(step, "/setWeight"))),
        analysis: s(live, "/status/canary/currentStepAnalysisRunStatus/name")
            .or_else(|| {
                s(
                    live,
                    "/status/canary/currentBackgroundAnalysisRunStatus/name",
                )
            })
            .or_else(|| s(live, "/status/blueGreen/prePromotionAnalysisRunStatus/name")),
        actions: arr(actions, "/actions")
            .iter()
            .map(|a| ActionInfo {
                name: s(a, "/name").unwrap_or_default(),
                disabled: b(a, "/disabled"),
            })
            .collect(),
    }
}

/// The most Rollouts one read looks at.
pub const MAX_ROLLOUTS: usize = 20;

/// Every Rollout of the tree, read live with its actions (in parallel). A
/// Rollout whose read fails stays listed with the reason as `message`.
pub async fn rollouts(
    c: &ArgoClient,
    app: &str,
    ns_query: &[(&str, String)],
) -> AResult<Vec<ArgoCdRollout>> {
    let t = tree(
        &c.get(
            &["api", "v1", "applications", app, "resource-tree"],
            ns_query,
        )
        .await?,
    );
    let nodes: Vec<Node> = t
        .nodes
        .into_iter()
        .filter(|n| n.kind == "Rollout" && n.group.as_deref() == Some("argoproj.io"))
        .take(MAX_ROLLOUTS)
        .collect();
    let reads = nodes.iter().map(|n| async move {
        let mut q = ns_query.to_vec();
        q.extend([
            ("namespace", n.namespace.clone().unwrap_or_default()),
            ("resourceName", n.name.clone()),
            ("group", "argoproj.io".to_string()),
            ("kind", "Rollout".to_string()),
            ("version", n.version.clone()),
        ]);
        let (one, acts) = (
            ["api", "v1", "applications", app, "resource"],
            ["api", "v1", "applications", app, "resource", "actions"],
        );
        let (live, actions) = tokio::join!(c.get(&one, &q), c.get(&acts, &q));
        match live.and_then(|r| {
            serde_json::from_str::<Value>(r.get("manifest").and_then(Value::as_str).unwrap_or("{}"))
                .map_err(|e| {
                    crate::client::ArgoError::Upstream(format!(
                        "the Rollout's manifest is not JSON ({e})"
                    ))
                })
        }) {
            Ok(obj) => rollout(n, &obj, &actions.unwrap_or_default()),
            Err(e) => {
                let mut r = rollout(n, &Value::Null, &Value::Null);
                r.message = Some(e.message().to_string());
                r
            }
        }
    });
    Ok(join_all(reads).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repeated_events_use_the_series_time_and_count() {
        let rows = events(&json!({"items":[{"eventTime":"2026-01-01T00:00:00Z",
            "series":{"count":7,"lastObservedTime":"2026-01-01T01:00:00Z"}}]}));
        assert_eq!(rows[0].count, 7);
        assert_eq!(rows[0].last_seen.as_deref(), Some("2026-01-01T01:00:00Z"));
        assert_eq!(rows[0].first_seen.as_deref(), Some("2026-01-01T00:00:00Z"));
    }

    #[test]
    fn events_sort_chronologically_before_capping() {
        let rows = events(
            &json!({"items":[{"reason":"first","lastTimestamp":"2026-01-01T00:00:00Z"},
            {"reason":"next","eventTime":"2026-01-01T00:00:00.2Z"}]}),
        );
        assert_eq!(rows[0].reason, "next");
    }

    #[test]
    fn null_automated_policy_is_manual() {
        for (policy, enabled) in [
            (Value::Null, false),
            (json!({}), true),
            (json!({"enabled":false}), false),
        ] {
            let row = app_row(&json!({"spec":{"syncPolicy":{"automated":policy}}}));
            assert_eq!(row.auto_sync, enabled);
        }
    }

    #[test]
    fn multi_source_operation_prefers_resolved_revision() {
        let detail = app_detail(&json!({"status":{"operationState":{"phase":"Succeeded",
            "syncResult":{"revisions":["abc123","v2"]},"operation":{"sync":{"revisions":["main","v2"]}}}}}));
        assert_eq!(
            detail.last_operation.unwrap().revision.as_deref(),
            Some("abc123")
        );
    }

    #[test]
    fn empty_single_source_does_not_hide_sources() {
        let detail = app_detail(
            &json!({"spec":{"source":null,"sources":[{"repoURL":"charts"}]},
            "status":{"history":[{"id":1,"source":{},"sources":[{"repoURL":"charts"}]}]}}),
        );
        assert_eq!(detail.app.repo.as_deref(), Some("charts"));
        assert_eq!(
            detail.history[0].source.as_ref().unwrap().repo.as_deref(),
            Some("charts")
        );
    }

    #[test]
    fn logs_tail_ring_handles_zero_truncation_and_keeps_latest_only() {
        let mut body = String::new();
        for i in 0..500 {
            body.push_str(&format!(
                "{{\"result\":{{\"podName\":\"web-0\",\"content\":\"line-{i}\"}}}}\n"
            ));
        }
        let zero = logs(body.as_bytes(), 0).unwrap();
        assert!(zero.lines.is_empty());
        assert!(zero.truncated);

        let last3 = logs(body.as_bytes(), 3).unwrap();
        assert!(last3.truncated);
        assert_eq!(last3.lines.len(), 3);
        assert_eq!(last3.lines[0].text, "line-497");
        assert_eq!(last3.lines[2].text, "line-499");
    }
}
