//! The queue and the agents (the "Queue 3 · Agents 4/5 online" strip).

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{JResult, JenkinsClient};

/// How long a queue / agents answer is shared (the strip ticks every 15 s
/// per window; the popover and the strip often ask together).
const STATUS_TTL: Duration = Duration::from_secs(5);

/// One waiting item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueItem {
    pub id: u64,
    /// The job's display name.
    pub task: String,
    /// Jenkins' reason, e.g. "Waiting for next available executor on ‘linux’".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub blocked: bool,
    pub stuck: bool,
    /// Epoch milliseconds.
    pub in_queue_since: i64,
}

fn item(v: &Value) -> QueueItem {
    QueueItem {
        id: v.get("id").and_then(Value::as_u64).unwrap_or_default(),
        task: v
            .pointer("/task/name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        why: v.get("why").and_then(Value::as_str).map(str::to_string),
        blocked: v.get("blocked").and_then(Value::as_bool).unwrap_or(false),
        stuck: v.get("stuck").and_then(Value::as_bool).unwrap_or(false),
        in_queue_since: v
            .get("inQueueSince")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
    }
}

/// Minimal count of waiting queue items (for the strip while the popover is closed).
pub async fn queue_count(c: &JenkinsClient) -> JResult<usize> {
    let v: Value = c
        .get_json_shared("queue/api/json?tree=items[id]", STATUS_TTL)
        .await?;
    Ok(v.get("items").and_then(Value::as_array).map_or(0, Vec::len))
}

/// Everything waiting in the build queue.
pub async fn queue(c: &JenkinsClient) -> JResult<Vec<QueueItem>> {
    let v: Value = c
        .get_json_shared(
            "queue/api/json?tree=items[id,why,blocked,stuck,inQueueSince,task[name]]",
            STATUS_TTL,
        )
        .await?;
    Ok(v.get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(item)
        .collect())
}

/// A queue item after a trigger: still waiting, or the build it became.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueState {
    #[serde(flatten)]
    pub item: QueueItem,
    pub cancelled: bool,
    /// The build number once an executor took it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_number: Option<u64>,
}

/// `queue/item/<id>` (the `Location` a trigger answered with).
pub async fn queue_item(c: &JenkinsClient, id: u64) -> JResult<QueueState> {
    let v: Value = c
        .get_json(&format!(
            "queue/item/{id}/api/json?tree=id,why,blocked,stuck,inQueueSince,cancelled,task[name],executable[number]"
        ))
        .await?;
    Ok(QueueState {
        item: item(&v),
        cancelled: v.get("cancelled").and_then(Value::as_bool).unwrap_or(false),
        build_number: v.pointer("/executable/number").and_then(Value::as_u64),
    })
}

/// One node (the built-in node included).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Agent {
    pub name: String,
    pub offline: bool,
    pub temporarily_offline: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offline_reason: Option<String>,
    pub executors: u64,
    pub idle: bool,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Agents {
    pub busy_executors: u64,
    pub total_executors: u64,
    pub agents: Vec<Agent>,
    /// Builds paused on input (read in the same request; the status route
    /// answers it at its top level).
    #[serde(skip)]
    pub waiting_input: Vec<crate::inputs::WaitingBuild>,
}

/// Minimal executor & online-agent counts (for the strip while the popover is closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentsCounts {
    pub busy_executors: u64,
    pub total_executors: u64,
    pub online: usize,
    pub total: usize,
}

/// [`agents_counts`] plus the builds paused on input, from the same request.
pub type CountsAndWaiting = (AgentsCounts, Vec<crate::inputs::WaitingBuild>);

/// Count-only projection of agents (`offline` flags + executor totals, no labels/reasons).
pub async fn agents_counts(c: &JenkinsClient) -> JResult<CountsAndWaiting> {
    let v: Value = c
        .get_json_shared(
            &format!(
                "computer/api/json?tree=busyExecutors,totalExecutors,computer[offline,{}]",
                crate::inputs::WAITING_TREE
            ),
            STATUS_TTL,
        )
        .await?;
    let computers = v
        .get("computer")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let total = computers.len();
    let online = computers
        .iter()
        .filter(|n| !n.get("offline").and_then(Value::as_bool).unwrap_or(false))
        .count();
    Ok((
        AgentsCounts {
            busy_executors: v
                .get("busyExecutors")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            total_executors: v
                .get("totalExecutors")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            online,
            total,
        },
        crate::inputs::waiting_from_computers(c.base(), &v),
    ))
}

/// All nodes with their state and labels.
pub async fn agents(c: &JenkinsClient) -> JResult<Agents> {
    let v: Value = c
        .get_json_shared(
            &format!(
                "computer/api/json?tree=busyExecutors,totalExecutors,computer[displayName,offline,\
                 temporarilyOffline,offlineCauseReason,numExecutors,idle,assignedLabels[name],{}]",
                crate::inputs::WAITING_TREE
            ),
            STATUS_TTL,
        )
        .await?;
    let agents = v
        .get("computer")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|n| Agent {
            name: n
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            offline: n.get("offline").and_then(Value::as_bool).unwrap_or(false),
            temporarily_offline: n
                .get("temporarilyOffline")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            offline_reason: n
                .get("offlineCauseReason")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            executors: n
                .get("numExecutors")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            idle: n.get("idle").and_then(Value::as_bool).unwrap_or(false),
            labels: n
                .get("assignedLabels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|l| l.get("name").and_then(Value::as_str).map(str::to_string))
                .collect(),
        })
        .collect();
    Ok(Agents {
        waiting_input: crate::inputs::waiting_from_computers(c.base(), &v),
        busy_executors: v
            .get("busyExecutors")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        total_executors: v
            .get("totalExecutors")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        agents,
    })
}
