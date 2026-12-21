//! The one "what is this agent doing right now" projection: a turn's timeline
//! items → a [`LiveLine`]. Pure (no runtime state), so Thread Flows, Workflows
//! and tests share it.
//!
//! Rules: the newest OPEN item wins ("Editing src/x.rs", "Running cargo test",
//! "Reading docs/a.md", "Searching for …", "Waiting for approval",
//! "Thinking"); else the newest finished tool call of the turn ("Ran cargo
//! test · exit 1"); else "Thinking" while the turn runs. `last_message` is
//! the newest top-level assistant message.
//!
//! Providers: Claude and Codex map every tool onto `file_change` /
//! `command_execution` / `dynamic_tool` / `web_search` / `subagent` items, so
//! both get the full line (Codex wraps commands in `zsh -lc '…'`, unwrapped
//! here). ACP agents (Gemini, Grok, opencode, …) and Pi yield whatever items
//! their driver emits — usually a tool title with no exit code — so their
//! line is coarser. PTY sessions have no items at all: they keep the turn
//! oracle's phase line (`otto_agent_run::turn_oracle::phase_line`).
//!
//! Secrets: every text goes through `otto_core::redact::redact_text` (the
//! redaction the transcript digest applies), and only a tool call's SUBJECT
//! (a path, a command, a query) is shown — never its output, its input JSON,
//! or an MCP tool's arguments. Every cut is on a char boundary.

use otto_core::agent_runtime::{
    LiveLine, LiveToolKind, TurnItem, TurnItemKind, TurnItemStatus, LIVE_COMMAND_MAX,
    LIVE_MESSAGE_MAX,
};
use serde_json::Value;

/// The longest path or query shown, in characters.
const SUBJECT_MAX: usize = LIVE_COMMAND_MAX;

/// The live line of one turn's (or several turns') `items`. `cwd` makes
/// paths relative; `turn_running` says whether a turn is still going (an
/// idle gap between tool calls then reads "Thinking"). `None` when there is
/// nothing to show (no items).
pub fn project<'a>(
    items: impl IntoIterator<Item = &'a TurnItem>,
    cwd: &str,
    turn_running: bool,
) -> Option<LiveLine> {
    let cwd = cwd.trim_end_matches('/');
    let mut any = false;
    let mut open: Option<&TurnItem> = None;
    let mut done: Option<&TurnItem> = None;
    let mut message: Option<&TurnItem> = None;
    let mut last_at = None;
    let newer = |slot: &Option<&TurnItem>, item: &TurnItem| {
        slot.is_none_or(|cur: &TurnItem| item.ordinal > cur.ordinal)
    };
    for item in items {
        any = true;
        last_at = last_at.max(Some(item.updated_at));
        if is_open(item) && describe(item, cwd, true).is_some() && newer(&open, item) {
            open = Some(item);
        }
        if !is_open(item) && is_tool(item) && newer(&done, item) {
            done = Some(item);
        }
        if let TurnItemKind::AssistantMessage { text, .. } = &item.kind {
            if item.parent_item_id.is_none() && !text.trim().is_empty() && newer(&message, item) {
                message = Some(item);
            }
        }
    }
    if !any {
        return None;
    }
    let last_message = message.and_then(|m| match &m.kind {
        TurnItemKind::AssistantMessage { text, .. } => Some(bounded(text, LIVE_MESSAGE_MAX)),
        _ => None,
    });
    let described = open
        .and_then(|i| describe(i, cwd, true))
        .or_else(|| done.and_then(|i| describe(i, cwd, false)));
    let (kind, activity, detail) = match described {
        Some(d) => d,
        None if turn_running => (LiveToolKind::Thinking, "Thinking".to_string(), None),
        None if last_message.is_some() => (LiveToolKind::Message, "Replied".to_string(), None),
        None => return None,
    };
    Some(LiveLine {
        activity,
        detail,
        last_message,
        last_activity_at: last_at,
        tool_kind: Some(kind),
    })
}

