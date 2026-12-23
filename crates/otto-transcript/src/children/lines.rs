//! What one line of a child's own transcript says about its turn.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use super::ChildFamily;
use crate::turn::{parse_ts, INTERRUPTED};

/// The child's turn is open (or closed) as of this line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Said {
    pub open: bool,
    pub at: Option<SystemTime>,
}

pub(super) fn has(line: &[u8], needle: &str) -> bool {
    memchr::memmem::find(line, needle.as_bytes()).is_some()
}

/// None for a line that says nothing about the turn (bookkeeping, a partial or
/// unknown record).
pub(super) fn said(family: ChildFamily, line: &[u8]) -> Option<Said> {
    // Rollouts are mostly item lines; only these three are about the turn.
    if family == ChildFamily::Codex
        && !["task_started", "task_complete", "turn_aborted"]
            .iter()
            .any(|m| has(line, m))
    {
        return None;
    }
    let v: Value = serde_json::from_slice(line).ok()?;
    let (open, ts) = match family {
        ChildFamily::Claude => (claude(&v)?, &v["timestamp"]),
        ChildFamily::Codex => (codex(&v)?, &v["timestamp"]),
        ChildFamily::Agy => (agy(&v)?, &v["created_at"]),
        ChildFamily::Grok => (grok(&v)?, &v["ts"]),
    };
    let at = ts.as_str().and_then(parse_ts);
    Some(Said { open, at })
}

/// A prompt, a tool call or a tool result keeps the turn open. It ends with the
/// closing text, an API error or an interrupt.
fn claude(v: &Value) -> Option<bool> {
    let content = &v["message"]["content"];
    let texts = || {
        content
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "text")
    };
    match v["type"].as_str()? {
        "user" => {
            let cut = |t: &Value| t.as_str().is_some_and(|t| t.starts_with(INTERRUPTED));
            Some(!(cut(content) || texts().any(|b| cut(&b["text"]))))
        }
        "assistant" => {
            // The last message is written block by block, each line with the
            // same stop reason: its thinking comes seconds before its text.
            let ended = v["message"]["stop_reason"] == "end_turn" && texts().next().is_some();
            Some(!ended && v["isApiErrorMessage"] != true)
        }
        _ => None,
    }
}

fn codex(v: &Value) -> Option<bool> {
    if v["type"] != "event_msg" {
        return None;
    }
    match v["payload"]["type"].as_str()? {
        "task_started" => Some(true),
        "task_complete" | "turn_aborted" => Some(false),
        _ => None,
    }
}

/// Every step keeps the turn open except the answer that calls no tool.
fn agy(v: &Value) -> Option<bool> {
    let status = v["status"].as_str()?;
    if status == "CANCELED" {
        return Some(false);
    }
    match v["type"].as_str()? {
        "PLANNER_RESPONSE" => {
            let calls = v["tool_calls"].as_array().is_some_and(|c| !c.is_empty());
            Some(calls || status != "DONE")
        }
        // Written after a finished turn too.
        "CHECKPOINT" | "ERROR_MESSAGE" => None,
        _ => Some(true),
    }
}

/// What an agent of agy left running in the background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Task {
    Command,
    /// Over the first time it speaks.
    Timer,
    /// Speaks again and again.
    Cron,
}

/// Whether a step of time `at` (whole seconds) is of the process that started at
/// `since`.
pub(super) fn written_since(at: SystemTime, since: SystemTime) -> bool {
    at + Duration::from_secs(1) > since
}

/// Follows a child's background commands and timers through one line of its
/// transcript. agy ends the child's turn while one runs ("Waiting for the
/// build") and wakes the child when it is over. `tasks`: the ones that run,
/// by id. One started before `since`, the start of the process, is gone with the
/// earlier process.
pub(super) fn agy_tasks(line: &[u8], since: SystemTime, tasks: &mut BTreeMap<String, Task>) {
    const STARTED: &str = "with task id: ";
    let ends = !tasks.is_empty();
    if !(has(line, STARTED) || ends && (has(line, "task-") || has(line, "CANCELED"))) {
        return;
    }
    let Ok(v) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    let text = v["content"].as_str().unwrap_or_default();
    match v["status"].as_str() {
        Some("RUNNING") => {
            let at = v["created_at"].as_str().and_then(parse_ts);
            if at.is_some_and(|at| !written_since(at, since)) {
                return;
            }
            let id = text.split_once(STARTED).map(|(_, rest)| rest);
            if let Some(id) = id.and_then(|rest| rest.split_whitespace().next()) {
                let task = if text.contains("Task Description: Timer:") {
                    Task::Timer
                } else if text.contains("Task Description: Cron:") {
                    Task::Cron
                } else {
                    // It speaks to report progress.
                    Task::Command
                };
                tasks.insert(id.to_string(), task);
            }
        }
        // The child was interrupted.
        Some("CANCELED") => tasks.clear(),
        _ => tasks.retain(|id, task| {
            let says = |what: String| text.contains(&what);
            let over = says(format!("Task id \"{id}\" finished"))
                || says(format!("Task id \"{id}\" was cancel"))
                || says(format!("{id} cancelled"))
                || says(format!("{id}\" cancelled"))
                || (*task == Task::Timer && says(format!("sender={id} ")));
            !over
        }),
    }
}

fn grok(v: &Value) -> Option<bool> {
    match v["type"].as_str()? {
        "turn_started" => Some(true),
        "turn_ended" => Some(false),
        _ => None,
    }
}

/// The thread a Codex rollout line says this thread started, wrote to or heard
/// from.
pub(super) fn codex_agent(line: &[u8]) -> Option<String> {
    if !has(line, "\"SubAgentActivity\"") {
        return None;
    }
    let v: Value = serde_json::from_slice(line).ok()?;
    let item = &v["payload"]["item"];
    (item["type"] == "SubAgentActivity")
        .then(|| item["agent_thread_id"].as_str().map(str::to_string))?
}

/// A line of the parent's transcript about stopping a task.
pub(super) enum StopLine {
    /// The call: its tool id and the task it names.
    Call(String, String),
    /// The task was stopped: the ids it goes by, and the call it answers.
    Done {
        call: Option<String>,
        task: String,
        at: Option<SystemTime>,
    },
}

pub(super) fn claude_stop(line: &[u8]) -> Option<StopLine> {
    if !has(line, "TaskStop") && !has(line, "Successfully stopped task") {
        return None;
    }
    let v: Value = serde_json::from_slice(line).ok()?;
    let blocks = || v["message"]["content"].as_array().into_iter().flatten();
    let result = &v["toolUseResult"];
    if result["message"]
        .as_str()
        .is_some_and(|m| m.starts_with("Successfully stopped task"))
    {
        let call = blocks().find_map(|b| b["tool_use_id"].as_str());
        return Some(StopLine::Done {
            call: call.map(str::to_string),
            task: result["task_id"].as_str()?.to_string(),
            at: v["timestamp"].as_str().and_then(parse_ts),
        });
    }
    let call = blocks().find(|b| b["type"] == "tool_use" && b["name"] == "TaskStop")?;
    Some(StopLine::Call(
        call["id"].as_str()?.to_string(),
        call["input"]["task_id"].as_str()?.to_string(),
    ))
}
