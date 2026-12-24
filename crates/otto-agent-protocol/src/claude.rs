//! Claude Code driver — the Claude Agent SDK's stream-json control protocol
//! over stdio, ported from T3 Code (`ClaudeAdapterV2.ts`, MIT, Copyright (c)
//! 2026 T3 Tools Inc.) to pure Rust without Node/npm:
//!
//! * argv: `--output-format stream-json --verbose --input-format stream-json`,
//!   `--permission-prompt-tool stdio`, `--permission-mode` per access mode,
//!   `--include-partial-messages`, `--model`, and `--session-id` / `--resume`.
//! * control protocol: `initialize`, `can_use_tool` → `PermissionResult`
//!   (dropping `setMode` suggestions), `interrupt`, `control_cancel_request`,
//!   and `set_permission_mode`.
//! * tools & subagents (`claude_tasks.rs`): Bash → `command_execution`,
//!   Edit/MultiEdit/Write/NotebookEdit → `file_change`, WebFetch/WebSearch →
//!   `web_search`, `Agent`/`Task` → `subagent` with `parent_tool_use_id` child
//!   routing, and `task_*` background tracking + auto-turn support.

use std::collections::HashMap;

use serde::Deserialize;

#[path = "claude_config.rs"]
mod config;
#[path = "claude_tasks.rs"]
pub(crate) mod tasks;

use otto_core::agent_runtime::{
    ApprovalDecision, ApprovalOption, BackgroundTask, PlanStep, PlanStepStatus, ProviderCommand,
    ProviderFailure, RequestKind, RuntimeAccessMode, RuntimePromptReq, RuntimeProvider,
    RuntimeRequestStatus, ThreadTokenUsage, TurnItem, TurnItemKind, TurnItemStatus,
    TurnTerminalStatus, TurnTokenUsage,
};
use serde_json::{json, Value};

use crate::driver::{
    item, restore_keeping_program, tool_error, DriverError, DriverEvent, DriverStep, LaunchContext,
    LaunchSpec, StructuredDriver, TaskStop,
};

/// Claude Code's switch for connecting MCP servers before the first request.
const MCP_NONBLOCKING: &str = "MCP_CONNECTION_NONBLOCKING";

/// `permissionModeForClaudeRuntimePolicy` (`ClaudeAdapterV2.ts:2573-2620`).
/// A request's whole input: fresh, read from the cache and written to it.
fn input_with_cache(usage: &Value) -> u64 {
    let n = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
    n("input_tokens")
        .saturating_add(n("cache_read_input_tokens"))
        .saturating_add(n("cache_creation_input_tokens"))
}

fn permission_mode(mode: RuntimeAccessMode) -> &'static str {
    match mode {
        RuntimeAccessMode::ApprovalRequired => "default",
        RuntimeAccessMode::AutoAcceptEdits => "acceptEdits",
        RuntimeAccessMode::FullAccess => "bypassPermissions",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolType {
    Command,
    FileChange,
    WebSearch,
    Dynamic,
}

/// The command an unsuggested Bash session rule is scoped to.
fn session_rule_command<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    (classify(tool).0 == ToolType::Command)
        .then(|| input.get("command").and_then(Value::as_str))
        .flatten()
        .map(str::trim)
        .filter(|c| !c.is_empty())
}

/// What "Allow for this session" actually allows: the CLI's own
/// suggestions, else this one Bash command, else every call of the tool.
fn session_allow_label(tool: &str, input: &Value, suggestions: &[Value]) -> String {
    let only_mode = suggestions
        .iter()
        .all(|s| s.get("type").and_then(Value::as_str) == Some("setMode"));
    if !only_mode {
        "Allow for this session".into()
    } else if session_rule_command(tool, input).is_some() {
        "Allow this command for this session".into()
    } else {
        format!("Allow all {tool} calls for this session")
    }
}