/// Still running: an open status, or text still streaming.
fn is_open(item: &TurnItem) -> bool {
    match &item.kind {
        TurnItemKind::Reasoning { streaming, .. }
        | TurnItemKind::AssistantMessage { streaming, .. } => *streaming,
        _ => item.status.is_open(),
    }
}

fn is_tool(item: &TurnItem) -> bool {
    matches!(
        item.kind,
        TurnItemKind::FileChange { .. }
            | TurnItemKind::CommandExecution { .. }
            | TurnItemKind::DynamicTool { .. }
            | TurnItemKind::WebSearch { .. }
            | TurnItemKind::Subagent { .. }
    )
}

/// `(kind, activity, detail)` of one item, worded as running (`open`) or done.
fn describe(
    item: &TurnItem,
    cwd: &str,
    open: bool,
) -> Option<(LiveToolKind, String, Option<String>)> {
    let verb = |running: &str, finished: &str| if open { running } else { finished }.to_string();
    let with = |kind, verb: String, subject: Option<String>| {
        let activity = match &subject {
            Some(s) => format!("{verb} {s}"),
            None => verb,
        };
        Some((kind, activity, subject))
    };
    match &item.kind {
        TurnItemKind::FileChange { file_name, .. } => with(
            LiveToolKind::Edit,
            verb("Editing", "Edited"),
            Some(bounded(&relative(file_name, cwd), SUBJECT_MAX)),
        ),
        TurnItemKind::CommandExecution {
            input, exit_code, ..
        } => {
            let cmd = command(input, cwd);
            let mut line = with(LiveToolKind::Command, verb("Running", "Ran"), Some(cmd))?;
            if !open {
                match exit_code {
                    Some(code) => line.1.push_str(&format!(" · exit {code}")),
                    None if item.status == TurnItemStatus::Failed => line.1.push_str(" · failed"),
                    None => {}
                }
            }
            Some(line)
        }
        TurnItemKind::DynamicTool {
            tool_name, input, ..
        } => tool(tool_name, input, cwd, open),
        TurnItemKind::WebSearch { patterns } => {
            let target = patterns.first().map(|p| bounded(p, SUBJECT_MAX));
            let url = target.as_deref().is_some_and(|t| t.starts_with("http"));
            let verb = match (url, open) {
                (true, true) => "Fetching",
                (true, false) => "Fetched",
                (false, true) => "Searching the web for",
                (false, false) => "Searched the web for",
            };
            with(LiveToolKind::Web, verb.to_string(), target)
        }
        TurnItemKind::Subagent {
            description,
            subagent_type,
            ..
        } => {
            let what = description
                .as_deref()
                .or(subagent_type.as_deref())
                .map(|d| bounded(d, SUBJECT_MAX));
            with(
                LiveToolKind::Subagent,
                verb("Running sub-agent:", "Sub-agent finished:"),
                what,
            )
        }
        TurnItemKind::ApprovalRequest { prompt, .. } if open => Some((
            LiveToolKind::Approval,
            "Waiting for approval".to_string(),
            prompt.as_deref().map(|p| bounded(p, SUBJECT_MAX)),
        )),
        TurnItemKind::Reasoning { .. } if open => {
            Some((LiveToolKind::Thinking, "Thinking".to_string(), None))
        }
        TurnItemKind::AssistantMessage { .. } if open => {
            Some((LiveToolKind::Message, "Writing a reply".to_string(), None))
        }
        _ => None,
    }
}

/// A dynamic tool by name: Claude's Read/Grep/Glob/LS/TodoWrite, Codex's
/// `view_image`, any MCP tool (`mcp__server__tool` / `server.tool`).
fn tool(
    name: &str,
    input: &Value,
    cwd: &str,
    open: bool,
) -> Option<(LiveToolKind, String, Option<String>)> {
    let key: String = name
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect();
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| input.get(*k).and_then(Value::as_str))
            .filter(|s| !s.trim().is_empty())
    };
    let pick =
        |running: &'static str, finished: &'static str| if open { running } else { finished };
    let (kind, verb, subject) = match key.as_str() {
        "read" | "ls" | "viewimage" | "notebookread" => (
            LiveToolKind::Read,
            pick("Reading", "Read"),
            field(&["file_path", "path", "notebook_path"])
                .map(|p| bounded(&relative(p, cwd), SUBJECT_MAX)),
        ),
        "grep" | "glob" | "search" | "find" => (
            LiveToolKind::Search,
            pick("Searching for", "Searched for"),
            field(&["pattern", "query"]).map(|p| bounded(p, SUBJECT_MAX)),
        ),
        "todowrite" | "updateplan" => {
            let v = pick("Updating the plan", "Updated the plan");
            return Some((LiveToolKind::Tool, v.to_string(), None));
        }
        // Arguments of other tools may carry data: only the name is shown.
        _ => {
            let shown = name
                .strip_prefix("mcp__")
                .map_or_else(|| name.to_string(), |n| n.replace("__", "."));
            let shown = bounded(&shown, 80);
            let v = if open { "Using" } else { "Used" };
            return Some((LiveToolKind::Tool, format!("{v} {shown}"), None));
        }
    };
    let activity = match &subject {
        Some(s) => format!("{verb} {s}"),
        None => match kind {
            LiveToolKind::Read => if open { "Reading files" } else { "Read files" }.to_string(),
            _ => if open { "Searching" } else { "Searched" }.to_string(),
        },
    };
    Some((kind, activity, subject))
}

/// `path` relative to `cwd` when it lies inside it.
fn relative(path: &str, cwd: &str) -> String {
    if cwd.is_empty() {
        return path.to_string();
    }
    match path.strip_prefix(cwd) {
        Some("") => ".".to_string(),
        Some(rest) if rest.starts_with('/') => rest.trim_start_matches('/').to_string(),
        _ => path.to_string(),
    }
}

/// A command as the agent meant it: a shell wrapper (`/bin/zsh -lc '…'`)
/// unwrapped, the working directory dropped from paths, redacted, ≤ 120 chars.
fn command(input: &str, cwd: &str) -> String {
    let mut cmd = unwrap_shell(input.trim()).to_string();
    if !cwd.is_empty() {
        cmd = cmd.replace(&format!("{cwd}/"), "");
    }
    bounded(&cmd, LIVE_COMMAND_MAX)
}

fn unwrap_shell(cmd: &str) -> &str {
    for flag in [" -lc ", " -c "] {
        let Some(at) = cmd.find(flag) else { continue };
        let shell = &cmd[..at];
        let name = shell.rsplit('/').next().unwrap_or(shell);
        if matches!(name, "bash" | "zsh" | "sh" | "dash" | "fish") {
            let rest = cmd[at + flag.len()..].trim();
            for q in ['\'', '"'] {
                if let Some(inner) = rest.strip_prefix(q).and_then(|r| r.strip_suffix(q)) {
                    return inner.trim();
                }
            }
            return rest;
        }
    }
    cmd
}

/// Whitespace-collapsed, redacted and cut to `max` characters (with `…`).
/// Clipped generously BEFORE redacting (a whole log can be one message) and
/// again after, so a secret straddling the first cut is still caught whole.
pub fn bounded(text: &str, max: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let rough = cut(&collapsed, max.saturating_mul(4));
    let clean = otto_core::redact::redact_text(&rough).value;
    cut(&clean, max)
}

/// `s` cut to at most `max` characters, ending in `…` when cut.
fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        None => s.to_string(),
        Some(_) => {
            let keep = max.saturating_sub(1);
            let end = s.char_indices().nth(keep).map_or(s.len(), |(i, _)| i);
            format!("{}…", &s[..end])
        }
    }
}

#[cfg(test)]
#[path = "live_line_tests.rs"]
mod tests;