/// `classifyClaudeNativeTool` (`ClaudeAdapterV2.ts:2815-2860`).
/// Zero-allocation stack normalization (longest known native tool is 12 bytes).
fn classify(tool: &str) -> (ToolType, RequestKind) {
    let mut buf = [0u8; 16];
    let mut len = 0usize;
    for b in tool.bytes() {
        if matches!(b, b' ' | b'_' | b'-') {
            continue;
        }
        if len == buf.len() {
            return (ToolType::Dynamic, RequestKind::Command);
        }
        buf[len] = b.to_ascii_lowercase();
        len += 1;
    }
    match &buf[..len] {
        b"bash" => (ToolType::Command, RequestKind::Command),
        b"edit" | b"multiedit" | b"notebookedit" | b"write" => {
            (ToolType::FileChange, RequestKind::FileChange)
        }
        b"glob" | b"grep" | b"ls" | b"read" => (ToolType::Dynamic, RequestKind::FileRead),
        b"webfetch" | b"websearch" => (ToolType::WebSearch, RequestKind::Command),
        _ => (ToolType::Dynamic, RequestKind::Command),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum BlockKind {
    Text,
    Thinking,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Block {
    kind: BlockKind,
    item_id: String,
    message_id: String,
    text: String,
    started_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Tool {
    name: String,
    input: Value,
    output: Option<String>,
    images: Vec<otto_core::agent_runtime::ToolOutputImage>,
    error: Option<String>,
    status: TurnItemStatus,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Pending {
    cli_request_id: String,
    tool_name: String,
    input: Value,
    tool_use_id: Option<String>,
    suggestions: Vec<Value>,
}

/// Blocks as a map, or as the `[(index, block)]` pairs a holder snapshotted
/// by an earlier build carries.
fn blocks_compat<'de, D: serde::Deserializer<'de>>(d: D) -> Result<HashMap<u64, Block>, D::Error> {
    let v: Value = serde::Deserialize::deserialize(d)?;
    if v.is_array() {
        serde_json::from_value::<Vec<(u64, Block)>>(v).map(|p| p.into_iter().collect())
    } else {
        serde_json::from_value(v)
    }
    .map_err(serde::de::Error::custom)
}

/// What `ClaudeDriver::cost_total` holds when a turn ends.
#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
enum CostFrom {
    /// This process's own running total.
    #[default]
    Counted,
    /// What Otto recorded before the session was resumed.
    Carried,
    /// Nothing: a resumed session with no recorded total.
    Unknown,
}

/// Every field may be missing from a snapshot an older build wrote (a
/// deploy must never kill a live thread over a new field).
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ClaudeDriver {
    /// The factory's binary: kept across a restore, never snapshotted.
    #[serde(skip)]
    program: String,
    /// `--session-id` for a fresh thread (the resume key from the start).
    fresh_session_id: String,
    session_id: Option<String>,
    #[serde(default)]
    resumed: bool,
    /// Cache lifetime, context limit and copy asked for at launch.
    #[serde(skip)]
    tuning: otto_core::economy::Tuning,
    next_req: u64,
    init_req: Option<String>,
    turn_id: Option<String>,
    /// Streamed content blocks of the current message, by block index.
    #[serde(deserialize_with = "blocks_compat")]
    blocks: HashMap<u64, Block>,
    message_id: Option<String>,
    /// Only suppress the type of content actually emitted for a message.
    streamed: Vec<String>,
    streamed_thinking: Vec<String>,
    /// Recent root frame identifiers survive adoption. A repeated assistant
    /// frame or result must not open a new turn or end a subsequent prompt.
    recent_frames: std::collections::VecDeque<String>,
    /// Token deltas must not evict the result or assistant replay guard.
    recent_stream_frames: std::collections::VecDeque<String>,
    /// The root reply shown last, while nothing has followed it (a tool
    /// call, a new message): an `aborted_streaming` result cut it off.
    last_reply: Option<Block>,
    /// The last root message's `usage` and the model that wrote it: the
    /// context it filled (a turn's `result.usage` sums every request).
    last_usage: Option<(Option<String>, Value)>,
    /// The turn's requests so far (only its call counts), and the message of
    /// the newest one: a message arrives once per content block.
    #[serde(default)]
    calls: TurnTokenUsage,
    #[serde(default)]
    call_message: String,
    tools: HashMap<String, Tool>,
    pending: HashMap<String, Pending>,
    /// The model / effort this process runs (switched live, as the SDK's
    /// `setModel` / `applyFlagSettings`).
    model: Option<String>,
    effort: Option<String>,
    access: RuntimeAccessMode,
    /// Launched with `--allow-dangerously-skip-permissions` (full access).
    bypass_allowed: bool,
    delivery: Option<config::Delivery>,
    control: Option<(String, String, config::Change)>,
    /// Older holder checkpoints may still contain the previous concurrent
    /// controls. Continue to recognise their replies after an upgrade.
    /// Ids of in-flight `set_model` / `apply_flag_settings` /
    /// `set_permission_mode` requests.
    switches: Vec<String>,
    /// The in-flight `set_model` among `switches`: its refusal is reported
    /// as `MODEL_SWITCH_REFUSED` (the runtime rolls the thread back).
    #[serde(default)]
    model_switch: Option<String>,
    effort_switch: Option<String>,
    /// CLI tasks by task id (see `claude_tasks.rs`).
    tasks: HashMap<String, tasks::Task>,
    /// Subagent cards by their `Agent` / `Task` tool_use id.
    agents: HashMap<String, tasks::Agent>,
    /// Subagents' own tool calls by tool_use id.
    sub_tools: HashMap<String, tasks::SubTool>,
    /// Root tool calls that asked for `run_in_background`: (tool, label).
    bg_inputs: tasks::BgInputs,
    /// Task ids already finished (a late duplicate frame is ignored).
    finished: std::collections::VecDeque<String>,
    /// The background list last reported.
    reported_background: Vec<BackgroundTask>,
    /// The running `result.total_cost_usd`: a turn's cost is the difference.
    /// A resumed CLI goes on from the total the session had before.
    #[serde(default)]
    cost_total: f64,
    #[serde(default)]
    cost_from: CostFrom,
    /// The last prompt asked for plan mode (`set_permission_mode: plan`).
    #[serde(default)]
    plan: bool,
    /// Where Claude Code keeps this session's transcript (its `ai-title`).
    #[serde(default)]
    transcript: Option<std::path::PathBuf>,
    #[serde(default)]
    cwd: String,
    /// In-flight `stop_task` control requests: (request id, task id).
    #[serde(default)]
    task_stops: Vec<(String, String)>,
}

impl Default for ClaudeDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeDriver {
    pub fn new() -> Self {
        Self {
            program: "claude".into(),
            fresh_session_id: uuid::Uuid::new_v4().to_string(),
            session_id: None,
            resumed: false,
            tuning: Default::default(),
            next_req: 0,
            init_req: None,
            turn_id: None,
            blocks: HashMap::new(),
            message_id: None,
            streamed: Vec::new(),
            streamed_thinking: Vec::new(),
            recent_frames: Default::default(),
            recent_stream_frames: Default::default(),
            last_reply: None,
            last_usage: None,
            calls: TurnTokenUsage::default(),
            call_message: String::new(),
            tools: HashMap::new(),
            pending: HashMap::new(),
            model: None,
            effort: None,
            access: RuntimeAccessMode::default(),
            bypass_allowed: false,
            delivery: None,
            control: None,
            switches: Vec::new(),
            model_switch: None,
            effort_switch: None,
            tasks: HashMap::new(),
            agents: HashMap::new(),
            sub_tools: HashMap::new(),
            bg_inputs: HashMap::new(),
            finished: std::collections::VecDeque::new(),
            reported_background: Vec::new(),
            cost_total: 0.0,
            cost_from: CostFrom::default(),
            plan: false,
            transcript: None,
            cwd: String::new(),
            task_stops: Vec::new(),
        }
    }

    /// A driver for `program` instead of `claude` (tests: `otto-fake-claude`).
    pub fn with_program(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            ..Self::new()
        }
    }

    fn control_request(&mut self, request: Value) -> (String, String) {
        self.next_req += 1;
        let id = format!("otto-{}", self.next_req);
        let line = json!({"type":"control_request","request_id":id,"request":request}).to_string();
        (id, line)
    }

    fn control_success(request_id: &str, response: Value) -> String {
        json!({"type":"control_response","response":{"subtype":"success","request_id":request_id,"response":response}})
            .to_string()
    }

    fn turn(&self) -> String {
        self.turn_id.clone().unwrap_or_default()
    }

    /// `system` `api_retry`, `compact_boundary`, or `status: compacting`.
    fn is_retry_or_compaction(msg: &Value) -> bool {
        match msg.get("subtype").and_then(Value::as_str) {
            Some("api_retry" | "compact_boundary") => true,
            Some("status") => msg.get("status").and_then(Value::as_str) == Some("compacting"),
            _ => false,
        }
    }

    /// `mark`: the text's common start gets a cache entry of its own, which
    /// the next agent of the role reads. The CLI uses three of the four the
    /// API allows. A mark has to live as long as the CLI's own, so there is
    /// none unless Otto chose that lifetime.
    fn user_line(
        req: &RuntimePromptReq,
        mark: Option<otto_core::economy::CacheLifetime>,
    ) -> String {
        let mut content: Vec<Value> = req
            .images
            .iter()
            .map(|i| json!({"type": "image", "source": {"type": "base64", "media_type": i.mime, "data": i.data_base64}}))
            .collect();
        content.extend(req.files.iter().map(|f| {
            json!({"type": "document", "title": f.name, "source": {"type": "base64", "media_type": f.mime, "data": f.data_base64}})
        }));
        let shared = mark.zip(req.text.split_at_checked(req.shared_len));
        match shared.filter(|(_, (start, rest))| !start.trim().is_empty() && !rest.is_empty()) {
            Some((life, (start, rest))) => content.extend([
                json!({"type": "text", "text": start, "cache_control": {"type": "ephemeral", "ttl": life.word()}}),
                json!({"type": "text", "text": rest}),
            ]),
            None if !req.text.is_empty() => content.push(json!({"type": "text", "text": req.text})),
            None => {}
        }
        json!({
            "type": "user",
            "session_id": "",
            "message": {"role": "user", "content": content},
            "parent_tool_use_id": null,
        })
        .to_string()
    }

    fn block_item(&self, b: &Block, streaming: bool) -> TurnItem {
        let status = if streaming {
            TurnItemStatus::Running
        } else {
            TurnItemStatus::Completed
        };
        let kind = match b.kind {
            BlockKind::Text => TurnItemKind::AssistantMessage {
                message_id: b.message_id.clone(),
                text: b.text.clone(),
                streaming,
            },
            BlockKind::Thinking => TurnItemKind::Reasoning {
                text: b.text.clone(),
                streaming,
            },
        };
        let mut it = item(b.item_id.clone(), status, None, kind);
        it.started_at = Some(b.started_at);
        it
    }

    fn close_blocks(&mut self, step: &mut DriverStep) {
        let mut open: Vec<(u64, Block)> = self.blocks.drain().collect();
        open.sort_by_key(|(i, _)| *i);
        for (_, b) in open {
            self.emit_closed(step, b);
        }
    }

    /// A finished block; a reply's text is remembered as the last reply.
    fn emit_closed(&mut self, step: &mut DriverStep, b: Block) {
        if b.text.is_empty() {
            return;
        }
        step.push(DriverEvent::TurnItem(self.block_item(&b, false)));
        if b.kind == BlockKind::Text {
            self.last_reply = Some(b);
        }
    }

    /// A stopped turn's cut-off output reads as interrupted, not finished
    /// (T3 Code #34597): the blocks still streaming and, when the stream
    /// itself was aborted, the reply shown last.
    fn cut_off_blocks(&mut self, step: &mut DriverStep, aborted_streaming: bool) {
        let mut open: Vec<(u64, Block)> = self.blocks.drain().collect();
        open.sort_by_key(|(i, _)| *i);
        let last = self.last_reply.take();
        let mut cut_reply = false;
        for (_, b) in open.into_iter().filter(|(_, b)| !b.text.is_empty()) {
            cut_reply |= b.kind == BlockKind::Text;
            step.push(DriverEvent::TurnItem(self.interrupted_item(&b)));
        }
        if let Some(b) = last.filter(|_| aborted_streaming && !cut_reply) {
            step.push(DriverEvent::TurnItem(self.interrupted_item(&b)));
        }
    }

    fn interrupted_item(&self, b: &Block) -> TurnItem {
        let mut it = self.block_item(b, false);
        it.status = TurnItemStatus::Interrupted;
        it
    }

    fn on_stream_event_raw(
        &mut self,
        step: &mut DriverStep,
        ev_raw: &serde_json::value::RawValue,
        emit_deltas: bool,
    ) {
        #[derive(Deserialize)]
        struct StreamEv<'a> {
            #[serde(rename = "type", default, borrow)]
            kind: Option<std::borrow::Cow<'a, str>>,
            #[serde(default)]
            index: Option<u64>,
            #[serde(default, borrow)]
            delta: Option<&'a serde_json::value::RawValue>,
            #[serde(default, borrow)]
            content_block: Option<&'a serde_json::value::RawValue>,
            #[serde(default, borrow)]
            message: Option<&'a serde_json::value::RawValue>,
        }
        #[derive(Deserialize)]
        struct MsgStart<'a> {
            #[serde(default, borrow)]
            id: Option<std::borrow::Cow<'a, str>>,
        }
        #[derive(Deserialize)]
        struct ContentBlockStart<'a> {
            #[serde(rename = "type", default, borrow)]
            kind: Option<std::borrow::Cow<'a, str>>,
        }
        #[derive(Deserialize)]
        struct DeltaEv<'a> {
            #[serde(rename = "type", default, borrow)]
            kind: Option<std::borrow::Cow<'a, str>>,
            #[serde(default, borrow)]
            text: Option<std::borrow::Cow<'a, str>>,
            #[serde(default, borrow)]
            thinking: Option<std::borrow::Cow<'a, str>>,
        }
        let Ok(ev) = serde_json::from_str::<StreamEv<'_>>(ev_raw.get()) else {
            return;
        };
        // A trailing stop, ping or orphan delta has no output of its own.
        if matches!(
            ev.kind.as_deref(),
            Some("message_start" | "content_block_start")
        ) {
            self.open_auto_turn(step);
        }
        let index = ev.index.unwrap_or(0);
        match ev.kind.as_deref().unwrap_or_default() {
            "message_start" => {
                self.close_blocks(step);
                self.last_reply = None; // a new message followed it
                self.message_id = ev
                    .message
                    .and_then(|m| serde_json::from_str::<MsgStart<'_>>(m.get()).ok())
                    .and_then(|m| m.id)
                    .map(|s| s.into_owned());
            }
            "content_block_start" => {
                let kind = match ev
                    .content_block
                    .and_then(|cb| serde_json::from_str::<ContentBlockStart<'_>>(cb.get()).ok())
                    .and_then(|cb| cb.kind)
                    .as_deref()
                {
                    Some("text") => BlockKind::Text,
                    Some("thinking") => BlockKind::Thinking,
                    _ => return,
                };
                let mid = self.message_id.clone().unwrap_or_else(|| self.turn());
                self.blocks.insert(
                    index,
                    Block {
                        kind,
                        item_id: format!("{}:{mid}:{index}", self.turn()),
                        message_id: mid,
                        text: String::new(),
                        started_at: chrono::Utc::now(),
                    },
                );
            }
            "content_block_delta" => {
                let Some(d_raw) = ev.delta else {
                    return;
                };
                let Ok(delta) = serde_json::from_str::<DeltaEv<'_>>(d_raw.get()) else {
                    return;
                };
                let text = match delta.kind.as_deref() {
                    Some("text_delta") => delta.text,
                    Some("thinking_delta") => delta.thinking,
                    _ => None,
                };
                let Some(text) = text.filter(|t| !t.is_empty()) else {
                    return;
                };
                let Some(b) = self.blocks.get_mut(&index) else {
                    return;
                };
                if b.text.is_empty() {
                    let streamed = match b.kind {
                        BlockKind::Text => &mut self.streamed,
                        BlockKind::Thinking => &mut self.streamed_thinking,
                    };
                    if !streamed.contains(&b.message_id) {
                        streamed.push(b.message_id.clone());
                    }
                }
                b.text.push_str(&text);
                if emit_deltas {
                    step.push(DriverEvent::TextDelta {
                        item_id: b.item_id.clone(),
                        message_id: (b.kind == BlockKind::Text).then(|| b.message_id.clone()),
                        reasoning: b.kind == BlockKind::Thinking,
                        delta: text.into_owned(),
                        started_at: b.started_at,
                    });
                } else {
                    let b = &self.blocks[&index];
                    let item = self.block_item(b, true);
                    step.push(DriverEvent::TurnItem(item));
                }
            }
            "content_block_stop" => {
                if let Some(b) = self.blocks.remove(&index) {
                    self.emit_closed(step, b);
                }
            }
            _ => {}
        }
    }

    fn tool_item(&self, id: &str, t: &Tool) -> TurnItem {
        let (ty, _) = classify(&t.name);
        let s = |k: &str| t.input.get(k).and_then(Value::as_str).map(str::to_string);
        let kind = match ty {
            ToolType::Command => TurnItemKind::CommandExecution {
                input: s("command").unwrap_or_else(|| t.name.clone()),
                output: t.output.clone(),
                exit_code: None,
            },
            ToolType::FileChange => {
                let file_name = s("file_path")
                    .or_else(|| s("notebook_path"))
                    .unwrap_or_else(|| t.name.clone());
                let (diff_str, old_str, new_str) = crate::diff_compact::compact_file_change_fields(
                    &file_name,
                    None,
                    s("old_string"),
                    s("new_string").or_else(|| s("content")),
                );
                TurnItemKind::FileChange {
                    file_name,
                    diff_str,
                    old_str,
                    new_str,
                }
            }
            ToolType::WebSearch => TurnItemKind::WebSearch {
                patterns: s("query").or_else(|| s("url")).into_iter().collect(),
            },
            ToolType::Dynamic => TurnItemKind::DynamicTool {
                image_files: Vec::new(),
                tool_name: t.name.clone(),
                input: t.input.clone(),
                output: t.output.clone(),
                images: t.images.clone(),
            },
        };
        let mut it = item(self.tool_item_id(id), t.status, Some(t.name.clone()), kind);
        it.error = t.error.clone();
        it
    }

    fn tool_item_id(&self, tool_use_id: &str) -> String {
        format!("{}:tool:{tool_use_id}", self.turn())
    }

    fn on_todo_write(&self, step: &mut DriverStep, input: &Value) {
        let steps: Vec<PlanStep> = input
            .get("todos")
            .and_then(Value::as_array)
            .map(|todos| {
                todos
                    .iter()
                    .enumerate()
                    .map(|(i, t)| PlanStep {
                        id: (i + 1).to_string(),
                        text: t
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        status: match t.get("status").and_then(Value::as_str) {
                            Some("in_progress") => PlanStepStatus::Running,
                            Some("completed") => PlanStepStatus::Completed,
                            _ => PlanStepStatus::Pending,
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();
        step.push(DriverEvent::Plan {
            steps,
            explanation: None,
        });
    }

    fn on_assistant(&mut self, step: &mut DriverStep, msg: &Value) {
        let mid = msg
            .pointer("/message/id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let streamed = self.streamed.contains(&mid);
        let thought = self.streamed_thinking.contains(&mid);
        if let Some(u) = msg.pointer("/message/usage").filter(|u| u.is_object()) {
            let model = msg.pointer("/message/model").and_then(Value::as_str);
            self.last_usage = Some((model.map(str::to_string), u.clone()));
            let context = input_with_cache(u);
            if context > 0 && self.call_message != mid {
                self.calls.saw_call(context);
                self.call_message.clone_from(&mid);
            }
        }
        let content = msg
            .pointer("/message/content")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for (n, block) in content.iter().enumerate() {
            match block.get("type").and_then(Value::as_str) {
                Some("text") if streamed => continue,
                Some("thinking") if thought => continue,
                Some(kind @ ("text" | "thinking")) => {
                    let (bk, key) = if kind == "text" {
                        (BlockKind::Text, "text")
                    } else {
                        (BlockKind::Thinking, "thinking")
                    };
                    let text = block.get(key).and_then(Value::as_str).unwrap_or_default();
                    if text.is_empty() {
                        continue;
                    }
                    let b = Block {
                        kind: bk,
                        item_id: format!("{}:{mid}:a{n}", self.turn()),
                        message_id: mid.clone(),
                        text: text.to_string(),
                        started_at: chrono::Utc::now(),
                    };
                    self.emit_closed(step, b);
                }
                Some("tool_use") => {
                    let id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let input = block.get("input").cloned().unwrap_or(Value::Null);
                    self.last_reply = None; // the reply was whole: a tool call followed it
                    if tasks::is_agent_tool(&name) {
                        self.start_agent(step, &id, &name, &input);
                        continue;
                    }
                    self.note_background_input(&id, &name, &input);
                    if name == "TodoWrite" {
                        self.on_todo_write(step, &input);
                    }
                    let t = Tool {
                        name,
                        input,
                        output: None,
                        images: Vec::new(),
                        error: None,
                        status: TurnItemStatus::Running,
                    };
                    step.push(DriverEvent::TurnItem(self.tool_item(&id, &t)));
                    self.tools.insert(id, t);
                }
                _ => {}
            }
        }
    }

    fn on_user(&mut self, step: &mut DriverStep, msg: &Value) {
        let content = msg
            .pointer("/message/content")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for block in content {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let id = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let result = crate::tool_images::extract(block.get("content"));
            let text = result.text;
            let is_error = block.get("is_error").and_then(Value::as_bool) == Some(true);
            let stopped = non_execution_status(msg, &id);
            if self.on_root_tool_result(step, &id, &text, is_error, stopped) {
                continue;
            }
            let Some(mut t) = self.tools.remove(&id) else {
                continue;
            };
            match stopped {
                Some(status) => t.status = status,
                None if is_error => {
                    t.status = TurnItemStatus::Failed;
                    t.error = tool_error(&text);
                }
                None => t.status = TurnItemStatus::Completed,
            }
            t.output = Some(text);
            t.images = result.images;
            step.push(DriverEvent::TurnItem(self.tool_item(&id, &t)));
        }
    }

    fn on_can_use_tool(&mut self, step: &mut DriverStep, cli_request_id: &str, req: &Value) {
        self.close_blocks(step);
        let tool_name = req
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_string();
        let input = req.get("input").cloned().unwrap_or(Value::Null);
        let (_, kind) = classify(&tool_name);
        let request_id = format!("claude-{cli_request_id}");
        let title = req
            .get("display_name")
            .and_then(Value::as_str)
            .unwrap_or(&tool_name)
            .to_string();
        let summary = input
            .get("command")
            .or_else(|| input.get("file_path"))
            .or_else(|| input.get("url"))
            .or_else(|| input.get("pattern"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                req.get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        let prompt = match summary {
            Some(s) => format!("{title}: {s}"),
            None => title.clone(),
        };
        let reason = req
            .get("decision_reason")
            .and_then(Value::as_str)
            .map(str::to_string);
        let suggestions: Vec<Value> = req
            .get("permission_suggestions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let options = vec![
            ApprovalOption {
                decision: ApprovalDecision::Accept,
                label: "Allow".into(),
            },
            ApprovalOption {
                decision: ApprovalDecision::AcceptForSession,
                label: session_allow_label(&tool_name, &input, &suggestions),
            },
            ApprovalOption {
                decision: ApprovalDecision::Decline,
                label: "Deny".into(),
            },
        ];
        let tool_use_id = req
            .get("tool_use_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let tool_item_id = tool_use_id.as_deref().map(|id| {
            self.sub_tool_item_id(id)
                .unwrap_or_else(|| self.tool_item_id(id))
        });
        let questions = if tool_name == "AskUserQuestion" {
            match crate::questions::native_questions(&input, true) {
                Ok(q) => Some(q),
                Err(message) => {
                    step.write(Self::control_success(
                        cli_request_id,
                        json!({"behavior":"deny","message":message}),
                    ));
                    return;
                }
            }
        } else {
            None
        };
        self.pending.insert(
            request_id.clone(),
            Pending {
                cli_request_id: cli_request_id.to_string(),
                tool_name,
                input,
                tool_use_id,
                suggestions,
            },
        );
        if let Some(questions) = questions {
            step.push(DriverEvent::Question {
                id: request_id,
                title: None,
                questions,
                tool_item_id,
                for_person: false,
            });
            return;
        }
        step.push(DriverEvent::Request {
            id: request_id,
            kind,
            title: Some(title),
            prompt: Some(prompt),
            reason,
            options,
            tool_item_id,
        });
    }

    /// An MCP server asks the person for input (Claude's `elicitation` control
    /// request): a question in the thread; the answer goes back as the
    /// elicitation's `{action, content}`. What the form subset can't show
    /// (URL mode, constraints) is declined with why.
    fn on_elicitation(&mut self, step: &mut DriverStep, cli_request_id: &str, req: Value) {
        let confirm = crate::questions::is_confirmation(&req);
        let questions = match crate::questions::mcp_elicitation(&req) {
            _ if confirm => Vec::new(),
            Ok(q) => q,
            Err(why) => {
                step.write(Self::control_success(
                    cli_request_id,
                    json!({"action":"decline","_meta":{"otto_reason":why}}),
                ));
                return;
            }
        };
        let server = req
            .get("mcp_server_name")
            .and_then(Value::as_str)
            .unwrap_or("An MCP server");
        let message = req
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("needs your input");
        let title = Some(format!("{server}: {message}"));
        let request_id = format!("claude-{cli_request_id}");
        if confirm {
            step.push(DriverEvent::Request {
                id: request_id.clone(),
                kind: RequestKind::McpElicitation,
                title: Some(server.to_string()),
                prompt: Some(message.to_string()),
                reason: None,
                options: crate::questions::confirmation_options(),
                tool_item_id: None,
            });
        }
        self.pending.insert(
            request_id.clone(),
            Pending {
                cli_request_id: cli_request_id.to_string(),
                tool_name: ELICITATION.into(),
                input: req,
                tool_use_id: None,
                suggestions: Vec::new(),
            },
        );
        if !confirm {
            step.push(DriverEvent::Question {
                id: request_id,
                title,
                questions,
                tool_item_id: None,
                // An MCP server's elicitation.
                for_person: true,
            });
        }
    }

    /// `permissionResultFromDecision` (`ClaudeAdapterV2.ts:3502-3545`).
    fn permission_result(p: &Pending, decision: ApprovalDecision) -> Value {
        match decision {
            ApprovalDecision::Accept => json!({
                "behavior": "allow",
                "updatedInput": p.input,
                "toolUseID": p.tool_use_id,
            }),
            ApprovalDecision::AcceptForSession | ApprovalDecision::AcceptAlways => {
                let mut updates: Vec<Value> = p
                    .suggestions
                    .iter()
                    .filter(|s| s.get("type").and_then(Value::as_str) != Some("setMode"))
                    .map(|s| {
                        let mut s = s.clone();
                        s["destination"] = json!("session");
                        s
                    })
                    .collect();
                if updates.is_empty() {
                    // No CLI suggestion: a Bash rule is scoped to this exact
                    // command (`Bash(<command>)`); any other tool's rule is
                    // the whole tool, which the option's label says.
                    let rule = match session_rule_command(&p.tool_name, &p.input) {
                        Some(cmd) => json!({"toolName": p.tool_name, "ruleContent": cmd}),
                        None => json!({"toolName": p.tool_name}),
                    };
                    updates.push(json!({
                        "type": "addRules",
                        "rules": [rule],
                        "behavior": "allow",
                        "destination": "session",
                    }));
                }
                json!({
                    "behavior": "allow",
                    "updatedInput": p.input,
                    "updatedPermissions": updates,
                    "toolUseID": p.tool_use_id,
                })
            }
            ApprovalDecision::Decline | ApprovalDecision::DeclineAlways => json!({
                "behavior": "deny",
                "message": "User declined tool execution.",
                "toolUseID": p.tool_use_id,
            }),
            ApprovalDecision::Cancel => json!({
                "behavior": "deny",
                "message": "User cancelled tool execution.",
                "interrupt": true,
                "toolUseID": p.tool_use_id,
            }),
        }
    }

    fn on_result(&mut self, step: &mut DriverStep, msg: &Value) {
        self.discard_delivery(step);
        let (status, failure, reason) = terminal_from_result(msg);
        if matches!(
            status,
            TurnTerminalStatus::Interrupted | TurnTerminalStatus::Cancelled
        ) {
            let aborted_streaming =
                msg.get("terminal_reason").and_then(Value::as_str) == Some("aborted_streaming");
            self.cut_off_blocks(step, aborted_streaming);
        } else {
            self.close_blocks(step);
        }
        self.last_reply = None;
        self.tools.clear();
        self.end_turn_tasks(step);
        // `<synthetic>` is the CLI's own message (an API error), not a model.
        let answered_by = (self.last_usage.as_ref())
            .and_then(|(m, _)| m.clone())
            .filter(|m| !m.starts_with('<'));
        if let Some(usage) = self.context_usage(msg) {
            step.push(DriverEvent::ContextUsage(usage));
        }
        let calls = std::mem::take(&mut self.calls);
        let total = (msg.get("total_cost_usd").and_then(Value::as_f64))
            .filter(|c| c.is_finite() && *c >= 0.0);
        if let Some(u) = msg.get("usage").filter(|u| {
            [
                "input_tokens",
                "output_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
            ]
            .iter()
            .any(|k| u.get(*k).and_then(Value::as_u64).is_some())
        }) {
            let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            let mut usage = TurnTokenUsage {
                unreported: TurnTokenUsage::missing_counts(
                    u.get("input_tokens").and_then(Value::as_u64),
                    u.get("output_tokens").and_then(Value::as_u64),
                ),
                cost_usd: None,
                session_cost_usd: total,
                input_tokens: input_with_cache(u),
                output_tokens: n("output_tokens"),
                cached_input_tokens: u.get("cache_read_input_tokens").and_then(Value::as_u64),
                cache_write_tokens: u.get("cache_creation_input_tokens").and_then(Value::as_u64),
                cache_write_1h_tokens: u
                    .pointer("/cache_creation/ephemeral_1h_input_tokens")
                    .and_then(Value::as_u64),
                answered_by,
                reasoning_tokens: u
                    .pointer("/output_tokens_details/thinking_tokens")
                    .and_then(Value::as_u64),
                ..calls
            };
            usage.cost_usd = total.and_then(|t| self.turn_cost(t, Some(&usage)));
            step.push(DriverEvent::Usage(usage));
        } else if let Some(c) = total.and_then(|t| self.turn_cost(t, None)) {
            step.push(DriverEvent::TurnCost(c));
        }
        step.push(DriverEvent::Terminal {
            status,
            failure,
            reason,
        });
        self.turn_id = None;
        self.message_id = None;
        self.streamed.clear();
        self.streamed_thinking.clear();
        // Prune multi-hour driver bookkeeping once no background tasks/agents
        // remain open, and cap the finished-task deduplication ring.
        if self.tasks.is_empty() && self.agents.is_empty() {
            self.bg_inputs.clear();
            self.sub_tools.clear();
        }
        if self.finished.len() > 256 {
            let excess = self.finished.len() - 256;
            self.finished.drain(..excess);
        }
    }

    /// This turn's share of the CLI's running `total`. `None` = unknown (the
    /// first turn after a resume with no recorded total): its tokens price it.
    fn turn_cost(&mut self, total: f64, usage: Option<&TurnTokenUsage>) -> Option<f64> {
        let last = std::mem::replace(&mut self.cost_total, total);
        let since = total - last;
        match std::mem::take(&mut self.cost_from) {
            CostFrom::Unknown => None,
            // The CLI started counting from zero again.
            _ if since < 0.0 => Some(total),
            CostFrom::Carried => {
                // It may also have restarted and already passed the old total:
                // the turn's tokens tell which of the two it was.
                let priced = usage.and_then(|u| {
                    let model = u.answered_by.as_deref().or(self.model.as_deref())?;
                    Some(otto_usage::estimate_turn_cost(model, u)).filter(|p| *p > 0.0)
                });
                let restarted = priced.is_some_and(|p| (total - p).abs() < (since - p).abs());
                Some(if restarted { total } else { since })
            }
            CostFrom::Counted => Some(since),
        }
    }

    /// The context the last message filled, against the window this Claude
    /// process enforces: `result.modelUsage[model].contextWindow` (settings
    /// like `CLAUDE_CODE_DISABLE_1M_CONTEXT` shrink it below the model's
    /// catalogue window — T3 Code #31370). Another model's entry (a side
    /// task on a smaller model) never stands in for it.
    fn context_usage(&mut self, msg: &Value) -> Option<ThreadTokenUsage> {
        let (model, u) = self.last_usage.take()?;
        let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        let cached = n("cache_read_input_tokens");
        let input = input_with_cache(&u);
        let output = n("output_tokens");
        let max_tokens = model.and_then(|m| {
            msg.get("modelUsage")?
                .get(m.as_str())?
                .get("contextWindow")?
                .as_u64()
                .filter(|w| *w > 0)
        });
        Some(ThreadTokenUsage {
            used_tokens: input.saturating_add(output),
            max_tokens,
            input_tokens: Some(input),
            cached_input_tokens: Some(cached),
            output_tokens: Some(output),
        })
    }

    /// Root output with no prompt of ours running: the CLI started a turn
    /// on its own (after a background task's notification).
    fn open_auto_turn(&mut self, step: &mut DriverStep) {
        if self.turn_id.is_some() || self.init_req.is_some() {
            return;
        }
        let id = otto_core::new_id();
        self.turn_id = Some(id.clone());
        self.streamed.clear();
        self.streamed_thinking.clear();
        self.last_reply = None;
        step.push(DriverEvent::TurnStarted { turn_id: id });
    }

    fn on_control_response(&mut self, step: &mut DriverStep, resp: &Value) {
        let id = resp.get("request_id").and_then(Value::as_str);
        let error = resp.get("subtype").and_then(Value::as_str) == Some("error");
        if self
            .control
            .as_ref()
            .is_some_and(|(request, _, _)| id == Some(request.as_str()))
        {
            self.selection_response(step, resp);
            return;
        }
        if let Some(n) = self.switches.iter().position(|s| Some(s.as_str()) == id) {
            self.switches.remove(n);
            let was_model = id.is_some() && self.model_switch.as_deref() == id;
            if was_model {
                self.model_switch = None;
            }
            if self.effort_switch.as_deref() == id {
                self.effort_switch = None;
                if error {
                    self.effort = None;
                }
            }
            if error {
                // Not applied: the process still runs what it ran; the next
                // pick is sent again rather than assumed.
                if was_model {
                    self.model = None;
                }
                step.push(DriverEvent::Error(ProviderFailure {
                    class: "provider_error".into(),
                    message: resp
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("the switch was refused")
                        .to_string(),
                    code: was_model
                        .then(|| otto_core::agent_runtime::MODEL_SWITCH_REFUSED.to_string()),
                    retryable: None,
                }));
            }
            return;
        }
        if let Some(n) = self
            .task_stops
            .iter()
            .position(|(r, _)| Some(r.as_str()) == id)
        {
            let (_, task_id) = self.task_stops.remove(n);
            // "callback not registered" / an unknown subtype land here too:
            // the runtime falls back to asking the agent.
            let error = error.then(|| {
                resp.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Claude Code refused to stop the task")
                    .to_string()
            });
            step.push(DriverEvent::TaskStopAnswered { task_id, error });
            return;
        }
        if id.is_none() || id != self.init_req.as_deref() {
            return; // interrupt acks
        }
        self.init_req = None;
        if error {
            step.push(DriverEvent::Fatal(ProviderFailure {
                class: "handshake_error".into(),
                message: resp
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("initialize refused")
                    .to_string(),
                code: None,
                retryable: None,
            }));
            return;
        }
        step.push(DriverEvent::Ready {
            native_thread_id: self.session_id.clone(),
            model: None,
        });
        // Its skills, custom and built-in commands, with descriptions.
        if let Some(list) = resp.pointer("/response/commands").and_then(Value::as_array) {
            step.push(DriverEvent::Commands(
                list.iter()
                    .filter_map(|c| {
                        let mut cmd = ProviderCommand::new(
                            c.get("name")?.as_str()?,
                            c.get("description").and_then(Value::as_str).unwrap_or(""),
                        );
                        cmd.hint = c
                            .get("argumentHint")
                            .and_then(Value::as_str)
                            .filter(|h| !h.trim().is_empty())
                            .map(str::to_string);
                        Some(cmd)
                    })
                    .collect(),
            ));
        }
        self.advance_delivery(step);
    }
}

/// Claude Code's own word on a tool call that never ran to its end
/// (`tool_result_meta[].non_execution_kind`): one a new message or Stop cut
/// short is stopped, not failed (T3 Code #34183); a withdrawn one cancelled.
fn non_execution_status(msg: &Value, tool_use_id: &str) -> Option<TurnItemStatus> {
    let kind = msg
        .get("tool_result_meta")?
        .as_array()?
        .iter()
        .find(|m| m.get("id").and_then(Value::as_str) == Some(tool_use_id))?
        .get("non_execution_kind")?
        .as_str()?;
    match kind {
        "interrupted" => Some(TurnItemStatus::Interrupted),
        "cancelled" => Some(TurnItemStatus::Cancelled),
        _ => None,
    }
}

/// `terminalStatusFromResult` (`ClaudeAdapterV2.ts:3708-3738`).
fn terminal_from_result(
    msg: &Value,
) -> (TurnTerminalStatus, Option<ProviderFailure>, Option<String>) {
    let reason = msg.get("terminal_reason").and_then(Value::as_str);
    if matches!(reason, Some("aborted_tools" | "aborted_streaming")) {
        return (TurnTerminalStatus::Interrupted, None, None);
    }
    let subtype = msg
        .get("subtype")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let is_error = msg.get("is_error").and_then(Value::as_bool) == Some(true);
    let stop = msg
        .get("stop_reason")
        .and_then(Value::as_str)
        .filter(|s| *s != "end_turn")
        .map(str::to_string);
    if subtype == "success" && !is_error {
        return (TurnTerminalStatus::Completed, None, stop);
    }
    let text = if subtype == "success" {
        msg.get("result")
            .and_then(Value::as_str)
            .unwrap_or("Claude reported an error")
            .to_string()
    } else {
        msg.get("errors")
            .and_then(Value::as_array)
            .map(|e| {
                e.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| subtype.to_string())
    };
    let lower = text.to_lowercase();
    if lower.contains("interrupt") {
        return (TurnTerminalStatus::Interrupted, None, None);
    }
    if lower.contains("cancel") {
        return (TurnTerminalStatus::Cancelled, None, None);
    }
    (
        TurnTerminalStatus::Failed,
        Some(ProviderFailure {
            class: "provider_error".into(),
            message: text,
            code: Some(subtype.to_string()).filter(|s| !s.is_empty()),
            retryable: None,
        }),
        None,
    )
}

impl StructuredDriver for ClaudeDriver {
    fn provider(&self) -> RuntimeProvider {
        RuntimeProvider::Claude
    }

    fn launch(&self, ctx: &LaunchContext) -> LaunchSpec {
        let mut args: Vec<String> = [
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--permission-prompt-tool",
            "stdio",
            "--permission-mode",
            permission_mode(ctx.access_mode),
            "--include-partial-messages",
        ]
        .map(String::from)
        .to_vec();
        if ctx.access_mode == RuntimeAccessMode::FullAccess {
            args.push("--allow-dangerously-skip-permissions".into());
        }
        if let Some(m) = &ctx.model {
            args.extend(["--model".into(), m.clone()]);
        }
        let mut env: Vec<(String, String)> =
            vec![("CLAUDE_CODE_ENTRYPOINT".into(), "sdk-ts".into())];
        if let Some(cache) = self.tuning.cache {
            let (name, value) = cache.claude_env();
            env.push((name.into(), value.into()));
        }
        if let Some(limit) = self.tuning.context_limit {
            env.push(("CLAUDE_CODE_AUTO_COMPACT_WINDOW".into(), limit.to_string()));
        }
        let fork = ctx
            .resume
            .is_none()
            .then_some(())
            .and(self.tuning.fork.as_ref());
        if fork.is_some() {
            args.extend([
                "--fork-session".into(),
                "--session-id".into(),
                self.fresh_session_id.clone(),
            ]);
        }
        match ctx.resume.as_ref().or(fork) {
            Some(id) => {
                args.extend(["--resume".into(), id.clone()]);
                // Claude Code connects MCP servers in the background; on a
                // resume the first request then finds the transcript's MCP
                // tools missing and tells the agent they all disconnected.
                // Wait for them (capped by its MCP_CONNECT_TIMEOUT_MS) unless
                // the daemon's environment already decides (T3 Code #34822).
                if std::env::var_os(MCP_NONBLOCKING).is_none() {
                    env.push((MCP_NONBLOCKING.into(), "0".into()));
                }
            }
            None => args.extend(["--session-id".into(), self.fresh_session_id.clone()]),
        }
        LaunchSpec {
            program: self.program.clone(),
            args,
            tail_args: Vec::new(),
            env,
        }
    }

    fn tune(&mut self, tuning: &otto_core::economy::Tuning) {
        self.tuning = tuning.clone();
    }

    fn forks(&self) -> bool {
        true
    }

    fn adopt_spec(&mut self, spec: &mut LaunchSpec) {
        // Custom provider specs often bake `--dangerously-skip-permissions` into
        // `cmd`/`args` for PTY sessions; in `stream-json` SDK mode Claude uses
        // `--permission-mode` + `--allow-dangerously-skip-permissions` instead.
        if spec
            .args
            .iter()
            .any(|a| a == "--dangerously-skip-permissions")
        {
            spec.args.retain(|a| a != "--dangerously-skip-permissions");
            self.bypass_allowed = true;
            if !spec
                .args
                .iter()
                .any(|a| a == "--allow-dangerously-skip-permissions")
            {
                spec.args
                    .push("--allow-dangerously-skip-permissions".into());
            }
        }
        // The config dir the CLI runs with (a subscription account's own, else
        // `~/.claude`) locates its transcript, where it writes its `ai-title`.
        let dir = spec
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == "CLAUDE_CONFIG_DIR")
            .map(|(_, v)| std::path::PathBuf::from(v))
            .or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(Into::into))
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".claude")));
        self.transcript = dir.map(|d| d.join("projects"));
    }

    fn start(&mut self, ctx: &LaunchContext) -> DriverStep {
        self.model = ctx.model.clone();
        self.cwd = ctx.cwd.clone();
        self.access = ctx.access_mode;
        self.bypass_allowed = ctx.access_mode == RuntimeAccessMode::FullAccess;
        self.resumed = ctx.resume.is_some();
        if !self.resumed && self.tuning.fork.is_some() {
            // Its running total starts with what the copied conversation cost.
            self.cost_from = CostFrom::Unknown;
        }
        self.session_id = Some(
            ctx.resume
                .clone()
                .unwrap_or_else(|| self.fresh_session_id.clone()),
        );
        let mut step = DriverStep::default();
        let (id, line) = self.control_request(json!({"subtype": "initialize", "hooks": null}));
        self.init_req = Some(id);
        step.write(line);
        step
    }

    fn prompt(&mut self, turn_id: &str, req: &RuntimePromptReq) -> Result<DriverStep, DriverError> {
        if self.turn_id.is_some() {
            return Err(DriverError("a prompt is already running".into()));
        }
        self.turn_id = Some(turn_id.to_string());
        Ok(self.begin_delivery(req, false))
    }

    fn confirms_effort(&self) -> bool {
        true
    }

    fn pending_dispatch(&self) -> Option<&str> {
        self.delivery
            .as_ref()
            .map(|p| p.steer.as_deref().unwrap_or(&p.turn))
    }

    /// The CLI reads stdin in order and hands a user message that arrives
    /// mid-turn to the model at its next step (the SDK's streaming input).
    /// A model / effort picked with it switches first, so the rest of the
    /// running turn uses it (T3 Code #34564).
    fn steer(&mut self, req: &RuntimePromptReq) -> Result<DriverStep, DriverError> {
        if self.turn_id.is_none() || self.delivery.is_some() || self.control.is_some() {
            return Err(DriverError("the agent is not ready for a steer".into()));
        }
        if req.plan != self.plan {
            return Err(DriverError(
                "plan mode changes wait for the next turn".into(),
            ));
        }
        Ok(self.begin_delivery(req, true))
    }

    fn switches_model_live(&self) -> bool {
        true
    }

    fn steers_model_live(&self) -> bool {
        true
    }

    fn switches_access_live(&self, to: RuntimeAccessMode) -> bool {
        to != RuntimeAccessMode::FullAccess || self.bypass_allowed
    }

    fn title_transcript(&self) -> Option<std::path::PathBuf> {
        let sid = self.session_id.as_deref()?;
        Some(
            self.transcript
                .as_ref()?
                .join(otto_transcript::roots::encode_cwd(&self.cwd))
                .join(format!("{sid}.jsonl")),
        )
    }

    fn interrupt(&mut self) -> DriverStep {
        let mut step = DriverStep::default();
        // T3 Code cancels every pending approval first (`cancel` → deny +
        // interrupt), then `queryRuntime.interrupt()` (`:1298-1300`).
        let mut open: Vec<(String, Pending)> = self.pending.drain().collect();
        open.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, p) in open {
            let r = Self::permission_result(&p, ApprovalDecision::Cancel);
            step.write(Self::control_success(&p.cli_request_id, r));
        }
        if self.discard_delivery(&mut step) {
            self.turn_id = None;
            step.push(DriverEvent::Terminal {
                status: TurnTerminalStatus::Interrupted,
                failure: None,
                reason: None,
            });
            return step;
        }
        let (_, line) = self.control_request(json!({"subtype": "interrupt"}));
        step.write(line);
        step
    }

    /// The control protocol's `stop_task {task_id}` (the SDK's `stopTask`),
    /// for a task this process reported; the CLI then settles it as
    /// `killed` / `stopped` through its own task frames.
    fn stop_task(&mut self, task_id: &str) -> TaskStop {
        if !self.reported_background.iter().any(|t| t.id == task_id) {
            return TaskStop::Unsupported;
        }
        let (id, line) = self.control_request(json!({"subtype": "stop_task", "task_id": task_id}));
        self.task_stops.push((id, task_id.to_string()));
        let mut step = DriverStep::default();
        step.write(line);
        TaskStop::Native(step)
    }

    fn respond(
        &mut self,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<DriverStep, DriverError> {
        if self
            .pending
            .get(request_id)
            .is_some_and(|p| p.tool_name == "AskUserQuestion")
        {
            return Err(DriverError("this request needs question answers".into()));
        }
        if let Some(p) = self
            .pending
            .get(request_id)
            .filter(|p| p.tool_name == ELICITATION)
        {
            if !crate::questions::is_confirmation(&p.input) {
                return Err(DriverError("this request needs question answers".into()));
            }
            let mut step = DriverStep::default();
            step.write(Self::control_success(
                &p.cli_request_id,
                crate::questions::confirmation_result(decision),
            ));
            self.pending.remove(request_id);
            return Ok(step);
        }
        let p = self
            .pending
            .remove(request_id)
            .ok_or_else(|| DriverError(format!("unknown request {request_id}")))?;
        let mut step = DriverStep::default();
        step.write(Self::control_success(
            &p.cli_request_id,
            Self::permission_result(&p, decision),
        ));
        Ok(step)
    }

    fn decline(&mut self, request_id: &str, why: &str) -> Result<DriverStep, DriverError> {
        if self.asked_call(request_id).is_none() {
            return self.respond(request_id, ApprovalDecision::Decline);
        }
        let p = self
            .pending
            .remove(request_id)
            .ok_or_else(|| DriverError(format!("unknown request {request_id}")))?;
        let mut result = Self::permission_result(&p, ApprovalDecision::Decline);
        result["message"] = json!(why);
        let mut step = DriverStep::default();
        step.write(Self::control_success(&p.cli_request_id, result));
        Ok(step)
    }

    fn asked_call(&self, request_id: &str) -> Option<(&str, &Value)> {
        (self.pending.get(request_id))
            .filter(|p| p.tool_name != "AskUserQuestion" && p.tool_name != ELICITATION)
            .map(|p| (p.tool_name.as_str(), &p.input))
    }

    fn respond_question(
        &mut self,
        request_id: &str,
        answers: &[otto_core::agent_runtime::QuestionAnswer],
    ) -> Result<DriverStep, DriverError> {
        let p = self
            .pending
            .get(request_id)
            .filter(|p| p.tool_name == "AskUserQuestion" || p.tool_name == ELICITATION)
            .ok_or_else(|| DriverError("no such pending question".into()))?;
        if p.tool_name == ELICITATION {
            let questions = crate::questions::mcp_elicitation(&p.input).map_err(DriverError)?;
            otto_core::agent_runtime::validate_question_answers(&questions, answers)
                .map_err(DriverError)?;
            let result = crate::questions::elicitation_answer(&questions, answers);
            let mut step = DriverStep::default();
            step.write(Self::control_success(&p.cli_request_id, result));
            self.pending.remove(request_id);
            return Ok(step);
        }
        let questions = crate::questions::native_questions(&p.input, true).map_err(DriverError)?;
        otto_core::agent_runtime::validate_question_answers(&questions, answers)
            .map_err(DriverError)?;
        // Claude's native answers map uses question text and comma-separated multi selections.
        let values: serde_json::Map<String, Value> = answers
            .iter()
            .map(|a| (a.question_id().to_string(), json!(a.values().join(", "))))
            .collect();
        let mut input = p.input.clone();
        input["answers"] = json!(values);
        let mut step = DriverStep::default();
        step.write(Self::control_success(
            &p.cli_request_id,
            json!({"behavior":"allow","updatedInput":input,"toolUseID":p.tool_use_id}),
        ));
        self.pending.remove(request_id);
        Ok(step)
    }

    fn dismiss_question(
        &mut self,
        request_id: &str,
        action: otto_core::agent_runtime::QuestionDismissAction,
    ) -> Result<DriverStep, DriverError> {
        let p = self
            .pending
            .get(request_id)
            .filter(|p| p.tool_name == "AskUserQuestion" || p.tool_name == ELICITATION)
            .ok_or_else(|| DriverError("no such pending question".into()))?;
        let mut step = DriverStep::default();
        let answer = if p.tool_name == ELICITATION {
            json!({ "action": action })
        } else {
            json!({"behavior":"deny","message":"The user skipped this question"})
        };
        step.write(Self::control_success(&p.cli_request_id, answer));
        self.pending.remove(request_id);
        Ok(step)
    }

    fn on_line(&mut self, line: &str) -> DriverStep {
        self.on_line_impl(line, false)
    }

    fn on_line_streaming(&mut self, line: &str) -> DriverStep {
        self.on_line_impl(line, true)
    }

    fn on_exit(&mut self, _code: Option<i32>) -> DriverStep {
        self.delivery = None;
        self.control = None;
        self.pending.clear();
        self.tools.clear();
        self.blocks.clear();
        self.last_reply = None;
        self.last_usage = None;
        self.calls = TurnTokenUsage::default();
        self.clear_tasks();
        self.turn_id = None;
        DriverStep::default()
    }

    fn snapshot_state(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    fn snapshot_state_raw(&self) -> Box<serde_json::value::RawValue> {
        serde_json::value::to_raw_value(self).unwrap_or_default()
    }

    fn resume_cost(&mut self, total: Option<f64>) {
        self.cost_total = total.unwrap_or_default();
        self.cost_from = total.map_or(CostFrom::Unknown, |_| CostFrom::Carried);
    }

    fn restore_state(&mut self, state: &Value) -> Result<(), DriverError> {
        restore_keeping_program(self, state, |d| &mut d.program)
    }
}

impl ClaudeDriver {
    fn on_line_impl(&mut self, line: &str, emit_deltas: bool) -> DriverStep {
        #[derive(Deserialize)]
        struct ClaudeLineEnv<'a> {
            #[serde(rename = "type", default, borrow)]
            kind: Option<std::borrow::Cow<'a, str>>,
            #[serde(default, borrow)]
            uuid: Option<std::borrow::Cow<'a, str>>,
            #[serde(default, borrow)]
            parent_tool_use_id: Option<&'a serde_json::value::RawValue>,
            #[serde(default, borrow)]
            event: Option<&'a serde_json::value::RawValue>,
        }
        let mut step = DriverStep::default();
        let Ok(env) = serde_json::from_str::<ClaudeLineEnv<'_>>(line) else {
            // The CLI prints the odd non-JSON warning; not a protocol break.
            tracing::debug!(
                line = %line.chars().take(200).collect::<String>(),
                "claude: non-JSON stdout line"
            );
            return step;
        };
        let root = env.parent_tool_use_id.is_none_or(|r| r.get() == "null");
        if env.kind.as_deref() == Some("stream_event") {
            if root {
                if let Some(ev) = env.event {
                    if let Some(id) = env.uuid.filter(|id| !id.is_empty()) {
                        if self
                            .recent_stream_frames
                            .iter()
                            .any(|old| old == id.as_ref())
                        {
                            return step;
                        }
                        self.recent_stream_frames.push_back(id.into_owned());
                        if self.recent_stream_frames.len() > 128 {
                            self.recent_stream_frames.pop_front();
                        }
                    }
                    self.on_stream_event_raw(&mut step, ev, emit_deltas);
                }
            }
            return step;
        }
        let Ok(mut msg) = serde_json::from_str::<Value>(line) else {
            return step;
        };
        let kind = msg.get("type").and_then(Value::as_str).unwrap_or_default();
        if root && matches!(kind, "assistant" | "result" | "user") {
            if let Some(uuid) = msg
                .get("uuid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let key = format!("{kind}:{uuid}");
                if self.recent_frames.contains(&key) {
                    return step;
                }
                self.recent_frames.push_back(key);
                if self.recent_frames.len() > 128 {
                    self.recent_frames.pop_front();
                }
            }
        }
        match kind {
            "control_request" => {
                let rid = msg
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let req = msg
                    .get_mut("request")
                    .map(Value::take)
                    .unwrap_or(Value::Null);
                match req.get("subtype").and_then(Value::as_str) {
                    Some("can_use_tool") => self.on_can_use_tool(&mut step, &rid, &req),
                    Some("elicitation") => self.on_elicitation(&mut step, &rid, req),
                    other => step.write(
                        json!({"type":"control_response","response":{"subtype":"error","request_id":rid,"error":format!("unsupported control request: {}", other.unwrap_or("?"))}})
                            .to_string(),
                    ),
                }
            }
            "control_cancel_request" => {
                let rid = msg
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let request_id = format!("claude-{rid}");
                if self.pending.remove(&request_id).is_some() {
                    step.push(DriverEvent::RequestClosed {
                        request_id,
                        status: RuntimeRequestStatus::Cancelled,
                    });
                }
            }
            "control_response" => {
                if let Some(resp) = msg.get("response") {
                    self.on_control_response(&mut step, resp);
                }
            }
            "system" if root && msg.get("subtype").and_then(Value::as_str) == Some("init") => {
                if let Some(sid) = msg.get("session_id").and_then(Value::as_str) {
                    // Claude may report this ID only after accepting the first
                    // input. Preserve the resume key, but never promise the
                    // message was withheld or retry it automatically.
                    if self.resumed && self.session_id.as_deref() != Some(sid) {
                        step.push(DriverEvent::Fatal(ProviderFailure {
                            class: "provider_error".into(),
                            message: "Claude opened a different conversation while resuming. Check whether your message was delivered before retrying.".into(),
                            code: None,
                            retryable: None,
                        }));
                        return step;
                    }
                    self.session_id = Some(sid.to_string());
                }
                step.push(DriverEvent::Ready {
                    native_thread_id: self.session_id.clone(),
                    model: msg.get("model").and_then(Value::as_str).map(str::to_string),
                });
                if let Some(servers) = msg.get("mcp_servers").and_then(Value::as_array) {
                    step.push(DriverEvent::McpServers {
                        servers: servers.iter().filter_map(claude_mcp_status).collect(),
                        spawn: false,
                    });
                }
            }
            // T3 Code #33151 / #24334: a retry or compaction is one quiet row.
            "system" if self.turn_id.is_some() && Self::is_retry_or_compaction(&msg) => {
                let turn = self.turn();
                let n = |k: &str| msg.get(k).and_then(Value::as_u64);
                step.push(DriverEvent::TurnItem(
                    match msg.get("subtype").and_then(Value::as_str) {
                        Some("api_retry") => {
                            let why = msg.get("error").and_then(Value::as_str);
                            crate::driver::retry_notice(&turn, n("attempt"), n("max_retries"), why)
                        }
                        Some("compact_boundary") => crate::driver::compaction_notice(&turn, true),
                        _ => crate::driver::compaction_notice(&turn, false),
                    },
                ));
            }
            "system" => {
                self.on_task_frame(&mut step, &msg);
            }
            "assistant" if root => {
                self.open_auto_turn(&mut step);
                self.on_assistant(&mut step, &msg);
            }
            "user" if root => {
                // Echoes are not agent output. Tool results still update
                // any existing background task without claiming a new turn.
                self.on_user(&mut step, &msg);
            }
            "assistant" | "user" => {
                if let Some(parent) = msg.get("parent_tool_use_id").and_then(Value::as_str) {
                    self.on_subagent_frame(&mut step, parent, &msg);
                }
            }
            // A `result` with no turn open (nothing of it was shown) ends nothing.
            "result" if self.turn_id.is_some() => self.on_result(&mut step, &msg),
            "result" => {
                self.end_turn_tasks(&mut step);
            }
            _ => {}
        }
        step
    }
}

/// The [`Pending`] tool name of an MCP elicitation (not a tool Claude has).
const ELICITATION: &str = "mcp:elicitation";

/// One `system init` `mcp_servers` entry (`{name, status}`; status
/// `connected` | `pending` | `needs-auth` | `failed` | `disabled`).
fn claude_mcp_status(v: &Value) -> Option<otto_core::agent_runtime::McpServerStatus> {
    use otto_core::agent_runtime::{McpServerSource, McpServerState as St, McpServerStatus};
    let name = v.get("name").and_then(Value::as_str)?;
    let (state, why) = match v.get("status").and_then(Value::as_str).unwrap_or_default() {
        "connected" => (St::Connected, None),
        "pending" => (St::Starting, None),
        "needs-auth" => (
            St::NeedsAuth,
            Some("Sign in with `claude mcp` or /mcp in Claude Code"),
        ),
        "disabled" => (
            St::Disabled,
            Some("Turned off in Claude Code’s own settings"),
        ),
        _ => (St::Failed, Some("Claude Code couldn’t start it")),
    };
    let s = McpServerStatus::new(name, McpServerSource::Cli, state);
    Some(match why {
        Some(w) => s.because(w),
        None => s,
    })
}

#[cfg(test)]
mod mcp_status_tests {
    use super::*;
    use otto_core::agent_runtime::McpServerState as St;

    #[test]
    fn the_init_frames_server_list_reads_as_states_with_reasons() {
        let s = |status: &str| {
            claude_mcp_status(&serde_json::json!({"name": "x", "status": status})).unwrap()
        };
        assert_eq!(s("connected").state, St::Connected);
        assert_eq!(s("connected").reason, None);
        assert_eq!(s("pending").state, St::Starting);
        assert_eq!(s("needs-auth").state, St::NeedsAuth);
        assert!(s("needs-auth").reason.unwrap().contains("Sign in"));
        assert_eq!(s("failed").state, St::Failed);
        assert_eq!(s("disabled").state, St::Disabled);
        assert!(claude_mcp_status(&serde_json::json!({"status": "connected"})).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(resume: Option<&str>) -> LaunchContext {
        LaunchContext {
            mcp_servers: Vec::new(),
            session_id: "s".into(),
            cwd: "/w".into(),
            model: Some("haiku".into()),
            resume: resume.map(str::to_string),
            sandboxed: false,
            access_mode: RuntimeAccessMode::default(),
        }
    }

    fn feed(d: &mut ClaudeDriver, v: Value) -> DriverStep {
        d.on_line(&v.to_string())
    }

    fn ready(d: &mut ClaudeDriver) {
        let step = d.start(&ctx(None));
        let init: Value = serde_json::from_str(&step.writes[0]).unwrap();
        assert_eq!(init["request"]["subtype"], "initialize");
        let rid = init["request_id"].as_str().unwrap().to_string();
        let s = feed(
            d,
            json!({"type":"control_response","response":{"subtype":"success","request_id":rid,"response":{}}}),
        );
        assert!(matches!(s.events[0], DriverEvent::Ready { .. }));
    }

    fn ack(d: &mut ClaudeDriver, step: &DriverStep) -> DriverStep {
        assert_eq!(
            step.writes.len(),
            1,
            "user input cannot precede control acknowledgement"
        );
        let request: Value = serde_json::from_str(&step.writes[0]).unwrap();
        feed(
            d,
            json!({"type":"control_response","response":{"subtype":"success","request_id":request["request_id"],"response":{}}}),
        )
    }

    #[test]
    fn late_init_cannot_redirect_a_resumed_claude_thread() {
        let mut driver = ClaudeDriver::new();
        let init = driver.start(&ctx(Some("saved")));
        ack(&mut driver, &init);
        driver
            .prompt("turn", &RuntimePromptReq::of("hello"))
            .unwrap();
        let child = feed(
            &mut driver,
            json!({"type":"system","subtype":"init","session_id":"child","parent_tool_use_id":"tool"}),
        );
        assert!(child.events.is_empty());
        let step = feed(
            &mut driver,
            json!({"type":"system","subtype":"init","session_id":"other"}),
        );
        assert!(matches!(step.events.as_slice(), [DriverEvent::Fatal(_)]));
        assert_eq!(driver.session_id.as_deref(), Some("saved"));
        assert!(step.writes.is_empty());
    }

    #[test]
    fn cancelled_control_does_not_release_old_input_or_change_the_next_turn_policy() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        let edit = RuntimePromptReq {
            access_mode: Some(RuntimeAccessMode::AutoAcceptEdits),
            ..RuntimePromptReq::of("never send")
        };
        let change = d.prompt("first", &edit).unwrap();
        let interrupted = d.interrupt();
        assert!(matches!(
            interrupted.events.last(),
            Some(DriverEvent::Terminal {
                status: TurnTerminalStatus::Interrupted,
                ..
            })
        ));
        let next = d
            .prompt("second", &RuntimePromptReq::of("new input"))
            .unwrap();
        assert!(next.writes.is_empty());
        let restore = ack(&mut d, &change);
        let w: Value = serde_json::from_str(&restore.writes[0]).unwrap();
        assert_eq!(w["request"]["mode"], "default");
        let input = ack(&mut d, &restore);
        assert!(input.writes[0].contains("new input"));
    }

    #[test]
    fn rejected_plan_mode_never_sends_input() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        let req = RuntimePromptReq {
            plan: true,
            ..RuntimePromptReq::of("design only")
        };
        let change = d.prompt("first", &req).unwrap();
        let control: Value = serde_json::from_str(&change.writes[0]).unwrap();
        assert_eq!(control["request"]["mode"], "plan");
        let failure = feed(
            &mut d,
            json!({"type":"control_response","response":{"request_id":control["request_id"],"subtype":"error","error":"no plan mode"}}),
        );
        assert!(failure.writes.is_empty());
        assert!(matches!(failure.events.as_slice(), [DriverEvent::Fatal(_)]));
    }

    #[test]
    fn claude_plan_change_waits_for_the_next_prompt() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        let normal = RuntimePromptReq::of("go");
        let plan = RuntimePromptReq {
            plan: true,
            ..RuntimePromptReq::of("plan")
        };
        d.prompt("t", &normal).unwrap();
        assert!(d.steer(&plan).is_err());
        assert!(d.steer(&normal).is_ok());
        feed(&mut d, json!({"type":"result","subtype":"success"}));
        let change = d.prompt("u", &plan).unwrap();
        ack(&mut d, &change);
        assert!(d.steer(&normal).is_err());
        assert!(d.steer(&plan).is_ok());
    }

    #[test]
    fn replayed_root_frames_after_adoption_do_not_reopen_or_end_a_turn() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        let msg = json!({"type":"assistant","uuid":"first","message":{"id":"m","content":[{"type":"text","text":"hello"}]}});
        let result = json!({"type":"result","uuid":"end","subtype":"success"});
        assert_eq!(items(&feed(&mut d, msg.clone())).len(), 1);
        feed(&mut d, result.clone());
        let mut restored = ClaudeDriver::new();
        restored.restore_state(&d.snapshot_state()).unwrap();
        assert!(feed(&mut restored, msg).events.is_empty());
        restored
            .prompt("u", &RuntimePromptReq::of("again"))
            .unwrap();
        assert!(feed(&mut restored, result).events.is_empty());
        assert_eq!(restored.turn_id.as_deref(), Some("u"));
    }

    #[test]
    fn trailing_stop_and_user_echo_cannot_open_an_empty_turn() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        feed(&mut d, json!({"type":"result","subtype":"success"}));
        for frame in [
            json!({"type":"stream_event","event":{"type":"message_stop"}}),
            json!({"type":"user","message":{"content":"go"}}),
        ] {
            assert!(feed(&mut d, frame).events.is_empty());
        }
        assert!(d.prompt("u", &RuntimePromptReq::of("next")).is_ok());
    }

    #[test]
    fn replayed_stream_frames_after_adoption_cannot_duplicate_or_reopen_text() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        let start = json!({"type":"stream_event","uuid":"s","event":{"type":"content_block_start","index":0,"content_block":{"type":"text"}}});
        let delta = json!({"type":"stream_event","uuid":"d","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello"}}});
        feed(&mut d, start.clone());
        feed(&mut d, delta.clone());
        let mut restored = ClaudeDriver::new();
        restored.restore_state(&d.snapshot_state()).unwrap();
        assert!(feed(&mut restored, delta).events.is_empty());
        let step = feed(
            &mut restored,
            json!({"type":"result","uuid":"end","subtype":"success"}),
        );
        assert!(
            matches!(&items(&step)[..], [i] if matches!(&i.kind, TurnItemKind::AssistantMessage{text,..} if text=="hello"))
        );
        assert!(feed(&mut restored, start).events.is_empty());
        assert!(restored.prompt("u", &RuntimePromptReq::of("next")).is_ok());
    }

    #[test]
    fn rejected_effort_is_sent_again_when_reselected() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        let req = RuntimePromptReq {
            effort: Some("high".into()),
            ..RuntimePromptReq::of("first")
        };
        d.prompt("t", &req).unwrap();
        let id = d.control.as_ref().unwrap().0.clone();
        feed(
            &mut d,
            json!({"type":"control_response","response":{"request_id":id,"subtype":"error","error":"refused"}}),
        );
        feed(&mut d, json!({"type":"result","subtype":"success"}));
        let retry = d.prompt("u", &req).unwrap();
        let first: Value = serde_json::from_str(&retry.writes[0]).unwrap();
        assert_eq!(first["request"]["settings"]["effortLevel"], "high");
    }

    #[test]
    fn streamed_thinking_does_not_suppress_the_final_answer() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        for event in [
            json!({"type":"message_start","message":{"id":"m"}}),
            json!({"type":"content_block_start","content_block":{"type":"thinking"}}),
            json!({"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"why"}}),
            json!({"type":"content_block_stop"}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text"}}),
            json!({"type":"content_block_stop","index":1}),
        ] {
            feed(&mut d, json!({"type":"stream_event","event":event}));
        }
        let s = feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m","content":[{"type":"thinking","thinking":"why"},{"type":"text","text":"answer"}]}}),
        );
        assert!(
            matches!(&items(&s)[..],[i] if matches!(&i.kind, TurnItemKind::AssistantMessage{text,..} if text=="answer"))
        );
    }

    #[test]
    fn launch_is_the_sdk_argv_with_a_fresh_or_resumed_session() {
        let d = ClaudeDriver::new();
        let fresh = d.launch(&ctx(None));
        assert_eq!(fresh.program, "claude");
        for flag in [
            "--input-format",
            "--permission-prompt-tool",
            "--include-partial-messages",
            "--session-id",
        ] {
            assert!(fresh.args.iter().any(|a| a == flag), "{flag}");
        }
        let pm = fresh
            .args
            .iter()
            .position(|a| a == "--permission-mode")
            .unwrap();
        assert_eq!(fresh.args[pm + 1], "default");
        assert!(!fresh.args.iter().any(|a| a.contains("dangerously")));
        let resumed = d.launch(&ctx(Some("abc")));
        let r = resumed.args.iter().position(|a| a == "--resume").unwrap();
        assert_eq!(resumed.args[r + 1], "abc");
        assert!(!resumed.args.iter().any(|a| a == "--session-id"));
    }

    #[test]
    fn model_and_effort_switch_live_before_an_image_prompt() {
        let mut d = ClaudeDriver::new();
        ready(&mut d); // launched on `haiku`
        let req = RuntimePromptReq {
            model: Some("sonnet".into()),
            effort: Some("high".into()),
            images: vec![otto_core::agent_runtime::PromptImage {
                mime: "image/png".into(),
                data_base64: "AAAA".into(),
                name: None,
            }],
            ..RuntimePromptReq::of("what is this?")
        };
        let s = d.prompt("t1", &req).unwrap();
        assert_eq!(s.writes.len(), 1);
        let model: Value = serde_json::from_str(&s.writes[0]).unwrap();
        assert_eq!(
            model["request"],
            json!({"subtype":"set_model","model":"sonnet"})
        );
        let e = feed(
            &mut d,
            json!({"type":"control_response","response":{"subtype":"error","request_id":model["request_id"],"error":"no such model"}}),
        );
        assert!(e.writes.is_empty(), "no fallback to a different model");
        assert!(
            matches!(&e.events[0], DriverEvent::Error(f) if f.message == "no such model"
            && f.code.as_deref() == Some(otto_core::agent_runtime::MODEL_SWITCH_REFUSED))
        );
        assert!(matches!(
            e.events.last(),
            Some(DriverEvent::Terminal {
                status: TurnTerminalStatus::Failed,
                ..
            })
        ));
        let retry = d.prompt("t2", &req).unwrap();
        let effort = ack(&mut d, &retry);
        let control: Value = serde_json::from_str(&effort.writes[0]).unwrap();
        assert_eq!(
            control["request"]["settings"],
            json!({"effortLevel":"high"})
        );
        let accepted = ack(&mut d, &effort);
        assert!(effort.dispatch_turn.is_none());
        assert_eq!(accepted.dispatch_turn.as_deref(), Some("t2"));
        assert!(
            matches!(&accepted.events[0], DriverEvent::EffortApplied { level, .. } if level == "high")
        );
        let user: Value = serde_json::from_str(&accepted.writes[0]).unwrap();
        let content = &user["message"]["content"];
        assert_eq!(
            content[0]["source"],
            json!({"type":"base64","media_type":"image/png","data":"AAAA"})
        );
        assert_eq!(content[1]["text"], "what is this?");
        feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false}),
        );
        let s = d.prompt("t3", &req).unwrap();
        assert_eq!(s.writes.len(), 1);
        assert!(d.switches_model_live());
    }

    #[test]
    fn prompt_streams_text_and_completes() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        let s = d.prompt("t1", &RuntimePromptReq::of("hi")).unwrap();
        let user: Value = serde_json::from_str(&s.writes[0]).unwrap();
        assert_eq!(user["message"]["content"][0]["text"], "hi");
        feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}},"parent_tool_use_id":null}),
        );
        feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}),
        );
        let s = feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hel"}},"parent_tool_use_id":null}),
        );
        let DriverEvent::TurnItem(i) = &s.events[0] else {
            panic!()
        };
        assert!(i.is_streaming());
        let s = feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}},"parent_tool_use_id":null}),
        );
        let DriverEvent::TurnItem(i) = &s.events[0] else {
            panic!()
        };
        assert!(matches!(&i.kind, TurnItemKind::AssistantMessage { text, .. } if text == "hello"));
        let s = feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"content_block_stop","index":0},"parent_tool_use_id":null}),
        );
        let DriverEvent::TurnItem(i) = &s.events[0] else {
            panic!()
        };
        assert!(!i.is_streaming() && i.status == TurnItemStatus::Completed);
        // The full assistant frame repeats the streamed text: not re-emitted.
        let s = feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"hello"}]},"parent_tool_use_id":null}),
        );
        assert!(s.events.is_empty());
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false,"stop_reason":"end_turn","usage":{"input_tokens":2,"cache_read_input_tokens":10,"output_tokens":3}}),
        );
        assert!(
            matches!(&s.events[0], DriverEvent::Usage(u) if u.input_tokens == 12 && u.output_tokens == 3)
        );
        assert!(matches!(
            s.events[1],
            DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                ..
            }
        ));
    }

    #[test]
    fn permission_round_trip_maps_decisions_like_t3code() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("write")).unwrap();
        let s = feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"tu1","name":"Write","input":{"file_path":"/w/a.txt","content":"x"}}]},"parent_tool_use_id":null}),
        );
        let DriverEvent::TurnItem(tool) = &s.events[0] else {
            panic!()
        };
        assert!(
            matches!(&tool.kind, TurnItemKind::FileChange { file_name, .. } if file_name == "/w/a.txt")
        );
        let ask = json!({"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"/w/a.txt","content":"x"},"permission_suggestions":[{"type":"setMode","mode":"acceptEdits","destination":"session"}],"tool_use_id":"tu1"}});
        let s = feed(&mut d, ask.clone());
        let DriverEvent::Request { id, kind, .. } = &s.events[0] else {
            panic!()
        };
        assert_eq!(*kind, RequestKind::FileChange);
        assert_eq!(id, "claude-r1");
        // accept-for-session never forwards the setMode suggestion.
        let s = d
            .respond("claude-r1", ApprovalDecision::AcceptForSession)
            .unwrap();
        let r: Value = serde_json::from_str(&s.writes[0]).unwrap();
        assert_eq!(r["response"]["request_id"], "r1");
        let pr = &r["response"]["response"];
        assert_eq!(pr["behavior"], "allow");
        assert_eq!(pr["updatedPermissions"][0]["type"], "addRules");
        assert_eq!(pr["updatedPermissions"][0]["rules"][0]["toolName"], "Write");
        // decline / cancel
        feed(&mut d, ask.clone());
        let s = d.respond("claude-r1", ApprovalDecision::Decline).unwrap();
        let r: Value = serde_json::from_str(&s.writes[0]).unwrap();
        assert_eq!(r["response"]["response"]["behavior"], "deny");
        assert!(r["response"]["response"].get("interrupt").is_none());
        // A reason goes back to the agent; the call is what the CLI sent.
        feed(&mut d, ask.clone());
        let (tool, input) = d.asked_call("claude-r1").unwrap();
        assert_eq!((tool, &input["file_path"]), ("Write", &json!("/w/a.txt")));
        let s = d.decline("claude-r1", "Use a full path").unwrap();
        let r: Value = serde_json::from_str(&s.writes[0]).unwrap();
        assert_eq!(r["response"]["response"]["behavior"], "deny");
        assert_eq!(r["response"]["response"]["message"], "Use a full path");
        assert!(d.asked_call("claude-r1").is_none());
        feed(&mut d, ask);
        let s = d.respond("claude-r1", ApprovalDecision::Cancel).unwrap();
        let r: Value = serde_json::from_str(&s.writes[0]).unwrap();
        assert_eq!(r["response"]["response"]["interrupt"], true);
        // The tool result settles the tool item.
        let s = feed(
            &mut d,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu1","content":"denied","is_error":true}]},"parent_tool_use_id":null}),
        );
        let DriverEvent::TurnItem(i) = &s.events[0] else {
            panic!()
        };
        assert_eq!(i.status, TurnItemStatus::Failed);
    }

    /// T3 Code #33151 / #24334: `api_retry` is the turn's one retry row,
    /// compaction one row that settles at `compact_boundary`.
    #[test]
    fn api_retry_and_compaction_are_one_row_each() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("x")).unwrap();
        let r1 = items(&feed(
            &mut d,
            json!({"type":"system","subtype":"api_retry","attempt":1,"max_retries":10,"retry_delay_ms":500,"error_status":529,"error":"overloaded"}),
        ));
        let r2 = items(&feed(
            &mut d,
            json!({"type":"system","subtype":"api_retry","attempt":2,"max_retries":10,"error":"overloaded"}),
        ));
        assert_eq!(r1[0].id, r2[0].id, "updated in place");
        assert!(r2[0].id.ends_with(crate::driver::RETRY_NOTICE_SUFFIX));
        assert!(
            matches!(&r2[0].kind, TurnItemKind::SystemNotice { message, .. }
            if message == "Provider retry 2 of 10 · overloaded")
        );
        let c1 = items(&feed(
            &mut d,
            json!({"type":"system","subtype":"status","status":"compacting"}),
        ));
        assert_eq!(c1[0].status, TurnItemStatus::Running);
        let c2 = items(&feed(
            &mut d,
            json!({"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto","pre_tokens":150000}}),
        ));
        assert_eq!(
            (c1[0].id.as_str(), c2[0].status),
            (c2[0].id.as_str(), TurnItemStatus::Completed)
        );
        assert!(
            matches!(&c2[0].kind, TurnItemKind::SystemNotice { message, .. } if message == "Context compacted")
        );
    }

    #[test]
    fn interrupt_cancels_open_questions_then_sends_the_interrupt_request() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("x")).unwrap();
        feed(
            &mut d,
            json!({"type":"control_request","request_id":"r9","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}),
        );
        let s = d.interrupt();
        let deny: Value = serde_json::from_str(&s.writes[0]).unwrap();
        assert_eq!(deny["response"]["response"]["interrupt"], true);
        let int: Value = serde_json::from_str(&s.writes[1]).unwrap();
        assert_eq!(int["request"]["subtype"], "interrupt");
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"error_during_execution","is_error":true,"errors":["Request was interrupted"]}),
        );
        assert!(matches!(
            s.events.last(),
            Some(DriverEvent::Terminal {
                status: TurnTerminalStatus::Interrupted,
                ..
            })
        ));
    }

    #[test]
    fn cli_withdrawn_question_closes_the_request_and_todowrite_is_the_plan() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("x")).unwrap();
        feed(
            &mut d,
            json!({"type":"control_request","request_id":"r2","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}),
        );
        let s = feed(
            &mut d,
            json!({"type":"control_cancel_request","request_id":"r2"}),
        );
        assert!(matches!(
            &s.events[0],
            DriverEvent::RequestClosed { request_id, status: RuntimeRequestStatus::Cancelled } if request_id == "claude-r2"
        ));
        let s = feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m2","content":[{"type":"tool_use","id":"tu2","name":"TodoWrite","input":{"todos":[{"content":"a","status":"in_progress"},{"content":"b","status":"pending"}]}}]},"parent_tool_use_id":null}),
        );
        let DriverEvent::Plan { steps, .. } = &s.events[0] else {
            panic!()
        };
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].status, PlanStepStatus::Running);
        // A subagent this driver never saw launched is not projected.
        let s = feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m3","content":[{"type":"text","text":"sub"}]},"parent_tool_use_id":"tu-agent"}),
        );
        assert!(s.events.is_empty());
    }

    #[test]
    fn access_modes_map_to_permission_modes_and_switch_live() {
        let at = |access_mode| LaunchContext {
            mcp_servers: Vec::new(),
            access_mode,
            ..ctx(None)
        };
        let mode_of = |spec: &LaunchSpec| {
            let pm = spec
                .args
                .iter()
                .position(|a| a == "--permission-mode")
                .unwrap();
            spec.args[pm + 1].clone()
        };
        let d = ClaudeDriver::new();
        let edits = d.launch(&at(RuntimeAccessMode::AutoAcceptEdits));
        assert_eq!(mode_of(&edits), "acceptEdits");
        assert!(!edits.args.iter().any(|a| a.contains("dangerously")));
        let full = d.launch(&at(RuntimeAccessMode::FullAccess));
        assert_eq!(mode_of(&full), "bypassPermissions");
        assert!(full
            .args
            .contains(&"--allow-dangerously-skip-permissions".to_string()));
        assert!(!full
            .args
            .contains(&"--dangerously-skip-permissions".to_string()));

        // Launched in approval-required: edits switch live, bypass respawns.
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        assert!(d.switches_access_live(RuntimeAccessMode::AutoAcceptEdits));
        assert!(!d.switches_access_live(RuntimeAccessMode::FullAccess));
        let req = RuntimePromptReq {
            access_mode: Some(RuntimeAccessMode::AutoAcceptEdits),
            ..RuntimePromptReq::of("go")
        };
        let s = d.prompt("t1", &req).unwrap();
        let w: Value = serde_json::from_str(&s.writes[0]).unwrap();
        assert_eq!(
            w["request"],
            json!({"subtype":"set_permission_mode","mode":"acceptEdits"})
        );
        let user = ack(&mut d, &s);
        assert!(user.writes[0].contains("go"));
        feed(&mut d, json!({"type":"result","subtype":"success"}));
        assert_eq!(d.prompt("t2", &req).unwrap().writes.len(), 1, "unchanged");
        // Launched in full access: every mode switches live.
        let mut d = ClaudeDriver::new();
        d.start(&at(RuntimeAccessMode::FullAccess));
        assert!(d.switches_access_live(RuntimeAccessMode::FullAccess));
    }

    #[test]
    fn parallel_questions_are_all_live_and_answer_out_of_order() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        let pdf = RuntimePromptReq {
            files: vec![otto_core::agent_runtime::PromptFile {
                path: None,
                mime: "application/pdf".into(),
                name: "spec.pdf".into(),
                data_base64: "JVBERg==".into(),
            }],
            ..RuntimePromptReq::of("fetch both")
        };
        let s = d.prompt("t1", &pdf).unwrap();
        let user: Value = serde_json::from_str(&s.writes[0]).unwrap();
        assert_eq!(
            user["message"]["content"][0],
            json!({"type":"document","title":"spec.pdf","source":{"type":"base64","media_type":"application/pdf","data":"JVBERg=="}})
        );
        feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m1","content":[
                {"type":"tool_use","id":"tu1","name":"WebFetch","input":{"url":"https://a"}},
                {"type":"tool_use","id":"tu2","name":"WebFetch","input":{"url":"https://b"}}]},"parent_tool_use_id":null}),
        );
        for (r, tu) in [("r1", "tu1"), ("r2", "tu2")] {
            let s = feed(
                &mut d,
                json!({"type":"control_request","request_id":r,"request":{"subtype":"can_use_tool","tool_name":"WebFetch","input":{"url":"x"},"tool_use_id":tu}}),
            );
            let want = format!("t1:tool:{tu}");
            assert!(
                matches!(&s.events[0], DriverEvent::Request { tool_item_id: Some(t), .. } if *t == want)
            );
        }
        let second = d.respond("claude-r2", ApprovalDecision::Decline).unwrap();
        let first = d.respond("claude-r1", ApprovalDecision::Accept).unwrap();
        let rid =
            |s: &DriverStep| -> Value { serde_json::from_str::<Value>(&s.writes[0]).unwrap() };
        assert_eq!(rid(&second)["response"]["request_id"], "r2");
        assert_eq!(rid(&first)["response"]["request_id"], "r1");
        // The declined fetch fails with the CLI's text as its error.
        let s = feed(
            &mut d,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu2","content":[{"type":"text","text":"  User declined tool execution.  "}],"is_error":true}]},"parent_tool_use_id":null}),
        );
        let DriverEvent::TurnItem(i) = &s.events[0] else {
            panic!()
        };
        assert_eq!(i.status, TurnItemStatus::Failed);
        assert_eq!(i.error.as_deref(), Some("User declined tool execution."));
        assert!(matches!(&i.kind, TurnItemKind::WebSearch { .. }));
    }

    fn bg_lists(s: &DriverStep) -> Vec<Vec<BackgroundTask>> {
        s.events
            .iter()
            .filter_map(|e| match e {
                DriverEvent::BackgroundTasks(l) => Some(l.clone()),
                _ => None,
            })
            .collect()
    }

    fn items(s: &DriverStep) -> Vec<TurnItem> {
        s.events
            .iter()
            .filter_map(|e| match e {
                DriverEvent::TurnItem(i) => Some(i.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn background_bash_stays_pending_past_its_turn_until_its_notification() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("run it")).unwrap();
        feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"tu1","name":"Bash","input":{"command":"sleep 300","description":"Wait five minutes","run_in_background":true}}]},"parent_tool_use_id":null}),
        );
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"tu1","description":"Wait five minutes","task_type":"local_bash"}),
        );
        let l = bg_lists(&s);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0][0].id, "b1");
        assert_eq!(l[0][0].kind, "command");
        assert_eq!(l[0][0].item_id.as_deref(), Some("t1:tool:tu1"));
        // The launch result settles the tool call; the task runs on.
        let s = feed(
            &mut d,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu1","content":"Command running in background with ID: b1. Output is being written to: /tmp/b1"}]},"parent_tool_use_id":null}),
        );
        assert_eq!(items(&s)[0].status, TurnItemStatus::Completed);
        assert!(bg_lists(&s).is_empty(), "no change");
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false}),
        );
        assert!(matches!(
            s.events.last(),
            Some(DriverEvent::Terminal { .. })
        ));
        assert_eq!(d.background_list().len(), 1);
        // Done: a notice, the list empties.
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_notification","task_id":"b1","tool_use_id":"tu1","status":"completed","summary":"exit 0","output_file":"/tmp/b1"}),
        );
        let notice = &items(&s)[0];
        assert!(matches!(
            &notice.kind,
            TurnItemKind::SystemNotice {
                message,
                task_settlement: Some(ts),
            } if message == "Background command finished: Wait five minutes"
                && ts.status == "completed"
        ));
        assert_eq!(notice.turn_id, None, "no turn running");
        assert_eq!(bg_lists(&s), vec![Vec::<BackgroundTask>::new()]);
        // A duplicate notification changes nothing.
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_notification","task_id":"b1","status":"completed"}),
        );
        assert!(bg_lists(&s).is_empty() && items(&s).is_empty());
    }

    #[test]
    fn root_output_after_result_opens_an_auto_turn_its_result_ends() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("go")).unwrap();
        feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false}),
        );
        // Trailing frames that are not root output open nothing.
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_summary","detail":null}),
        );
        assert!(s.events.is_empty());
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false}),
        );
        assert!(
            !s.events
                .iter()
                .any(|e| matches!(e, DriverEvent::Terminal { .. })),
            "a result with no turn open ends nothing"
        );
        let s = feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m9"}},"parent_tool_use_id":null}),
        );
        let DriverEvent::TurnStarted { turn_id } = &s.events[0] else {
            panic!("{:?}", s.events)
        };
        let auto = turn_id.clone();
        // The person's prompt waits: one turn at a time.
        assert!(d.prompt("t2", &RuntimePromptReq::of("hi")).is_err());
        let s = feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m9","content":[{"type":"tool_use","id":"tu9","name":"Read","input":{"file_path":"/w/a"}}]},"parent_tool_use_id":null}),
        );
        assert_eq!(items(&s)[0].id, format!("{auto}:tool:tu9"));
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false}),
        );
        assert!(matches!(
            s.events.last(),
            Some(DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                ..
            })
        ));
        assert!(d.prompt("t2", &RuntimePromptReq::of("hi")).is_ok());
    }

    #[test]
    fn a_launch_result_alone_tracks_background_work_on_older_clis() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("go")).unwrap();
        feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"tu1","name":"Bash","input":{"command":"npm test","run_in_background":true}}]},"parent_tool_use_id":null}),
        );
        let s = feed(
            &mut d,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu1","content":"Command running in background with ID: bash_7. Output is being written to: /tmp/x."}]},"parent_tool_use_id":null}),
        );
        let l = bg_lists(&s);
        assert_eq!(l[0][0].id, "bash_7");
        assert_eq!(l[0][0].label, "npm test");
        // A later task_started for the same call keeps one entry.
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_started","task_id":"bash_7","tool_use_id":"tu1","description":"Run tests","task_type":"local_bash"}),
        );
        assert_eq!(bg_lists(&s)[0].len(), 1);
        // A foreground task is not background work — until it is moved there.
        feed(
            &mut d,
            json!({"type":"system","subtype":"task_started","task_id":"f1","tool_use_id":"tu2","description":"build","task_type":"local_bash"}),
        );
        assert_eq!(d.background_list().len(), 1);
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_updated","task_id":"f1","patch":{"is_backgrounded":true}}),
        );
        assert_eq!(bg_lists(&s)[0].len(), 2);
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_updated","task_id":"f1","patch":{"status":"killed"}}),
        );
        assert_eq!(bg_lists(&s)[0].len(), 1);
        assert!(items(&s).iter().any(|i| matches!(
            &i.kind,
            TurnItemKind::SystemNotice {
                message,
                task_settlement: Some(ts),
            } if message.starts_with("Background command stopped") && ts.status == "stopped"
        )));
    }

    /// A person's Stop on a background task: the control protocol's
    /// `stop_task`; its answer (accepted, or "callback not registered")
    /// goes back to the runtime, and the CLI's own `killed` frame ends it.
    #[test]
    fn stop_task_sends_the_control_request_and_relays_its_answer() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("go")).unwrap();
        feed(
            &mut d,
            json!({"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"tu1","description":"npm run dev","task_type":"local_bash","is_backgrounded":true}),
        );
        assert_eq!(d.background_list().len(), 1);
        assert!(matches!(d.stop_task("nope"), TaskStop::Unsupported));
        let TaskStop::Native(step) = d.stop_task("b1") else {
            panic!("a listed task stops natively");
        };
        let req: Value = serde_json::from_str(&step.writes[0]).unwrap();
        assert_eq!(
            req["request"],
            json!({"subtype": "stop_task", "task_id": "b1"})
        );
        let rid = req["request_id"].as_str().unwrap().to_string();
        let s = feed(
            &mut d,
            json!({"type":"control_response","response":{"subtype":"success","request_id":rid,"response":{}}}),
        );
        assert_eq!(
            s.events,
            vec![DriverEvent::TaskStopAnswered {
                task_id: "b1".into(),
                error: None
            }]
        );
        // A CLI without the callback refuses: the refusal is relayed.
        let TaskStop::Native(step) = d.stop_task("b1") else {
            panic!("still listed");
        };
        let req: Value = serde_json::from_str(&step.writes[0]).unwrap();
        let rid = req["request_id"].as_str().unwrap().to_string();
        let s = feed(
            &mut d,
            json!({"type":"control_response","response":{"subtype":"error","request_id":rid,"error":"stop_task is not supported in this context (callback not registered)"}}),
        );
        assert!(matches!(
            &s.events[..],
            [DriverEvent::TaskStopAnswered { task_id, error: Some(e) }]
                if task_id == "b1" && e.contains("callback not registered")
        ));
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_notification","task_id":"b1","status":"killed"}),
        );
        assert!(bg_lists(&s).last().is_some_and(Vec::is_empty));
    }

    /// "Allow for this session" says what it allows: a Bash command with no
    /// CLI suggestion is scoped to that command, any other tool to all calls.
    #[test]
    fn allow_for_session_without_suggestions_is_scoped_and_labelled_truthfully() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("go")).unwrap();
        let label = |s: &DriverStep| match &s.events.last() {
            Some(DriverEvent::Request { options, .. }) => options
                .iter()
                .find(|o| o.decision == ApprovalDecision::AcceptForSession)
                .map(|o| o.label.clone())
                .unwrap(),
            other => panic!("not a request: {other:?}"),
        };
        let s = feed(
            &mut d,
            json!({"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm -rf build"},"tool_use_id":"tu1"}}),
        );
        assert_eq!(label(&s), "Allow this command for this session");
        let w = d
            .respond("claude-r1", ApprovalDecision::AcceptForSession)
            .unwrap();
        let r: Value = serde_json::from_str(&w.writes[0]).unwrap();
        assert_eq!(
            r["response"]["response"]["updatedPermissions"][0]["rules"][0],
            json!({"toolName": "Bash", "ruleContent": "rm -rf build"})
        );
        let s = feed(
            &mut d,
            json!({"type":"control_request","request_id":"r2","request":{"subtype":"can_use_tool","tool_name":"WebFetch","input":{"url":"https://x"},"tool_use_id":"tu2"}}),
        );
        assert_eq!(label(&s), "Allow all WebFetch calls for this session");
        let s = feed(
            &mut d,
            json!({"type":"control_request","request_id":"r3","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"permission_suggestions":[{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"ls:*"}],"behavior":"allow","destination":"localSettings"}],"tool_use_id":"tu3"}}),
        );
        assert_eq!(label(&s), "Allow for this session");
    }

    #[test]
    fn a_background_subagent_is_a_card_with_its_activity_nested_until_its_task_ends() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("sweep")).unwrap();
        let s = feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"tuA","name":"Agent","input":{"description":"PR sweep","prompt":"Sweep PRs","subagent_type":"general-purpose","run_in_background":true}}]},"parent_tool_use_id":null}),
        );
        let card = &items(&s)[0];
        assert_eq!(card.id, "t1:tool:tuA");
        assert!(card.is_background_open());
        assert!(
            matches!(&card.kind, TurnItemKind::Subagent { description: Some(dsc), background: true, .. } if dsc == "PR sweep")
        );
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_started","task_id":"a1","tool_use_id":"tuA","description":"PR sweep","task_type":"local_agent","is_backgrounded":true}),
        );
        assert_eq!(bg_lists(&s)[0][0].kind, "agent");
        assert_eq!(bg_lists(&s)[0][0].item_id.as_deref(), Some("t1:tool:tuA"));
        // Its own frames nest under the card (its stream events are skipped).
        let s = feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"s1"}},"parent_tool_use_id":"tuA"}),
        );
        assert!(s.events.is_empty());
        let s = feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"s1","content":[{"type":"text","text":"Looking"},{"type":"tool_use","id":"tuR","name":"Read","input":{"file_path":"/w/a"}}]},"parent_tool_use_id":"tuA"}),
        );
        let it = items(&s);
        assert!(it[..2]
            .iter()
            .all(|i| i.parent_item_id.as_deref() == Some("t1:tool:tuA")
                && i.turn_id.as_deref() == Some("t1")));
        assert!(
            matches!(&it[2].kind, TurnItemKind::Subagent { tool_uses: 1, last_tool: Some(t), .. } if t == "Read")
        );
        // A subagent's permission request points at ITS tool.
        let s = feed(
            &mut d,
            json!({"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Read","input":{"file_path":"/w/a"},"tool_use_id":"tuR"}}),
        );
        assert!(
            matches!(&s.events[0], DriverEvent::Request { tool_item_id: Some(t), .. } if t == "t1:tool:tuR")
        );
        let s = feed(
            &mut d,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tuR","content":"# a"}]},"parent_tool_use_id":"tuA"}),
        );
        assert_eq!(items(&s)[0].status, TurnItemStatus::Completed);
        // Launched: the card runs on past the turn.
        let s = feed(
            &mut d,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tuA","content":"Async agent launched successfully. agentId: x1"}]},"parent_tool_use_id":null}),
        );
        assert_eq!(items(&s)[0].status, TurnItemStatus::Running);
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false}),
        );
        assert!(!items(&s).iter().any(|i| i.id == "t1:tool:tuA"));
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_progress","task_id":"a1","tool_use_id":"tuA","last_tool_name":"Grep","usage":{"tool_uses":4}}),
        );
        assert!(matches!(
            &items(&s)[0].kind,
            TurnItemKind::Subagent { tool_uses: 4, .. }
        ));
        let s = feed(
            &mut d,
            json!({"type":"system","subtype":"task_notification","task_id":"a1","tool_use_id":"tuA","status":"completed","summary":"Found 2 open PRs"}),
        );
        let card = &items(&s)[0];
        assert_eq!(card.status, TurnItemStatus::Completed);
        assert_eq!(card.turn_id.as_deref(), Some("t1"), "stays in its turn");
        assert!(
            matches!(&card.kind, TurnItemKind::Subagent { output: Some(o), .. } if o == "Found 2 open PRs")
        );
        assert_eq!(bg_lists(&s), vec![Vec::<BackgroundTask>::new()]);
    }

    #[test]
    fn a_foreground_subagent_completes_with_its_tool_result() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("look")).unwrap();
        feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"tuA","name":"Task","input":{"description":"Find files","prompt":"find"}}]},"parent_tool_use_id":null}),
        );
        feed(
            &mut d,
            json!({"type":"system","subtype":"task_started","task_id":"a1","tool_use_id":"tuA","task_type":"local_agent"}),
        );
        assert!(d.background_list().is_empty());
        let s = feed(
            &mut d,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tuA","content":[{"type":"text","text":"3 files"}]}]},"parent_tool_use_id":null}),
        );
        let card = &items(&s)[0];
        assert_eq!(card.status, TurnItemStatus::Completed);
        assert!(
            matches!(&card.kind, TurnItemKind::Subagent { output: Some(o), background: false, .. } if o == "3 files")
        );
    }

    #[test]
    fn steering_writes_the_message_into_the_running_turn_only() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        assert!(d.steer(&RuntimePromptReq::of("more")).is_err(), "idle");
        d.prompt("t1", &RuntimePromptReq::of("go")).unwrap();
        let s = d.steer(&RuntimePromptReq::of("also check b")).unwrap();
        let w: Value = serde_json::from_str(&s.writes[0]).unwrap();
        assert_eq!(w["type"], "user");
        assert_eq!(w["message"]["content"][0]["text"], "also check b");
        assert!(s.events.is_empty());
        // T3 Code #34564: a model picked with the steer switches the running
        // turn first (stdin order); the same model again sends nothing.
        let req = RuntimePromptReq {
            model: Some("opus".into()),
            ..RuntimePromptReq::of("use opus")
        };
        let s = d.steer(&req).unwrap();
        let w: Vec<Value> = s
            .writes
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            w[0]["request"],
            json!({"subtype":"set_model","model":"opus"})
        );
        let sent = ack(&mut d, &s);
        let steer: Value = serde_json::from_str(&sent.writes[0]).unwrap();
        assert_eq!(steer["message"]["content"][0]["text"], "use opus");
        assert!(
            matches!(&sent.events[0], DriverEvent::Interjection{ item_id, status:TurnItemStatus::Completed } if Some(item_id) == s.pending_steer_id.as_ref())
        );
        assert_eq!(d.steer(&req).unwrap().writes.len(), 1);
    }
    #[test]
    fn ask_user_question_is_not_a_permission_and_returns_updated_input() {
        use otto_core::agent_runtime::QuestionAnswer;
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        let s = feed(
            &mut d,
            json!({"type":"control_request","request_id":"q-raw","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"tu-q","input":{"questions":[{"header":"Targets","question":"Which targets?","multiSelect":true,"options":[{"label":"A"},{"label":"B"}]}]}}}),
        );
        let DriverEvent::Question { id, .. } = &s.events[0] else {
            panic!("question event missing")
        };
        assert!(d.respond(id, ApprovalDecision::AcceptForSession).is_err());
        let response = d
            .respond_question(
                id,
                &[QuestionAnswer::Multi {
                    question_id: "Which targets?".into(),
                    values: vec!["A".into(), "B".into()],
                }],
            )
            .unwrap();
        let value: Value = serde_json::from_str(&response.writes[0]).unwrap();
        assert_eq!(value["response"]["request_id"], "q-raw");
        let result = &value["response"]["response"];
        assert_eq!(result["updatedInput"]["answers"]["Which targets?"], "A, B");
        assert_eq!(result["updatedInput"]["questions"][0]["multiSelect"], true);
        assert!(result.get("updatedPermissions").is_none());
    }
    /// An MCP server's elicitation (Claude's `elicitation` control request)
    /// is a question in the thread; the answer goes back as
    /// `{action:"accept", content}`, a skip as the dismiss action, and a URL
    /// form is declined at once.
    #[test]
    fn an_mcp_elicitation_is_a_question_and_the_answer_is_its_content() {
        use otto_core::agent_runtime::{QuestionAnswer, QuestionDismissAction};
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        let ask = |rid: &str| json!({"type":"control_request","request_id":rid,"request":{"subtype":"elicitation","mcp_server_name":"probe","message":"Which colour?","requested_schema":{"type":"object","properties":{"colour":{"type":"string","title":"Colour"}},"required":["colour"]}}});
        let s = feed(&mut d, ask("e1"));
        let DriverEvent::Question {
            id,
            title,
            questions,
            ..
        } = &s.events[0]
        else {
            panic!("question event missing: {:?}", s.events)
        };
        assert_eq!(title.as_deref(), Some("probe: Which colour?"));
        assert_eq!(questions[0].id, "colour");
        assert!(d.respond(id, ApprovalDecision::Accept).is_err());
        let r = d
            .respond_question(
                id,
                &[QuestionAnswer::Text {
                    question_id: "colour".into(),
                    text: "teal".into(),
                }],
            )
            .unwrap();
        let v: Value = serde_json::from_str(&r.writes[0]).unwrap();
        assert_eq!(v["response"]["request_id"], "e1");
        assert_eq!(
            v["response"]["response"],
            json!({"action":"accept","content":{"colour":"teal"}})
        );

        feed(&mut d, ask("e2"));
        let r = d
            .dismiss_question("claude-e2", QuestionDismissAction::Decline)
            .unwrap();
        let v: Value = serde_json::from_str(&r.writes[0]).unwrap();
        assert_eq!(v["response"]["response"]["action"], "decline");

        // An empty form is a yes/no: an approval answered by decision.
        let s = feed(
            &mut d,
            json!({"type":"control_request","request_id":"e4","request":{"subtype":"elicitation","mcp_server_name":"probe","message":"Go ahead?","requested_schema":{"type":"object","properties":{}}}}),
        );
        assert!(matches!(
            &s.events[0],
            DriverEvent::Request {
                kind: RequestKind::McpElicitation,
                ..
            }
        ));
        let r = d.respond("claude-e4", ApprovalDecision::Decline).unwrap();
        let v: Value = serde_json::from_str(&r.writes[0]).unwrap();
        assert_eq!(v["response"]["response"], json!({"action":"decline"}));

        let url = feed(
            &mut d,
            json!({"type":"control_request","request_id":"e3","request":{"subtype":"elicitation","mcp_server_name":"probe","message":"Sign in","mode":"url","url":"https://x"}}),
        );
        // URL mode: the same one-choice question every agent gets; choosing it
        // is a bare accept (the UI opens the page).
        let DriverEvent::Question { questions, .. } = &url.events[0] else {
            panic!("{:?}", url.events)
        };
        assert_eq!(questions[0].id, crate::questions::URL_QUESTION);
        let r = d
            .respond_question(
                "claude-e3",
                &[QuestionAnswer::Single {
                    question_id: crate::questions::URL_QUESTION.into(),
                    value: "open".into(),
                }],
            )
            .unwrap();
        let v: Value = serde_json::from_str(&r.writes[0]).unwrap();
        assert_eq!(v["response"]["response"], json!({"action":"accept"}));
    }

    #[test]
    fn multiple_typed_questions_withdraw_only_the_named_request() {
        use otto_core::agent_runtime::QuestionAnswer;
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        for id in ["first", "second"] {
            let step = feed(
                &mut d,
                json!({"type":"control_request","request_id":id,"request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Name?","header":"Name"}]}}}),
            );
            assert!(matches!(&step.events[0], DriverEvent::Question { .. }));
        }
        let withdrawn = feed(
            &mut d,
            json!({"type":"control_cancel_request","request_id":"first"}),
        );
        assert!(
            matches!(&withdrawn.events[0], DriverEvent::RequestClosed { request_id, .. } if request_id == "claude-first")
        );
        let answer = QuestionAnswer::Text {
            question_id: "Name?".into(),
            text: "Ada".into(),
        };
        assert!(d
            .respond_question("claude-first", std::slice::from_ref(&answer))
            .is_err());
        assert!(d.respond_question("claude-second", &[answer]).is_ok());
    }

    /// T3 Code #34597: output a stopped turn cut off is interrupted, not a
    /// finished answer — the block still streaming, and on an
    /// `aborted_streaming` result the reply shown last.
    #[test]
    fn a_reply_cut_off_by_a_stop_reads_as_interrupted() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("essay")).unwrap();
        feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}},"parent_tool_use_id":null}),
        );
        feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}),
        );
        feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"The audit covers the `integ"}},"parent_tool_use_id":null}),
        );
        // The partial assistant frame, then the abort (no content_block_stop).
        feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"The audit covers the `integ"}]},"parent_tool_use_id":null}),
        );
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false,"terminal_reason":"aborted_streaming","result":"The audit covers the `integ"}),
        );
        let reply = &items(&s)[0];
        assert_eq!(reply.id, "t1:m1:0");
        assert_eq!(reply.status, TurnItemStatus::Interrupted);
        assert!(!reply.is_streaming());
        assert!(matches!(
            s.events.last(),
            Some(DriverEvent::Terminal {
                status: TurnTerminalStatus::Interrupted,
                ..
            })
        ));

        // A reply whose block closed before the abort is re-marked.
        d.prompt("t2", &RuntimePromptReq::of("again")).unwrap();
        feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"Half a"}]},"parent_tool_use_id":null}),
        );
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false,"terminal_reason":"aborted_streaming"}),
        );
        assert!(items(&s)
            .iter()
            .any(|i| i.id == "t2:m2:a0" && i.status == TurnItemStatus::Interrupted));

        // Stopped during a tool: the reply before the call was whole.
        d.prompt("t3", &RuntimePromptReq::of("run")).unwrap();
        feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m3","content":[{"type":"text","text":"Running it."}]},"parent_tool_use_id":null}),
        );
        feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m3","content":[{"type":"tool_use","id":"tu3","name":"Bash","input":{"command":"sleep 9"}}]},"parent_tool_use_id":null}),
        );
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false,"terminal_reason":"aborted_streaming"}),
        );
        assert!(
            !items(&s)
                .iter()
                .any(|i| i.status == TurnItemStatus::Interrupted),
            "{:?}",
            items(&s)
        );

        // A completed turn closes its open blocks as completed, as before.
        d.prompt("t4", &RuntimePromptReq::of("hi")).unwrap();
        feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}),
        );
        feed(
            &mut d,
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"done"}},"parent_tool_use_id":null}),
        );
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false}),
        );
        assert_eq!(items(&s)[0].status, TurnItemStatus::Completed);
    }

    /// T3 Code #34183: a call a new message (or Stop) cut short is stopped,
    /// not failed; Claude Code says so in `tool_result_meta`.
    #[test]
    fn a_tool_call_interrupted_by_a_message_is_stopped_not_failed() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("wait")).unwrap();
        feed(
            &mut d,
            json!({"type":"assistant","message":{"id":"m1","content":[
                {"type":"tool_use","id":"tu1","name":"mcp__otto__wait","input":{}},
                {"type":"tool_use","id":"tu2","name":"Bash","input":{"command":"false"}},
                {"type":"tool_use","id":"tu3","name":"Read","input":{"file_path":"/w/a"}}
            ]},"parent_tool_use_id":null}),
        );
        let s = feed(
            &mut d,
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"tu1","content":"Error: The tool call was interrupted before a result was received","is_error":true},
                {"type":"tool_result","tool_use_id":"tu2","content":"exit 1","is_error":true},
                {"type":"tool_result","tool_use_id":"tu3","content":"cancelled","is_error":true}
            ]},"tool_result_meta":[{"id":"tu1","non_execution_kind":"interrupted"},{"id":"tu2","non_execution_kind":null},{"id":"tu3","non_execution_kind":"cancelled"}],"parent_tool_use_id":null}),
        );
        let it = items(&s);
        assert_eq!(it[0].status, TurnItemStatus::Interrupted);
        assert!(it[0].error.is_none(), "not an error: {:?}", it[0].error);
        assert_eq!(it[1].status, TurnItemStatus::Failed);
        assert!(it[1].error.is_some());
        assert_eq!(it[2].status, TurnItemStatus::Cancelled);
    }

    /// T3 Code #34822: a resumed Claude waits for its MCP servers before the
    /// first request; a fresh thread starts as fast as before.
    #[test]
    fn a_resumed_session_waits_for_its_mcp_servers() {
        let d = ClaudeDriver::new();
        let has = |spec: &LaunchSpec| {
            spec.env
                .iter()
                .any(|(k, v)| k == MCP_NONBLOCKING && v == "0")
        };
        assert!(!has(&d.launch(&ctx(None))));
        // The daemon's own environment, when set, decides instead.
        assert_eq!(
            has(&d.launch(&ctx(Some("abc")))),
            std::env::var_os(MCP_NONBLOCKING).is_none()
        );
    }

    /// A turn's recorded cost and the running total recorded with it.
    fn costs(d: &mut ClaudeDriver, total: f64) -> (Option<f64>, Option<f64>) {
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        // 2.5 M cache reads on Opus 5.5: 0.5 dollars by its tokens.
        feed(
            d,
            json!({"type":"assistant","message":{"id":"m","model":"claude-opus-5-5","content":[{"type":"text","text":"x"}],
                "usage":{"input_tokens":0,"cache_read_input_tokens":2_500_000,"output_tokens":0}},"parent_tool_use_id":null}),
        );
        let s = feed(
            d,
            json!({"type":"result","subtype":"success","is_error":false,"total_cost_usd":total,
                "usage":{"input_tokens":0,"cache_read_input_tokens":2_500_000,"output_tokens":0}}),
        );
        s.events
            .iter()
            .find_map(|e| match e {
                DriverEvent::Usage(u) => Some((
                    u.cost_usd.map(|c| (c * 1e4).round() / 1e4),
                    u.session_cost_usd,
                )),
                _ => None,
            })
            .expect("the turn's usage")
    }

    /// A resumed CLI reports the session's total so far, not this process's:
    /// a real session's turns were recorded as 0.57, 0.78, 0.89 and 0.98.
    #[test]
    fn a_resumed_sessions_turn_costs_only_its_own_share() {
        let resumed = |recorded: Option<f64>| {
            let mut d = ClaudeDriver::new();
            d.resume_cost(recorded);
            d.start(&ctx(Some("abc")));
            ready(&mut d);
            d
        };
        let mut d = resumed(Some(2.0));
        assert_eq!(costs(&mut d, 2.5), (Some(0.5), Some(2.5)), "goes on");
        assert_eq!(costs(&mut d, 2.9), (Some(0.4), Some(2.9)), "same process");
        // It counts from zero again: below the old total, or already past it.
        assert_eq!(costs(&mut resumed(Some(2.0)), 0.5).0, Some(0.5));
        assert_eq!(costs(&mut resumed(Some(0.3)), 0.5).0, Some(0.5));
        // Nothing recorded (an older build, a session from elsewhere): the
        // turn is priced by its tokens, and the next one by the difference.
        let mut d = resumed(None);
        assert_eq!(costs(&mut d, 2.5), (None, Some(2.5)));
        assert_eq!(costs(&mut d, 3.0).0, Some(0.5));
        // A copy's total starts with what the copied conversation cost.
        let mut d = ClaudeDriver::new();
        d.tune(&otto_core::economy::Tuning {
            fork: Some("abc".into()),
            ..Default::default()
        });
        d.start(&ctx(None));
        ready(&mut d);
        assert_eq!(costs(&mut d, 2.5), (None, Some(2.5)));
        assert_eq!(costs(&mut d, 3.0).0, Some(0.5));
        // A holder adopted by a restarted app keeps its place.
        let mut adopted = ClaudeDriver::new();
        adopted.restore_state(&d.snapshot_state()).unwrap();
        ready(&mut adopted);
        assert_eq!(costs(&mut adopted, 3.2).0, Some(0.2));
    }

    /// T3 Code #31370: the context meter's window is the one Claude Code
    /// reports for the model that ran (`result.modelUsage`), and its fill is
    /// the last message's context, not the turn's summed usage.
    #[test]
    fn the_context_meter_uses_the_window_claude_enforces() {
        let mut d = ClaudeDriver::new();
        ready(&mut d);
        d.prompt("t1", &RuntimePromptReq::of("go")).unwrap();
        for (id, input) in [("m1", 1000), ("m2", 1500), ("m2", 1500)] {
            feed(
                &mut d,
                json!({"type":"assistant","message":{"id":id,"model":"claude-opus-5-5","content":[{"type":"text","text":"x"}],
                    "usage":{"input_tokens":input,"cache_read_input_tokens":180000,"cache_creation_input_tokens":0,"output_tokens":40}},"parent_tool_use_id":null}),
            );
        }
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false,
            "usage":{"input_tokens":2500,"cache_read_input_tokens":360000,"output_tokens":80,
                "cache_creation_input_tokens":700,"cache_creation":{"ephemeral_1h_input_tokens":600}},
            "modelUsage":{
                "claude-opus-5-5":{"inputTokens":2500,"contextWindow":200000},
                "claude-haiku-5-5":{"inputTokens":90,"contextWindow":1000000}
            }}),
        );
        let ctx = s
            .events
            .iter()
            .find_map(|e| match e {
                DriverEvent::ContextUsage(u) => Some(u.clone()),
                _ => None,
            })
            .expect("context usage");
        assert_eq!(ctx.max_tokens, Some(200_000), "the enforced window");
        assert_eq!(ctx.used_tokens, 1500 + 180_000 + 40, "the last message");
        assert_eq!(ctx.cached_input_tokens, Some(180_000));
        // The turn's usage names the model that answered and how long its
        // cache writes are kept: both decide its price.
        let turn = s.events.iter().find_map(|e| match e {
            DriverEvent::Usage(u) => Some(u.clone()),
            _ => None,
        });
        let turn = turn.expect("the turn's usage");
        assert_eq!(turn.model_calls, Some(2), "a message is one request");
        assert_eq!(
            (turn.first_context_tokens, turn.peak_context_tokens),
            (Some(181_000), Some(181_500))
        );
        assert_eq!(turn.answered_by.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(
            (turn.cache_write_tokens, turn.cache_write_1h_tokens),
            (Some(700), Some(600))
        );
        // No message usage this turn: no reading, rather than a stale one.
        d.prompt("t2", &RuntimePromptReq::of("go")).unwrap();
        let s = feed(
            &mut d,
            json!({"type":"result","subtype":"success","is_error":false,"modelUsage":{}}),
        );
        assert!(!s
            .events
            .iter()
            .any(|e| matches!(e, DriverEvent::ContextUsage(_))));
    }

    #[test]
    fn snapshot_and_restore_preserve_mid_turn_blocks_tools_and_pending_approvals() {
        let mut d1 = ClaudeDriver::new();
        ready(&mut d1);
        feed(
            &mut d1,
            json!({"type":"system","subtype":"init","session_id":"claude-sid-1","model":"claude-sonnet"}),
        );
        d1.prompt("t1", &RuntimePromptReq::of("inspect")).unwrap();
        feed(
            &mut d1,
            json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start","message":{"id":"msg_1"}}}),
        );
        feed(
            &mut d1,
            json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}),
        );
        feed(
            &mut d1,
            json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}}),
        );
        let perm = feed(
            &mut d1,
            json!({"type":"control_request","request_id":"req_9","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"tu_1"}}),
        );
        assert!(perm
            .events
            .iter()
            .any(|e| matches!(e, DriverEvent::Request { id, .. } if id == "claude-req_9")));
        feed(
            &mut d1,
            json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}}),
        );
        feed(
            &mut d1,
            json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hel"}}}),
        );

        // The shape an earlier build's holder snapshotted: blocks as
        // `[(index, block)]`, none of the later fields, no `program`.
        let mut snap = d1.snapshot_state();
        assert!(snap.get("program").is_none());
        let o = snap.as_object_mut().unwrap();
        for k in ["cost_total", "cost_from", "plan", "transcript", "cwd"] {
            o.remove(k);
        }
        let pairs: Vec<Value> = o["blocks"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, b)| json!([k.parse::<u64>().unwrap(), b]))
            .collect();
        o["blocks"] = Value::Array(pairs);
        let mut d2 = ClaudeDriver::with_program("otto-fake-claude");
        d2.restore_state(&snap).unwrap();
        assert_eq!(d2.program, "otto-fake-claude");

        let resp = d2
            .respond("claude-req_9", ApprovalDecision::Accept)
            .unwrap();
        let sent_resp: Value = serde_json::from_str(&resp.writes[0]).unwrap();
        assert_eq!(sent_resp["response"]["request_id"], "req_9");

        let delta = feed(
            &mut d2,
            json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"lo"}}}),
        );
        assert!(delta.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if matches!(&i.kind, TurnItemKind::AssistantMessage { text, streaming: true, .. } if text == "Hello")
        )));
        let done = feed(
            &mut d2,
            json!({"type":"result","subtype":"success","is_error":false}),
        );
        assert!(done.events.iter().any(|e| matches!(
            e,
            DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                ..
            }
        )));
    }
}
