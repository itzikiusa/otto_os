//! Codex driver — `codex app-server` (JSON-RPC over stdio, one message per
//! line, no `"jsonrpc"` member), ported from T3 Code (`CodexAdapterV2.ts`, MIT,
//! Copyright (c) 2026 T3 Tools Inc.) against `codex app-server` 0.166.0:
//!
//! * `initialize` + `initialized`, then `thread/start` or `thread/resume`.
//! * `turn/start`, `turn/steer` mid-turn, and `turn/interrupt`, with per-turn
//!   `approvalPolicy` + `sandboxPolicy` (`externalSandbox` under Otto Seatbelt).
//! * `item/started`, `item/completed`, deltas, `turn/plan/updated`,
//!   `thread/tokenUsage/updated`, approvals, and `collabAgentToolCall`
//!   subagent tracking (`codex_subagent.rs`).

mod mcp_reload;
#[path = "codex_subagent.rs"]
mod subagent;

use std::collections::HashMap;

use serde::Deserialize;

use otto_core::agent_runtime::{
    ApprovalDecision, ApprovalOption, BackgroundTask, PlanStep, PlanStepStatus, ProviderCommand,
    ProviderFailure, RequestKind, RuntimeAccessMode, RuntimeCapabilities, RuntimePromptReq,
    RuntimeProvider, RuntimeRequestStatus, ThreadTokenUsage, TurnItem, TurnItemKind,
    TurnItemStatus, TurnTerminalStatus, TurnTokenUsage,
};
use serde_json::{json, Value};

use crate::driver::{
    drop_unsupported_effort, item, restore_keeping_program, rpc_failure, rpc_key, tool_error,
    with_file_paths, DriverError, DriverEvent, DriverStep, LaunchContext, LaunchSpec,
    StructuredDriver, TaskStop,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum ReqProto {
    /// `item/*/requestApproval` — `{decision}` in v2 spelling.
    V2Decision,
    /// `item/permissions/requestApproval`.
    Permissions,
    Question,
    /// `mcpServer/elicitation/request`: an MCP server's form for the person.
    Elicitation,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Pending {
    rpc_id: Value,
    proto: ReqProto,
    permissions: Value,
}

/// Accumulated state of one Codex item.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Item {
    pub(crate) text: String,
    pub(crate) output: String,
    pub(crate) started_at: chrono::DateTime<chrono::Utc>,
}

impl Default for Item {
    fn default() -> Self {
        Self {
            text: String::new(),
            output: String::new(),
            started_at: chrono::Utc::now(),
        }
    }
}

/// Every field may be missing from a snapshot an older build wrote (a
/// deploy must never kill a live thread over a new field).
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CodexDriver {
    /// The factory's binary: kept across a restore, never snapshotted.
    #[serde(skip)]
    program: String,
    next_id: u64,
    init_id: u64,
    thread_req: Option<(u64, bool)>,
    /// Best-effort refresh on resume. A live goal notification supersedes it.
    goal_req: Option<u64>,
    turn_req: Option<u64>,
    steer_reqs: Vec<u64>,
    /// RPC replies can race turn/completed. Retain the original item ID.
    #[serde(default)]
    steer_items: HashMap<u64, String>,
    #[serde(default)]
    pending_model: Option<String>,
    #[serde(default)]
    pending_effort: Option<String>,
    ready: bool,
    cwd: String,
    model: Option<String>,
    resume: Option<String>,
    sandboxed: bool,
    access: RuntimeAccessMode,
    pub(crate) thread_id: Option<String>,
    pub(crate) turn_id: Option<String>,
    auto_turns: u64,
    queued: Option<RuntimePromptReq>,
    codex_turn: Option<String>,
    /// A replayed notification can arrive while idle or before the next
    /// turn/start response has pinned a new native id.
    settled_turns: std::collections::VecDeque<String>,
    /// Last session totals and this turn's accumulated calls. The CLI may
    /// repeat the previous call verbatim after a tool finishes.
    turn_usage: Option<(TurnTokenUsage, TurnTokenUsage)>,
    interrupt_when_started: bool,
    items: HashMap<String, Item>,
    /// Terminal items of this turn cannot start streaming again, even
    /// after their accumulated text buffers have been released.
    finished_items: std::collections::HashSet<String>,
    pending: HashMap<String, Pending>,
    failure: Option<ProviderFailure>,
    /// MCP servers that failed to start and are not shown yet: (name, error).
    mcp_failures: Vec<(String, String)>,
    /// Owned by the requesting runtime. Never resume or replay on adoption.
    #[serde(skip)]
    mcp_reload: Option<mcp_reload::Reload>,
    #[serde(default)]
    pub(crate) subagents: HashMap<String, subagent::CodexSubagent>,
    #[serde(default)]
    pub(crate) child_thread_to_key: HashMap<String, String>,
    #[serde(default)]
    pub(crate) child_items: HashMap<String, HashMap<String, Item>>,
    #[serde(default)]
    pub(crate) bg_tasks: Vec<BackgroundTask>,
    /// The model the thread runs (a plan-mode turn names it).
    #[serde(default)]
    thread_model: Option<String>,
    /// The last turn ran in plan mode: the next one names `default` to leave.
    #[serde(default)]
    plan: bool,
    /// A rejected turn/start never changed the provider's sticky mode.
    plan_before_start: Option<bool>,
    /// Otto's `-c developer_instructions=…` (the context hook's): a
    /// `collaborationMode` replaces the thread's instructions, so leaving
    /// plan mode hands them back.
    #[serde(default)]
    developer_instructions: Option<String>,
    /// Context limit and copy asked for at launch.
    #[serde(skip)]
    tuning: otto_core::economy::Tuning,
    /// Skills from `skills/list`: name → path (`/name` runs one).
    #[serde(default)]
    skills: HashMap<String, String>,
    #[serde(default)]
    skills_req: Option<u64>,
    /// The effort the running turn was started with (a steer at another
    /// effort waits for the next turn).
    #[serde(default)]
    effort: Option<String>,
    /// In-flight per-task stop requests: (rpc id, task id).
    #[serde(default)]
    task_stops: Vec<(u64, String)>,
}

impl Default for CodexDriver {
    fn default() -> Self {
        Self::with_program("codex")
    }
}

impl CodexDriver {
    pub fn with_program(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            next_id: 0,
            init_id: 0,
            thread_req: None,
            goal_req: None,
            turn_req: None,
            steer_reqs: Vec::new(),
            steer_items: HashMap::new(),
            pending_model: None,
            pending_effort: None,
            ready: false,
            cwd: String::new(),
            model: None,
            resume: None,
            sandboxed: false,
            access: RuntimeAccessMode::default(),
            thread_id: None,
            turn_id: None,
            auto_turns: 0,
            queued: None,
            codex_turn: None,
            settled_turns: Default::default(),
            turn_usage: None,
            interrupt_when_started: false,
            items: HashMap::new(),
            finished_items: Default::default(),
            pending: HashMap::new(),
            failure: None,
            mcp_failures: Vec::new(),
            mcp_reload: None,
            subagents: HashMap::new(),
            child_thread_to_key: HashMap::new(),
            child_items: HashMap::new(),
            bg_tasks: Vec::new(),
            thread_model: None,
            plan: false,
            plan_before_start: None,
            developer_instructions: None,
            tuning: Default::default(),
            skills: HashMap::new(),
            skills_req: None,
            effort: None,
            task_stops: Vec::new(),
        }
    }

    fn request(&mut self, method: &str, params: Value) -> (u64, String) {
        self.next_id += 1;
        let id = self.next_id;
        (
            id,
            json!({"id": id, "method": method, "params": params}).to_string(),
        )
    }

    fn turn(&self) -> String {
        self.turn_id.clone().unwrap_or_default()
    }

    fn stale_turn(&self, native: Option<&str>) -> bool {
        match (native.filter(|s| !s.is_empty()), self.codex_turn.as_deref()) {
            (Some(id), Some(active)) => id != active,
            (Some(id), None) => self.settled_turns.iter().any(|old| old == id),
            _ => false,
        }
    }

    fn remember_settled(&mut self, id: String) {
        self.settled_turns.push_back(id);
        if self.settled_turns.len() > 32 {
            self.settled_turns.pop_front();
        }
    }

    fn clear_turn(&mut self, completed: Option<&str>) {
        if let Some(id) = self
            .codex_turn
            .take()
            .or_else(|| completed.filter(|s| !s.is_empty()).map(str::to_owned))
        {
            self.remember_settled(id);
        }
        self.turn_id = None;
        self.turn_req = None;
        self.pending_model = None;
        self.pending_effort = None;
        self.plan_before_start = None;
        self.steer_reqs.clear();
        self.interrupt_when_started = false;
        self.failure = None;
        self.items.clear();
        self.finished_items.clear();
    }

    fn ensure_autonomous_turn(&mut self, step: &mut DriverStep, native: Option<&str>) {
        if !self.ready || self.turn_id.is_some() {
            return;
        }
        self.auto_turns += 1;
        self.codex_turn = native.filter(|s| !s.is_empty()).map(str::to_owned);
        let id = native
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("auto-{}", self.auto_turns));
        self.turn_id = Some(id.clone());
        self.turn_usage = None;
        self.failure = None;
        self.items.clear();
        self.finished_items.clear();
        step.push(DriverEvent::TurnStarted { turn_id: id });
    }

    /// The thread-level sandbox mode (`SandboxMode`).
    fn sandbox_mode(&self) -> &'static str {
        match self.access {
            _ if self.sandboxed => "danger-full-access", // confined by Otto's Seatbelt instead
            RuntimeAccessMode::ApprovalRequired => "read-only",
            RuntimeAccessMode::AutoAcceptEdits => "workspace-write",
            RuntimeAccessMode::FullAccess => "danger-full-access",
        }
    }

    /// The turn-level `SandboxPolicy`.
    fn sandbox_policy(&self) -> Value {
        match self.access {
            _ if self.sandboxed => json!({"type": "externalSandbox", "networkAccess": "enabled"}),
            RuntimeAccessMode::ApprovalRequired => json!({"type": "readOnly"}),
            RuntimeAccessMode::AutoAcceptEdits => json!({"type": "workspaceWrite"}),
            RuntimeAccessMode::FullAccess => json!({"type": "dangerFullAccess"}),
        }
    }

    fn approval_policy(&self) -> &'static str {
        match self.access {
            RuntimeAccessMode::ApprovalRequired => "untrusted",
            RuntimeAccessMode::AutoAcceptEdits => "on-request",
            RuntimeAccessMode::FullAccess => "never",
        }
    }

    fn start_thread(&mut self, step: &mut DriverStep) {
        let mut params = json!({
            "cwd": self.cwd,
            "approvalPolicy": self.approval_policy(),
            "sandbox": self.sandbox_mode(),
        });
        if let Some(m) = &self.model {
            params["model"] = json!(m);
        }
        if let Some(limit) = self.tuning.context_limit {
            params["config"] = json!({"model_auto_compact_token_limit": limit});
        }
        let (method, params) = match &self.resume {
            Some(tid) => {
                params["threadId"] = json!(tid);
                params["excludeTurns"] = json!(true);
                ("thread/resume", params)
            }
            // A copy of a conversation under this thread's own folder,
            // approvals and sandbox, never the source's.
            None if self.tuning.fork.is_some() => {
                params["threadId"] = json!(self.tuning.fork);
                params["excludeTurns"] = json!(true);
                if let Some(own) = &self.developer_instructions {
                    params["developerInstructions"] = json!(own);
                }
                ("thread/fork", params)
            }
            _ => ("thread/start", params),
        };
        let (id, line) = self.request(method, params);
        self.thread_req = Some((id, self.resume.is_some()));
        step.write(line);
    }

    /// A prompt's images then text as Codex `UserInput`s. A leading
    /// `/skill` names one of its skills (`{type: skill}`); a PDF goes as the
    /// path it was saved at (Codex's input has no document type — T3 Code's
    /// `providerMessageTextWithAttachmentPaths`).
    fn input(&self, req: &RuntimePromptReq) -> Vec<Value> {
        let mut input: Vec<Value> = req
            .images
            .iter()
            .map(|i| {
                json!({
                    "type": "image",
                    "url": format!("data:{};base64,{}", i.mime, i.data_base64),
                })
            })
            .collect();
        let mut text = req.text.clone();
        if let Some((name, rest)) = crate::driver::slash_command(&text) {
            if let Some(path) = self.skills.get(name) {
                input.push(json!({"type": "skill", "name": name, "path": path}));
                text = rest.to_string();
            }
        }
        text = with_file_paths(&text, &req.files);
        if !text.is_empty() {
            input.push(json!({"type": "text", "text": text}));
        }
        input
    }

    /// Collaboration mode requires a model, even for a prompt queued
    /// before thread/start returned the provider default.
    fn check_plan_model(&self, req: &RuntimePromptReq) -> Result<(), DriverError> {
        if req.plan && req.model.is_none() && self.thread_model.is_none() && self.model.is_none() {
            return Err(DriverError(
                "Codex has not named its model yet; send again in a moment".into(),
            ));
        }
        Ok(())
    }

    /// `model` / `effort` / `access_mode` apply to this turn and the ones after it.
    fn send_turn(&mut self, step: &mut DriverStep, req: &RuntimePromptReq) {
        self.plan_before_start = Some(self.plan);
        self.access = req.access_mode.unwrap_or(self.access);
        let mut params = json!({
            "threadId": self.thread_id,
            "input": self.input(req),
            "approvalPolicy": self.approval_policy(),
            "approvalsReviewer": "user",
            "sandboxPolicy": self.sandbox_policy(),
        });
        if let Some(m) = &req.model {
            params["model"] = json!(m);
        }
        if let Some(e) = &req.effort {
            params["effort"] = json!(e);
        }
        self.pending_effort = req.effort.clone();
        // Plan mode is a collaboration mode, sent while it is on and once
        // more to leave it (Codex keeps the last one). Its settings name the
        // model; `null` instructions are the mode's built-in ones.
        if req.plan || self.plan {
            let model = req
                .model
                .clone()
                .or_else(|| self.thread_model.clone())
                .or_else(|| self.model.clone());
            if let Some(model) = model {
                let mut settings = json!({"model": model});
                if let Some(e) = &req.effort {
                    settings["reasoning_effort"] = json!(e);
                }
                if !req.plan {
                    settings["developer_instructions"] = json!(self.developer_instructions);
                }
                params["collaborationMode"] = json!({
                    "mode": if req.plan { "plan" } else { "default" },
                    "settings": settings,
                });
                self.plan = req.plan;
            }
        }
        self.pending_model = req.model.clone();
        let (id, line) = self.request("turn/start", params);
        self.turn_req = Some(id);
        step.dispatch_turn = self.turn_id.clone();
        step.write(line);
    }

    /// Both a successful response and a matching turn/started confirm
    /// the atomic turn options. Apply them once, whichever arrives first.
    fn confirm_selection(&mut self, step: &mut DriverStep) {
        if let Some(model) = self.pending_model.take() {
            self.thread_model = Some(model);
        }
        if let Some(level) = self.pending_effort.take() {
            self.effort = Some(level.clone());
            if let Some(turn_id) = &self.turn_id {
                step.push(DriverEvent::EffortApplied {
                    turn_id: turn_id.clone(),
                    level,
                    latest: true,
                });
            }
        }
    }

    fn waits_for_skills(&self, req: &RuntimePromptReq) -> bool {
        self.skills_req.is_some() && crate::driver::is_slash_command(&req.text)
    }

    /// `mcpServer/startupStatus/updated`: remember a failed server (once),
    /// forget one that recovered, and show what is pending when a turn runs.
    fn on_mcp_startup(&mut self, step: &mut DriverStep, params: &Value) {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return;
        };
        let thread = params.get("threadId").and_then(Value::as_str);
        if thread.is_none() || (self.thread_id.is_some() && thread != self.thread_id.as_deref()) {
            return;
        }
        // During reconnect, only the named thread status can confirm Otto.
        // Startup notices precede that reply and may include raw CLI errors.
        if name == "otto" && self.mcp_reload.is_some() {
            return;
        }
        self.mcp_failures.retain(|(n, _)| n != name);
        step.push(DriverEvent::McpServers {
            servers: vec![codex_mcp_status(name, params)],
            spawn: false,
        });
        if params.get("status").and_then(Value::as_str) != Some("failed") {
            return;
        }
        let error = params
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("MCP server {name} failed to start."));
        self.mcp_failures.push((name.to_string(), error));
        self.flush_mcp_failures(step);
    }

    /// Each recorded failure as a notice in the running turn, then dropped.
    fn flush_mcp_failures(&mut self, step: &mut DriverStep) {
        if self.turn_id.is_none() {
            return;
        }
        for (name, error) in std::mem::take(&mut self.mcp_failures) {
            step.push(DriverEvent::TurnItem(item(
                format!("{}:mcp-startup-failed:{name}", self.turn()),
                TurnItemStatus::Completed,
                Some(format!("MCP server {name} failed to start")),
                TurnItemKind::SystemNotice {
                    message: error,
                    task_settlement: None,
                },
            )));
        }
    }

    pub(crate) fn item_id(&self, codex_id: &str) -> String {
        format!("{}:codex:{codex_id}", self.turn())
    }

    /// A Codex `ThreadItem` → an Otto item (`None` = not projected).
    fn project(&mut self, it: &Value, completed: bool) -> Option<TurnItem> {
        let prefix = format!("{}:codex", self.turn());
        project_codex_item(
            &mut self.items,
            &mut self.finished_items,
            &prefix,
            it,
            completed,
        )
    }

    /// Grow a streamed text item by `delta` (emits `TextDelta` on the runtime
    /// streaming path to avoid O(N²) full-text cloning per token).
    fn apply_text_delta(
        &mut self,
        step: &mut DriverStep,
        cid: &str,
        delta: &str,
        reasoning: bool,
        emit_deltas: bool,
    ) {
        let st = self.items.entry(cid.to_string()).or_default();
        let started_at = st.started_at;
        st.text.push_str(delta);
        if emit_deltas {
            step.push(DriverEvent::TextDelta {
                item_id: self.item_id(cid),
                message_id: (!reasoning).then(|| cid.to_string()),
                reasoning,
                delta: delta.to_string(),
                started_at,
            });
            return;
        }
        let text = st.text.clone();
        let kind = if reasoning {
            TurnItemKind::Reasoning {
                text,
                streaming: true,
            }
        } else {
            TurnItemKind::AssistantMessage {
                message_id: cid.to_string(),
                text,
                streaming: true,
            }
        };
        let mut item = item(self.item_id(cid), TurnItemStatus::Running, None, kind);
        item.started_at = Some(started_at);
        step.push(DriverEvent::TurnItem(item));
    }

    fn on_plan(&self, step: &mut DriverStep, params: &Value) {
        let steps: Vec<PlanStep> = params
            .get("plan")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .enumerate()
                    .map(|(i, p)| PlanStep {
                        id: format!("step-{}", i + 1),
                        text: p
                            .get("step")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        status: match p.get("status").and_then(Value::as_str) {
                            Some("inProgress") => PlanStepStatus::Running,
                            Some("completed") => PlanStepStatus::Completed,
                            _ => PlanStepStatus::Pending,
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();
        let explanation = params
            .get("explanation")
            .and_then(Value::as_str)
            .map(str::to_string);
        step.push(DriverEvent::Plan { steps, explanation });
    }

    fn on_usage(&mut self, step: &mut DriverStep, params: &Value) {
        if let (Some(expected), Some(actual)) = (
            self.codex_turn.as_deref(),
            params.get("turnId").and_then(Value::as_str),
        ) {
            if !actual.is_empty() && actual != expected {
                return;
            }
        }
        let Some(u) = params.get("tokenUsage") else {
            return;
        };
        let counts = |v: &Value| {
            let n = |k: &str| v.get(k).and_then(Value::as_u64);
            let input = n("inputTokens");
            let output = n("outputTokens");
            input.or(output)?;
            Some(TurnTokenUsage {
                unreported: TurnTokenUsage::missing_counts(input, output),
                input_tokens: input.unwrap_or(0),
                output_tokens: output.unwrap_or(0),
                cached_input_tokens: n("cachedInputTokens"),
                cache_write_tokens: n("cacheWriteInputTokens"),
                reasoning_tokens: n("reasoningOutputTokens"),
                ..Default::default()
            })
        };
        let Some(last) = u.get("last") else { return };
        let Some(call) = counts(last) else { return };
        // The first call can be in a long resumed session. Only count its
        // own usage. Subsequent increments are exact even if a packet was
        // skipped. Without comparable totals retain the last report alone.
        let mut usage = call.clone();
        if self.turn_usage.is_none() {
            usage.saw_call(call.input_tokens);
        }
        if let Some(total) = u
            .get("total")
            .and_then(counts)
            .filter(|t| t.unreported.is_none())
        {
            if let Some((prev, running)) = &self.turn_usage {
                if total.input_tokens < prev.input_tokens
                    || total.output_tokens < prev.output_tokens
                    || (total.input_tokens == prev.input_tokens
                        && total.output_tokens == prev.output_tokens)
                {
                    return;
                }
                let delta = |next: Option<u64>, prior: Option<u64>| next?.checked_sub(prior?);
                usage = running.clone();
                usage.add(&TurnTokenUsage {
                    input_tokens: total.input_tokens - prev.input_tokens,
                    output_tokens: total.output_tokens - prev.output_tokens,
                    cached_input_tokens: delta(total.cached_input_tokens, prev.cached_input_tokens)
                        .or(call.cached_input_tokens),
                    cache_write_tokens: delta(total.cache_write_tokens, prev.cache_write_tokens)
                        .or(call.cache_write_tokens),
                    reasoning_tokens: delta(total.reasoning_tokens, prev.reasoning_tokens)
                        .or(call.reasoning_tokens),
                    ..Default::default()
                });
                usage.saw_call(call.input_tokens);
            }
            self.turn_usage = Some((total, usage.clone()));
        } else {
            self.turn_usage = None;
        }
        step.push(DriverEvent::Usage(usage));
        // Window occupancy is the latest call, never the sum of the entire session.
        if let Some(used_tokens) = last.get("totalTokens").and_then(Value::as_u64) {
            step.push(DriverEvent::ContextUsage(ThreadTokenUsage {
                used_tokens,
                max_tokens: u.get("modelContextWindow").and_then(Value::as_u64),
                input_tokens: last.get("inputTokens").and_then(Value::as_u64),
                cached_input_tokens: call.cached_input_tokens,
                output_tokens: last.get("outputTokens").and_then(Value::as_u64),
            }));
        }
    }

    fn on_turn_completed(&mut self, step: &mut DriverStep, params: &Value) {
        let turn = params.get("turn").cloned().unwrap_or(Value::Null);
        if let (Some(expected), Some(got)) = (
            self.codex_turn.as_deref(),
            turn.get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
        ) {
            if expected != got {
                tracing::debug!(
                    expected,
                    got,
                    "ignoring codex turn/completed for non-active turn"
                );
                return;
            }
        }
        let status = match turn.get("status").and_then(Value::as_str) {
            Some("completed") => TurnTerminalStatus::Completed,
            Some("interrupted") => TurnTerminalStatus::Interrupted,
            Some("failed") => TurnTerminalStatus::Failed,
            _ => return, // inProgress: not an end
        };
        let failure = (status == TurnTerminalStatus::Failed).then(|| {
            turn.get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .map(|m| ProviderFailure {
                    class: "provider_error".into(),
                    message: m.to_string(),
                    code: codex_error_code(turn.get("error")),
                    retryable: None,
                })
                .or_else(|| self.failure.clone())
                .unwrap_or(ProviderFailure {
                    class: "provider_error".into(),
                    message: "the Codex turn failed".into(),
                    code: None,
                    retryable: None,
                })
        });
        if matches!(
            status,
            TurnTerminalStatus::Failed | TurnTerminalStatus::Interrupted
        ) {
            self.settle_open_subagents_on_parent_abort(step, status);
        }
        step.push(DriverEvent::Terminal {
            status,
            failure,
            reason: None,
        });
        self.clear_turn(turn.get("id").and_then(Value::as_str));
        // Drop accumulated streaming text/output buffers for settled child
        // threads, and cap retained settled subagent cards over multi-hour runs.
        self.child_items.retain(|tid, _| {
            self.child_thread_to_key
                .get(tid)
                .and_then(|k| self.subagents.get(k))
                .is_some_and(|a| a.status.is_open())
        });
        const MAX_SETTLED_SUBAGENTS: usize = 64;
        if self.subagents.len() > MAX_SETTLED_SUBAGENTS {
            let mut settled: Vec<(chrono::DateTime<chrono::Utc>, String)> = self
                .subagents
                .iter()
                .filter(|(_, a)| a.settled && !a.status.is_open())
                .map(|(k, a)| (a.completed_at.unwrap_or(a.started_at), k.clone()))
                .collect();
            if settled.len() > MAX_SETTLED_SUBAGENTS {
                settled.sort_by_key(|(t, _)| *t);
                let drop_n = settled.len() - MAX_SETTLED_SUBAGENTS;
                for (_, k) in settled.into_iter().take(drop_n) {
                    if let Some(removed) = self.subagents.remove(&k) {
                        if let Some(ctid) = removed.child_thread_id {
                            self.child_thread_to_key.remove(&ctid);
                            self.child_items.remove(&ctid);
                        }
                    }
                }
            }
        }
    }

    fn on_server_request(
        &mut self,
        step: &mut DriverStep,
        rpc_id: Value,
        method: &str,
        params: Value,
    ) {
        tracing::debug!(method, params = %params, "codex server request");
        if method == "item/tool/requestUserInput" {
            match crate::questions::native_questions(&params, false) {
                Ok(questions) => {
                    let id = format!("codex-{}", rpc_key(&rpc_id));
                    self.pending.insert(
                        id.clone(),
                        Pending {
                            rpc_id,
                            proto: ReqProto::Question,
                            permissions: params.clone(),
                        },
                    );
                    let req_tid = params
                        .get("threadId")
                        .or_else(|| params.get("thread_id"))
                        .and_then(Value::as_str);
                    step.push(DriverEvent::Question {
                        id,
                        title: None,
                        questions,
                        tool_item_id: params
                            .get("itemId")
                            .and_then(Value::as_str)
                            .map(|i| self.item_id_for_thread(req_tid, i)),
                        for_person: false,
                    });
                }
                Err(message) => step.write(
                    json!({"id":rpc_id,"error":{"code":-32602,"message":message}}).to_string(),
                ),
            }
            return;
        }
        if method == "mcpServer/elicitation/request" {
            // No fields to fill: a yes/no (Codex asks MCP tool approval this
            // way, `openai/form` with an empty schema) — an approval.
            if crate::questions::is_confirmation(&params) {
                let id = format!("codex-{}", rpc_key(&rpc_id));
                let s = |p: &str| {
                    params
                        .pointer(p)
                        .and_then(Value::as_str)
                        .map(str::to_string)
                };
                let server = s("/serverName").unwrap_or_else(|| "An MCP server".into());
                // An MCP tool call's approval names the tool and its arguments.
                let tool = s("/_meta/tool_name");
                let persist: Vec<String> = params
                    .pointer("/_meta/persist")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut options = crate::questions::confirmation_options();
                if persist.iter().any(|p| p == "session") {
                    options.insert(
                        1,
                        ApprovalOption {
                            decision: ApprovalDecision::AcceptForSession,
                            label: "Allow for this thread".into(),
                        },
                    );
                }
                if persist.iter().any(|p| p == "always") {
                    options.insert(
                        1,
                        ApprovalOption {
                            decision: ApprovalDecision::AcceptAlways,
                            label: "Always allow".into(),
                        },
                    );
                }
                step.push(DriverEvent::Request {
                    id: id.clone(),
                    kind: RequestKind::McpElicitation,
                    title: Some(match &tool {
                        Some(t) => format!("{server} · {t}"),
                        None => server.clone(),
                    }),
                    prompt: params
                        .pointer("/_meta/tool_params")
                        .map(Value::to_string)
                        .or_else(|| s("/message")),
                    reason: tool.and(s("/message")),
                    options,
                    tool_item_id: None,
                });
                self.pending.insert(
                    id,
                    Pending {
                        rpc_id,
                        proto: ReqProto::Elicitation,
                        permissions: params,
                    },
                );
                return;
            }
            match crate::questions::mcp_elicitation(&params) {
                Ok(questions) => {
                    let id = format!("codex-{}", rpc_key(&rpc_id));
                    let server = params
                        .get("serverName")
                        .and_then(Value::as_str)
                        .unwrap_or("An MCP server");
                    let message = params
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("needs your input");
                    let title = Some(format!("{server}: {message}"));
                    self.pending.insert(
                        id.clone(),
                        Pending {
                            rpc_id,
                            proto: ReqProto::Elicitation,
                            permissions: params,
                        },
                    );
                    step.push(DriverEvent::Question {
                        id,
                        title,
                        questions,
                        tool_item_id: None,
                        // An MCP server's elicitation.
                        for_person: true,
                    });
                }
                Err(why) => step.write(
                    json!({"id":rpc_id,"result":{"action":"decline","_meta":{"otto_reason":why}}})
                        .to_string(),
                ),
            }
            return;
        }
        let (proto, kind) = match method {
            "item/commandExecution/requestApproval" => (ReqProto::V2Decision, RequestKind::Command),
            "item/fileChange/requestApproval" => (ReqProto::V2Decision, RequestKind::FileChange),
            "item/permissions/requestApproval" => (ReqProto::Permissions, RequestKind::Permission),
            _ => {
                // Elicitations, dynamic tool calls, auth
                // refresh: not offered by Otto's client.
                step.write(
                    json!({"id": rpc_id, "error": {"code": -32601, "message": format!("method not supported: {method}")}})
                        .to_string(),
                );
                return;
            }
        };
        let request_id = format!("codex-{}", rpc_key(&rpc_id));
        let s = |k: &str| params.get(k).and_then(Value::as_str).map(str::to_string);
        let command = match params.get("command") {
            Some(Value::String(c)) => Some(c.clone()),
            Some(Value::Array(a)) => Some(
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            _ => None,
        };
        let (title, prompt) = match kind {
            RequestKind::Command => ("Run command".to_string(), command),
            RequestKind::FileChange => (
                "Apply file changes".to_string(),
                s("grantRoot").map(|r| format!("write access under {r}")),
            ),
            _ => ("Grant permissions".to_string(), None),
        };
        let mut options = vec![ApprovalOption {
            decision: ApprovalDecision::Accept,
            label: "Approve".into(),
        }];
        options.push(ApprovalOption {
            decision: ApprovalDecision::AcceptForSession,
            label: "Approve for this session".into(),
        });
        options.push(ApprovalOption {
            decision: ApprovalDecision::Decline,
            label: "Decline".into(),
        });
        self.pending.insert(
            request_id.clone(),
            Pending {
                rpc_id,
                proto,
                permissions: params.get("permissions").cloned().unwrap_or(json!({})),
            },
        );
        let req_tid = params
            .get("threadId")
            .or_else(|| params.get("thread_id"))
            .and_then(Value::as_str);
        step.push(DriverEvent::Request {
            id: request_id,
            kind,
            title: Some(title),
            prompt,
            reason: s("reason"),
            options,
            tool_item_id: s("itemId").map(|i| self.item_id_for_thread(req_tid, &i)),
        });
    }

    fn answer(p: &Pending, decision: ApprovalDecision) -> String {
        let result = match p.proto {
            ReqProto::Question => json!({"answers": {}}),
            ReqProto::Elicitation => crate::questions::confirmation_result(decision),
            ReqProto::V2Decision => json!({"decision": match decision {
                ApprovalDecision::Accept => "accept",
                ApprovalDecision::AcceptForSession | ApprovalDecision::AcceptAlways => "acceptForSession",
                ApprovalDecision::Decline | ApprovalDecision::DeclineAlways => "decline",
                ApprovalDecision::Cancel => "cancel",
            }}),
            ReqProto::Permissions => match decision {
                ApprovalDecision::Accept => json!({"permissions": p.permissions, "scope": "turn"}),
                ApprovalDecision::AcceptForSession | ApprovalDecision::AcceptAlways => {
                    json!({"permissions": p.permissions, "scope": "session"})
                }
                ApprovalDecision::Decline
                | ApprovalDecision::DeclineAlways
                | ApprovalDecision::Cancel => {
                    json!({"permissions": {}, "scope": "turn"})
                }
            },
        };
        json!({"id": p.rpc_id, "result": result}).to_string()
    }

    fn on_goal(&self, step: &mut DriverStep, goal: &Value) {
        let Some(thread) = self.thread_id.as_deref() else {
            return;
        };
        if goal.get("threadId").and_then(Value::as_str) != Some(thread) {
            return;
        }
        let (Some(objective), Some(status)) = (goal["objective"].as_str(), goal["status"].as_str())
        else {
            return;
        };
        if !objective.trim().is_empty() && !status.trim().is_empty() {
            step.push(DriverEvent::Goal(Some(
                otto_core::agent_runtime::ProviderGoal {
                    objective: objective.into(),
                    status: status.into(),
                    tokens_used: goal["tokensUsed"].as_u64(),
                    token_budget: goal["tokenBudget"].as_u64(),
                    time_used_seconds: goal["timeUsedSeconds"].as_u64(),
                },
            )));
        }
    }

    fn on_response(
        &mut self,
        step: &mut DriverStep,
        id: u64,
        result: Option<Value>,
        error: Option<Value>,
    ) {
        if self.handle_mcp_reply(step, id, result.as_ref(), error.is_some()) {
            return;
        }
        if id == self.init_id && !self.ready && self.thread_req.is_none() {
            if let Some(e) = error {
                step.push(DriverEvent::Fatal(rpc_failure("handshake_error", &e)));
                return;
            }
            step.write(json!({"method": "initialized"}).to_string());
            self.start_thread(step);
        } else if let Some((_, resuming)) = self.thread_req.filter(|(t, _)| *t == id) {
            self.thread_req = None;
            if let Some(e) = error {
                if resuming && thread_in_use(&e) {
                    // The thread is open in another Codex client (the CLI):
                    // a fresh thread would silently fork the conversation —
                    // refuse with a readable reason instead (T3 Code
                    // `ThreadInUseError`, a445272c78). The next prompt retries.
                    step.push(DriverEvent::Fatal(
                        otto_core::agent_runtime::ProviderFailure {
                            class: "thread_in_use".into(),
                            message:
                                "this Codex thread is open in another Codex client — close it \
                                  there, then send again"
                                    .into(),
                            code: e.get("code").map(|c| c.to_string()),
                            retryable: Some(true),
                        },
                    ));
                    return;
                }
                // Recovery belongs to the runtime. It knows whether this is
                // an engine thread and owns the durable id and handoff.
                step.push(DriverEvent::Fatal(rpc_failure("handshake_error", &e)));
                return;
            }
            let r = result.unwrap_or(Value::Null);
            self.thread_id = match crate::driver::native_session_id(
                self.resume.as_deref(),
                r.pointer("/thread/id").and_then(Value::as_str),
            ) {
                Ok(id) => Some(id),
                Err(failure) => {
                    step.push(DriverEvent::Fatal(failure));
                    return;
                }
            };
            // A native resume starts a fresh driver. Seed the same replay
            // guard used on holder adoption before releasing a queued turn.
            if resuming {
                if let Some(turns) = r.pointer("/thread/turns").and_then(Value::as_array) {
                    for turn in turns.iter().rev().take(32).rev() {
                        if matches!(
                            turn["status"].as_str(),
                            Some("completed" | "failed" | "interrupted")
                        ) {
                            if let Some(id) = turn["id"].as_str().filter(|id| !id.is_empty()) {
                                self.remember_settled(id.to_owned());
                            }
                        }
                    }
                }
            }
            self.ready = true;
            if let Some(m) = r.get("model").and_then(Value::as_str) {
                self.thread_model = Some(m.to_string());
            }
            step.push(DriverEvent::Ready {
                native_thread_id: self.thread_id.clone(),
                model: r.get("model").and_then(Value::as_str).map(str::to_string),
            });
            // Its skills are its slash commands (`/name` → `{type: skill}`).
            let (id, line) = self.request("skills/list", json!({"cwds": [self.cwd]}));
            self.skills_req = Some(id);
            step.write(line);
            if resuming && self.thread_id.is_some() {
                let (id, line) =
                    self.request("thread/goal/get", json!({"threadId": self.thread_id}));
                self.goal_req = Some(id);
                step.write(line);
            }
            if let Some(req) = self.queued.take() {
                if let Err(e) = self.check_plan_model(&req) {
                    self.clear_turn(None);
                    step.push(DriverEvent::Terminal {
                        status: TurnTerminalStatus::Failed,
                        failure: Some(ProviderFailure {
                            class: "provider_error".into(),
                            message: e.0,
                            code: None,
                            retryable: Some(true),
                        }),
                        reason: None,
                    });
                    return;
                }
                if self.waits_for_skills(&req) {
                    self.queued = Some(req);
                } else {
                    self.send_turn(step, &req);
                }
            }
        } else if Some(id) == self.goal_req {
            self.goal_req = None;
            // Older app servers can decline this read. Keep the persisted goal.
            if let Some(goal) = result.as_ref().and_then(|r| r.get("goal")) {
                if goal.is_null() {
                    step.push(DriverEvent::Goal(None));
                } else {
                    self.on_goal(step, goal);
                }
            }
        } else if Some(id) == self.skills_req {
            self.skills_req = None;
            let skills = result
                .as_ref()
                .and_then(|r| r.get("data"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .flat_map(|e| {
                    e.get("skills")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                })
                .filter(|s| s.get("enabled").and_then(Value::as_bool) != Some(false))
                .filter_map(|s| {
                    let name = s.get("name")?.as_str()?.to_string();
                    let path = s.get("path")?.as_str()?.to_string();
                    let desc = s
                        .pointer("/interface/shortDescription")
                        .or_else(|| s.get("shortDescription"))
                        .or_else(|| s.get("description"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    Some((name, path, desc))
                })
                .collect::<Vec<_>>();
            self.skills = skills
                .iter()
                .map(|(n, p, _)| (n.clone(), p.clone()))
                .collect();
            step.push(DriverEvent::Commands(
                skills
                    .into_iter()
                    .map(|(n, _, d)| ProviderCommand::new(n, d))
                    .collect(),
            ));
            // Its skills may change while the thread still opens: the prompt
            // waits for the thread, which answers next.
            if self.ready {
                if let Some(req) = self.queued.take() {
                    self.send_turn(step, &req);
                }
            }
        } else if Some(id) == self.turn_req {
            if let Some(e) = error {
                if self.pending_model.is_some() {
                    step.push(DriverEvent::ModelNotApplied);
                }
                if let Some(previous) = self.plan_before_start {
                    self.plan = previous;
                }
                self.clear_turn(None);
                step.push(DriverEvent::Terminal {
                    status: TurnTerminalStatus::Failed,
                    failure: Some(rpc_failure("provider_error", &e)),
                    reason: None,
                });
                return;
            }
            if let Some(t) = result
                .as_ref()
                .and_then(|r| r.pointer("/turn/id"))
                .and_then(Value::as_str)
            {
                self.codex_turn = Some(t.to_string());
                self.confirm_selection(step);
            }
            self.maybe_interrupt(step);
        } else if self.steer_items.contains_key(&id) || self.steer_reqs.contains(&id) {
            self.steer_reqs.retain(|r| *r != id);
            if let Some(item_id) = self.steer_items.remove(&id) {
                let status = if error.is_some() {
                    TurnItemStatus::Failed
                } else if result.is_some() {
                    TurnItemStatus::Completed
                } else {
                    TurnItemStatus::Interrupted
                };
                step.push(DriverEvent::Interjection { item_id, status });
            }
            if let Some(e) = error {
                step.push(DriverEvent::Error(rpc_failure("provider_error", &e)));
            }
        } else if let Some(pos) = self.task_stops.iter().position(|(r, _)| *r == id) {
            let (_, task_id) = self.task_stops.swap_remove(pos);
            // The child's own `turn/completed` settles its card.
            let error = error.map(|e| rpc_failure("provider_error", &e).message);
            step.push(DriverEvent::TaskStopAnswered { task_id, error });
        }
    }

    /// `turn/interrupt` on every spawned agent's running turn (Codex does
    /// not promise to cascade a parent's interrupt to its child threads).
    fn interrupt_children(&mut self, step: &mut DriverStep) {
        let mut running: Vec<(String, String)> = self
            .subagents
            .values()
            .filter(|c| c.status.is_open() && !c.settled)
            .filter_map(|c| Some((c.child_thread_id.clone()?, c.child_turn_id.clone()?)))
            .collect();
        running.sort();
        for (thread, turn) in running {
            let (_, line) = self.request(
                "turn/interrupt",
                json!({"threadId": thread, "turnId": turn}),
            );
            step.write(line);
        }
    }

    fn maybe_interrupt(&mut self, step: &mut DriverStep) {
        if !self.interrupt_when_started {
            return;
        }
        if let (Some(thread), Some(turn)) = (&self.thread_id, &self.codex_turn) {
            let params = json!({"threadId": thread, "turnId": turn});
            let (_, line) = self.request("turn/interrupt", params);
            step.write(line);
            self.interrupt_when_started = false;
        }
    }
}

/// Project a Codex `ThreadItem` into an Otto [`TurnItem`], sharing accumulated
/// stream state in `items` and formatting its ID as `{id_prefix}:{codex_id}`.
pub(crate) fn project_codex_item(
    items: &mut HashMap<String, Item>,
    finished: &mut std::collections::HashSet<String>,
    id_prefix: &str,
    it: &Value,
    completed: bool,
) -> Option<TurnItem> {
    let cid = it.get("id").and_then(Value::as_str)?.to_string();
    let ty = it.get("type").and_then(Value::as_str)?;
    // A replayed completion with no aggregate no longer has a stream
    // buffer to fall back to. Keep the already projected command.
    let empty_command =
        ty == "commandExecution" && it["aggregatedOutput"].as_str().is_none_or(str::is_empty);
    if (!completed || empty_command) && finished.contains(&cid) {
        return None;
    }
    let empty_text = it
        .get("text")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty);
    let streamed = items.get(&cid).is_some_and(|i| !i.text.is_empty());
    let has_reasoning = ty == "reasoning"
        && ["summary", "content"].iter().any(|key| {
            it.get(*key).and_then(Value::as_array).is_some_and(|parts| {
                parts
                    .iter()
                    .any(|p| p.as_str().is_some_and(|s| !s.is_empty()))
            })
        });
    if matches!(ty, "agentMessage" | "reasoning") && empty_text && !streamed && !has_reasoning {
        // Shown from its first delta, never as an empty bubble; record its
        // start timestamp now so summary-only reasoning keeps real duration.
        if completed {
            items.remove(&cid);
        } else {
            items.entry(cid).or_default();
        }
        return None;
    }
    let st = items.entry(cid.clone()).or_default();
    let started_at = st.started_at;
    let s = |k: &str| it.get(k).and_then(Value::as_str).map(str::to_string);
    let status = match it.get("status").and_then(Value::as_str) {
        Some("inProgress") => TurnItemStatus::Running,
        Some("completed") => TurnItemStatus::Completed,
        Some("failed") => TurnItemStatus::Failed,
        Some("declined") => TurnItemStatus::Cancelled,
        _ if completed => TurnItemStatus::Completed,
        _ => TurnItemStatus::Running,
    };
    let (kind, title) = match ty {
        "agentMessage" => {
            if let Some(t) = s("text").filter(|t| !t.is_empty()) {
                st.text = t;
            }
            (
                TurnItemKind::AssistantMessage {
                    message_id: cid.clone(),
                    text: st.text.clone(),
                    streaming: !completed,
                },
                None,
            )
        }
        "reasoning" => {
            let joined = |k: &str| {
                it.get(k)
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .filter(|part| !part.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n\n")
                    })
                    .filter(|t| !t.is_empty())
            };
            if let Some(t) = joined("summary").or_else(|| joined("content")) {
                st.text = t;
            }
            (
                TurnItemKind::Reasoning {
                    text: st.text.clone(),
                    streaming: !completed,
                },
                None,
            )
        }
        "commandExecution" => {
            if let Some(o) = s("aggregatedOutput").filter(|o| !o.is_empty()) {
                st.output = o;
            }
            (
                TurnItemKind::CommandExecution {
                    input: s("command").unwrap_or_default(),
                    output: (!st.output.is_empty()).then(|| st.output.clone()),
                    exit_code: it.get("exitCode").and_then(Value::as_i64).map(|c| c as i32),
                },
                Some("Command".to_string()),
            )
        }
        "fileChange" => {
            let changes = it
                .get("changes")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let paths: Vec<&str> = changes
                .iter()
                .filter_map(|c| c.get("path").and_then(Value::as_str))
                .collect();
            let diff: Vec<&str> = changes
                .iter()
                .filter_map(|c| c.get("diff").and_then(Value::as_str))
                .collect();
            let file_name = match paths.len() {
                0 => "files".to_string(),
                1 => paths[0].to_string(),
                n => format!("{} (+{} more)", paths[0], n - 1),
            };
            (
                TurnItemKind::FileChange {
                    file_name,
                    diff_str: (!diff.is_empty()).then(|| diff.join("\n")),
                    old_str: None,
                    new_str: None,
                },
                Some("Edit".to_string()),
            )
        }
        "mcpToolCall" | "dynamicToolCall" => {
            let tool = s("tool").unwrap_or_else(|| "tool".into());
            let name = match s("server") {
                Some(server) => format!("{server}.{tool}"),
                None => tool,
            };
            let result = crate::tool_images::extract(
                it.get("result")
                    .filter(|v| !v.is_null())
                    .or_else(|| it.get("error").filter(|v| !v.is_null())),
            );
            let output = (!result.text.is_empty()).then_some(result.text);
            (
                TurnItemKind::DynamicTool {
                    tool_name: name.clone(),
                    input: it.get("arguments").cloned().unwrap_or(Value::Null),
                    output,
                    images: result.images,
                    image_files: Vec::new(),
                },
                Some(name),
            )
        }
        "webSearch" => (
            TurnItemKind::WebSearch {
                patterns: s("query").into_iter().collect(),
            },
            Some("Web search".to_string()),
        ),
        "contextCompaction" => (
            TurnItemKind::SystemNotice {
                message: "Context compacted".into(),
                task_settlement: None,
            },
            None,
        ),
        // Images Codex looked at or made exist only as files: the item
        // names them and the runtime serves them read-only.
        "imageView" => (
            TurnItemKind::DynamicTool {
                tool_name: "view_image".into(),
                input: json!({"path": s("path")}),
                output: None,
                images: Vec::new(),
                image_files: s("path").into_iter().collect(),
            },
            Some("View image".to_string()),
        ),
        "imageGeneration" => {
            let failure = it.get("failure").filter(|f| !f.is_null()).map(|f| {
                f.get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| f.to_string(), str::to_string)
            });
            (
                TurnItemKind::DynamicTool {
                    tool_name: "image_generation".into(),
                    input: json!({"prompt": s("revisedPrompt")}),
                    output: failure,
                    images: Vec::new(),
                    image_files: s("savedPath").into_iter().collect(),
                },
                Some("Generate image".to_string()),
            )
        }
        _ => return None,
    };
    let status = match kind {
        TurnItemKind::AssistantMessage { .. } | TurnItemKind::Reasoning { .. } => {
            if completed {
                TurnItemStatus::Completed
            } else {
                TurnItemStatus::Running
            }
        }
        _ => status,
    };
    let error = (status == TurnItemStatus::Failed)
        .then(|| match it.get("error") {
            Some(Value::String(e)) => e.clone(),
            Some(e @ Value::Object(_)) => e
                .get("message")
                .and_then(Value::as_str)
                .map_or_else(|| e.to_string(), str::to_string),
            _ => st.output.clone(),
        })
        .and_then(|e| tool_error(&e));
    if completed {
        items.remove(&cid);
    }
    let mut out = item(format!("{id_prefix}:{cid}"), status, title, kind);
    if completed && !status.is_open() {
        finished.insert(cid);
    }
    out.started_at = Some(started_at);
    out.error = error;
    Some(out)
}

/// Codex's "another client owns this thread" resume refusal (`-32600`,
/// "… already has an active writer").
fn thread_in_use(e: &Value) -> bool {
    e.get("code").and_then(Value::as_i64) == Some(-32600)
        && e.get("message")
            .and_then(Value::as_str)
            .is_some_and(|m| m.contains("active writer"))
}

/// Codex's `TurnError.codexErrorInfo` variant (`"usageLimitExceeded"`,
/// `"unauthorized"`, or the key of `{"httpConnectionFailed": {…}}`): the
/// failure's structured code, which `error_class` reads before any text.
fn codex_error_code(e: Option<&Value>) -> Option<String> {
    match e?.get("codexErrorInfo")? {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.keys().next().cloned(),
        _ => None,
    }
}

impl StructuredDriver for CodexDriver {
    fn provider(&self) -> RuntimeProvider {
        RuntimeProvider::Codex
    }

    fn reload_mcp(
        &mut self,
        result: tokio::sync::oneshot::Sender<Result<usize, DriverError>>,
    ) -> Result<DriverStep, DriverError> {
        self.begin_mcp_reload(result)
    }

    fn mcp_reload_pending(&self) -> bool {
        self.mcp_reload
            .as_ref()
            .is_some_and(mcp_reload::Reload::pending)
    }

    fn launch(&self, _ctx: &LaunchContext) -> LaunchSpec {
        // The model goes in `thread/start` (`codexThreadRuntimeParams`). The
        // context hook's flags (`--add-dir=`, `-c …`) are top-level codex
        // options `app-server` rejects after it, so the subcommand is the tail.
        LaunchSpec {
            program: self.program.clone(),
            args: Vec::new(),
            tail_args: vec!["app-server".into()],
            env: Vec::new(),
        }
    }

    fn tune(&mut self, tuning: &otto_core::economy::Tuning) {
        self.tuning = tuning.clone();
    }

    fn forks(&self) -> bool {
        true
    }

    /// Otto's context rides `-c developer_instructions=…`; a plan-mode turn
    /// replaces the thread's instructions, so leaving it hands these back.
    fn adopt_spec(&mut self, spec: &mut LaunchSpec) {
        self.developer_instructions =
            otto_sessions::manager::codex_developer_instructions(&spec.program, &spec.args);
    }

    fn start(&mut self, ctx: &LaunchContext) -> DriverStep {
        self.cwd = ctx.cwd.clone();
        self.model = ctx.model.clone();
        self.resume = ctx.resume.clone();
        self.sandboxed = ctx.sandboxed;
        self.access = ctx.access_mode;
        let mut step = DriverStep::default();
        let (id, line) = self.request(
            "initialize",
            json!({
                "clientInfo": {"name": "otto", "title": "Otto", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {
                    "experimentalApi": true,
                    "optOutNotificationMethods": ["turn/diff/updated"],
                },
            }),
        );
        self.init_id = id;
        step.write(line);
        step
    }

    fn prompt(&mut self, turn_id: &str, req: &RuntimePromptReq) -> Result<DriverStep, DriverError> {
        if self.turn_id.is_some() {
            return Err(DriverError("a prompt is already running".into()));
        }
        if self.ready {
            self.check_plan_model(req)?;
        }
        self.turn_id = Some(turn_id.to_string());
        self.turn_usage = None;
        self.failure = None;
        let mut step = DriverStep::default();
        let (req, dropped) = drop_unsupported_effort(
            RuntimeProvider::Codex,
            &RuntimeCapabilities::for_provider(RuntimeProvider::Codex).efforts,
            req,
        );
        if let Some(n) = dropped {
            step.push(DriverEvent::TurnItem(n));
        }
        self.flush_mcp_failures(&mut step);
        if self.ready && !self.waits_for_skills(&req) {
            self.send_turn(&mut step, &req);
        } else {
            self.queued = Some(req);
        }
        Ok(step)
    }

    fn pending_dispatch(&self) -> Option<&str> {
        self.queued.as_ref().and(self.turn_id.as_deref())
    }

    fn confirms_effort(&self) -> bool {
        true
    }

    /// `turn/steer {threadId, expectedTurnId, input}` (app-server v2): the
    /// input joins the running turn at its next step. Only once Codex named
    /// the turn (`turn/start`'s answer or `turn/started`); before that the
    /// message stays queued.
    fn steer(&mut self, req: &RuntimePromptReq) -> Result<DriverStep, DriverError> {
        if !self.ready
            || self.turn_id.is_none()
            || self.interrupt_when_started
            || self.waits_for_skills(req)
            || self.steer_items.len() >= 128
        {
            return Err(DriverError("no turn is running".into()));
        }
        let Some(thread_id) = self.thread_id.clone() else {
            return Err(DriverError("no thread is open".into()));
        };
        let Some(expected_turn_id) = self.codex_turn.clone() else {
            return Err(DriverError("turn has not started on the server yet".into()));
        };
        if req.plan != self.plan {
            return Err(DriverError(
                "plan mode changes wait for the next turn".into(),
            ));
        }
        // `turn/steer` carries no effort: a message at another effort waits
        // for the next turn (the runtime queues it) instead of running at
        // the old one.
        if req.effort.is_some() && req.effort != self.effort {
            return Err(DriverError(
                "a different reasoning effort applies from the next turn".into(),
            ));
        }
        let input = self.input(req);
        if input.is_empty() {
            return Err(DriverError("empty steer input".into()));
        }
        let mut step = DriverStep::default();
        let (id, line) = self.request(
            "turn/steer",
            json!({
                "threadId": thread_id,
                "input": input,
                "expectedTurnId": expected_turn_id,
            }),
        );
        self.steer_reqs.push(id);
        let item_id = format!("{}:steer:{id}", self.turn_id.as_deref().unwrap_or_default());
        self.steer_items.insert(id, item_id.clone());
        step.pending_steer_id = Some(item_id);
        step.write(line);
        Ok(step)
    }

    fn switches_model_live(&self) -> bool {
        true
    }

    /// The policy rides every `turn/start`.
    fn switches_access_live(&self, _to: RuntimeAccessMode) -> bool {
        true
    }

    fn interrupt(&mut self) -> DriverStep {
        let mut step = DriverStep::default();
        let mut open: Vec<(String, Pending)> = self.pending.drain().collect();
        open.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, p) in open {
            step.write(Self::answer(&p, ApprovalDecision::Cancel));
        }
        if self.queued.take().is_some()
            || (self.turn_req.is_none() && self.codex_turn.is_none() && self.turn_id.is_some())
        {
            self.clear_turn(None);
            step.push(DriverEvent::Terminal {
                status: TurnTerminalStatus::Interrupted,
                failure: None,
                reason: None,
            });
            return step;
        }
        self.interrupt_when_started = true;
        self.maybe_interrupt(&mut step);
        self.interrupt_children(&mut step);
        step
    }

    /// A spawned agent's running turn: `turn/interrupt {threadId, turnId}`
    /// on its child thread (shape checked against codex-cli 0.169.0's
    /// app-server schema). Unknown task, or a child whose turn Codex has
    /// not named: unsupported, so the runtime asks the agent.
    fn stop_task(&mut self, task_id: &str) -> TaskStop {
        let Some((thread, turn)) = self
            .subagents
            .values()
            .find(|c| c.bg_id() == task_id && c.status.is_open() && !c.settled)
            .and_then(|c| Some((c.child_thread_id.clone()?, c.child_turn_id.clone()?)))
        else {
            return TaskStop::Unsupported;
        };
        let (id, line) = self.request(
            "turn/interrupt",
            json!({"threadId": thread, "turnId": turn}),
        );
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
            .is_some_and(|p| p.proto == ReqProto::Question)
        {
            return Err(DriverError("this request needs question answers".into()));
        }
        let p = self
            .pending
            .remove(request_id)
            .ok_or_else(|| DriverError(format!("unknown request {request_id}")))?;
        let mut step = DriverStep::default();
        step.write(Self::answer(&p, decision));
        Ok(step)
    }

    fn respond_question(
        &mut self,
        request_id: &str,
        answers: &[otto_core::agent_runtime::QuestionAnswer],
    ) -> Result<DriverStep, DriverError> {
        let p = self
            .pending
            .get(request_id)
            .filter(|p| matches!(p.proto, ReqProto::Question | ReqProto::Elicitation))
            .ok_or_else(|| DriverError("no such pending question".into()))?;
        if p.proto == ReqProto::Elicitation {
            let questions =
                crate::questions::mcp_elicitation(&p.permissions).map_err(DriverError)?;
            otto_core::agent_runtime::validate_question_answers(&questions, answers)
                .map_err(DriverError)?;
            let result = crate::questions::elicitation_answer(&questions, answers);
            let mut step = DriverStep::default();
            step.write(json!({"id":p.rpc_id,"result":result}).to_string());
            self.pending.remove(request_id);
            return Ok(step);
        }
        let questions =
            crate::questions::native_questions(&p.permissions, false).map_err(DriverError)?;
        otto_core::agent_runtime::validate_question_answers(&questions, answers)
            .map_err(DriverError)?;
        let values: serde_json::Map<String, Value> = answers
            .iter()
            .map(|a| (a.question_id().to_string(), json!({"answers":a.values()})))
            .collect();
        let mut step = DriverStep::default();
        step.write(json!({"id":p.rpc_id,"result":{"answers":values}}).to_string());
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
            .filter(|p| matches!(p.proto, ReqProto::Question | ReqProto::Elicitation))
            .ok_or_else(|| DriverError("no such pending question".into()))?;
        let mut step = DriverStep::default();
        let result = if p.proto == ReqProto::Elicitation {
            json!({ "action": action })
        } else {
            json!({"answers":{}})
        };
        step.write(json!({"id":p.rpc_id,"result":result}).to_string());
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
        self.ready = false;
        self.abort_mcp_reload();
        self.steer_reqs.clear();
        self.pending.clear();
        self.items.clear();
        self.finished_items.clear();
        self.subagents.clear();
        self.child_thread_to_key.clear();
        self.child_items.clear();
        self.bg_tasks.clear();
        DriverStep::default()
    }

    fn snapshot_state(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    fn snapshot_state_raw(&self) -> Box<serde_json::value::RawValue> {
        serde_json::value::to_raw_value(self).unwrap_or_default()
    }

    fn restore_state(&mut self, state: &Value) -> Result<(), DriverError> {
        restore_keeping_program(self, state, |d| &mut d.program)
    }
}

impl CodexDriver {
    fn on_line_impl(&mut self, line: &str, emit_deltas: bool) -> DriverStep {
        #[derive(Deserialize)]
        struct RpcEnvelope<'a> {
            #[serde(default, borrow)]
            method: Option<std::borrow::Cow<'a, str>>,
            #[serde(default, borrow)]
            id: Option<&'a serde_json::value::RawValue>,
            #[serde(default, borrow)]
            params: Option<&'a serde_json::value::RawValue>,
            #[serde(default, borrow)]
            result: Option<&'a serde_json::value::RawValue>,
            #[serde(default, borrow)]
            error: Option<&'a serde_json::value::RawValue>,
        }
        #[derive(Deserialize)]
        struct DeltaParams<'a> {
            #[serde(rename = "threadId", default, borrow)]
            thread_id: Option<std::borrow::Cow<'a, str>>,
            #[serde(rename = "thread_id", default, borrow)]
            thread_id_snake: Option<std::borrow::Cow<'a, str>>,
            #[serde(rename = "turnId", default, borrow)]
            turn_id: Option<std::borrow::Cow<'a, str>>,
            #[serde(rename = "itemId", default, borrow)]
            item_id: Option<std::borrow::Cow<'a, str>>,
            #[serde(default, borrow)]
            delta: Option<std::borrow::Cow<'a, str>>,
        }
        let mut step = DriverStep::default();
        let Ok(env) = serde_json::from_str::<RpcEnvelope<'_>>(line) else {
            step.push(DriverEvent::Error(ProviderFailure {
                class: "protocol_error".into(),
                message: if self.mcp_reload.is_some() {
                    "Codex returned an unreadable response while reconnecting Otto.".into()
                } else {
                    format!(
                        "unparseable app-server output: {}",
                        line.chars().take(200).collect::<String>()
                    )
                },
                code: None,
                retryable: None,
            }));
            return step;
        };
        let id_raw = env.id.filter(|r| r.get() != "null");
        match (env.method.as_deref(), id_raw) {
            (Some(m), Some(id_r)) => {
                let id = serde_json::from_str::<Value>(id_r.get()).unwrap_or(Value::Null);
                let params = env
                    .params
                    .and_then(|p| serde_json::from_str::<Value>(p.get()).ok())
                    .unwrap_or(Value::Null);
                self.on_server_request(&mut step, id, m, params);
            }
            (None, Some(id_r)) => {
                if let Ok(n) = serde_json::from_str::<u64>(id_r.get()) {
                    let result = env
                        .result
                        .and_then(|r| serde_json::from_str::<Value>(r.get()).ok());
                    let error = env
                        .error
                        .and_then(|e| serde_json::from_str::<Value>(e.get()).ok());
                    self.on_response(&mut step, n, result, error);
                }
            }
            (Some(m), None) => {
                // Fast zero-Value path for streaming text & command output deltas.
                if matches!(
                    m,
                    "item/agentMessage/delta"
                        | "item/reasoning/summaryTextDelta"
                        | "item/reasoning/textDelta"
                        | "item/commandExecution/outputDelta"
                ) {
                    if let Some(dp) = env
                        .params
                        .and_then(|p| serde_json::from_str::<DeltaParams<'_>>(p.get()).ok())
                    {
                        let notif_tid = dp.thread_id.as_deref().or(dp.thread_id_snake.as_deref());
                        if let Some(child_tid) = notif_tid.filter(|t| self.is_child_thread(t)) {
                            let params = env
                                .params
                                .and_then(|p| serde_json::from_str::<Value>(p.get()).ok())
                                .unwrap_or(Value::Null);
                            self.on_child_notification(&mut step, child_tid, m, &params);
                            return step;
                        }
                        if let Some(foreign_tid) = notif_tid.filter(|t| {
                            !t.is_empty()
                                && self.thread_id.as_deref().is_some_and(|mine| mine != *t)
                        }) {
                            tracing::debug!(
                                method = %m,
                                foreign_tid,
                                "ignoring codex notification for untracked foreign threadId"
                            );
                            return step;
                        }
                        if self.stale_turn(dp.turn_id.as_deref())
                            || dp
                                .item_id
                                .as_deref()
                                .is_some_and(|id| self.finished_items.contains(id))
                        {
                            return step;
                        }
                        self.ensure_autonomous_turn(&mut step, dp.turn_id.as_deref());
                        if self.turn_id.is_some() {
                            if m == "item/commandExecution/outputDelta" {
                                if let (Some(cid), Some(d)) =
                                    (dp.item_id.as_deref(), dp.delta.as_deref())
                                {
                                    self.items
                                        .entry(cid.to_string())
                                        .or_default()
                                        .output
                                        .push_str(d);
                                    step.push(DriverEvent::CommandOutput {
                                        item_id: self.item_id(cid),
                                        chunk: d.to_string(),
                                    });
                                }
                            } else if let Some(cid) = dp.item_id.as_deref() {
                                let reasoning = m != "item/agentMessage/delta";
                                let d = dp.delta.as_deref().unwrap_or_default();
                                self.apply_text_delta(&mut step, cid, d, reasoning, emit_deltas);
                            }
                        }
                        return step;
                    }
                }
                let params = env
                    .params
                    .and_then(|p| serde_json::from_str::<Value>(p.get()).ok())
                    .unwrap_or(Value::Null);
                let notif_tid = params
                    .get("threadId")
                    .or_else(|| params.get("thread_id"))
                    .and_then(Value::as_str);
                if let Some(child_tid) = notif_tid.filter(|t| self.is_child_thread(t)) {
                    match m {
                        "mcpServer/startupStatus/updated" => {
                            self.on_mcp_startup(&mut step, &params);
                        }
                        "serverRequest/resolved" => {
                            if let Some(rid) = params.get("requestId") {
                                let request_id = format!("codex-{}", rpc_key(rid));
                                if self.pending.remove(&request_id).is_some() {
                                    step.push(DriverEvent::RequestClosed {
                                        request_id,
                                        status: RuntimeRequestStatus::Cancelled,
                                    });
                                }
                            }
                        }
                        _ => self.on_child_notification(&mut step, child_tid, m, &params),
                    }
                    return step;
                }
                // Thread-scoped notifications for an untracked/evicted foreign
                // threadId must never terminate or corrupt the parent turn.
                if let Some(foreign_tid) = notif_tid.filter(|t| {
                    !t.is_empty() && self.thread_id.as_deref().is_some_and(|mine| mine != *t)
                }) {
                    if matches!(
                        m,
                        "turn/started"
                            | "turn/completed"
                            | "turn/plan/updated"
                            | "item/started"
                            | "item/completed"
                            | "item/agentMessage/delta"
                            | "item/reasoning/summaryTextDelta"
                            | "item/reasoning/textDelta"
                            | "item/commandExecution/outputDelta"
                            | "thread/tokenUsage/updated"
                            | "thread/name/updated"
                            | "error"
                    ) {
                        tracing::debug!(
                            method = %m,
                            foreign_tid,
                            "ignoring codex notification for untracked foreign threadId"
                        );
                        return step;
                    }
                }
                let native = match m {
                    "turn/started" | "turn/completed" => {
                        params.pointer("/turn/id").and_then(Value::as_str)
                    }
                    "item/started" | "item/completed"
                        if params.pointer("/item/type").and_then(Value::as_str)
                            == Some("subAgentActivity") =>
                    {
                        None
                    }
                    "item/started"
                    | "item/completed"
                    | "turn/plan/updated"
                    | "thread/tokenUsage/updated"
                    | "error" => params.get("turnId").and_then(Value::as_str),
                    _ => None,
                }
                .filter(|s| !s.is_empty());
                if self.stale_turn(native) {
                    return step;
                }
                match m {
                    "turn/started" => {
                        self.ensure_autonomous_turn(&mut step, native);
                        if let Some(t) = native {
                            self.codex_turn = Some(t.to_string());
                            self.confirm_selection(&mut step);
                        }
                        self.maybe_interrupt(&mut step);
                    }
                    "item/started" | "item/completed" => {
                        // A child can finish after the parent has gone idle.
                        // Activity items update its card without opening a parent turn.
                        if params.pointer("/item/type").and_then(Value::as_str)
                            == Some("subAgentActivity")
                        {
                            self.on_subagent_activity(&mut step, &params["item"]);
                            return step;
                        }
                        self.ensure_autonomous_turn(&mut step, native);
                        if self.turn_id.is_some() {
                            if let Some(item) = params.get("item") {
                                let ty = item.get("type").and_then(Value::as_str).unwrap_or("");
                                if matches!(ty, "collabAgentToolCall" | "collabToolCall") {
                                    self.on_collab_item(
                                        &mut step,
                                        item,
                                        m == "item/completed",
                                        None,
                                    );
                                } else if let Some(i) = self.project(item, m == "item/completed") {
                                    step.push(DriverEvent::TurnItem(i));
                                }
                            }
                        }
                    }
                    "subAgentActivity" | "subagent/activity" => {
                        self.on_subagent_activity(&mut step, &params);
                    }
                    "turn/plan/updated" => {
                        self.ensure_autonomous_turn(&mut step, native);
                        if self.turn_id.is_some() {
                            self.on_plan(&mut step, &params);
                        }
                    }
                    "thread/tokenUsage/updated" => self.on_usage(&mut step, &params),
                    "thread/goal/updated" | "thread/goal/cleared"
                        if notif_tid.is_some() && notif_tid == self.thread_id.as_deref() =>
                    {
                        self.goal_req = None;
                        if m == "thread/goal/cleared" {
                            step.push(DriverEvent::Goal(None));
                        } else {
                            self.on_goal(&mut step, &params["goal"]);
                        }
                    }
                    "thread/name/updated" => {
                        if let Some(name) = params.get("threadName").and_then(Value::as_str) {
                            step.push(DriverEvent::Title(name.to_string()));
                        }
                    }
                    "skills/changed" => {
                        let (id, line) = self.request(
                            "skills/list",
                            json!({"cwds": [self.cwd], "forceReload": true}),
                        );
                        self.skills_req = Some(id);
                        step.write(line);
                    }
                    "mcpServer/startupStatus/updated" => self.on_mcp_startup(&mut step, &params),
                    "error" => {
                        if params.get("willRetry").and_then(Value::as_bool) != Some(true) {
                            if let Some(e) = params.get("error") {
                                let mut f = rpc_failure("provider_error", e);
                                f.code = f.code.or_else(|| codex_error_code(Some(e)));
                                self.failure = Some(f);
                            }
                        } else if self.turn_id.is_some() {
                            // T3 Code #29208: a retry shows as the turn's retry row.
                            let why = params.pointer("/error/message").and_then(Value::as_str);
                            step.push(DriverEvent::TurnItem(crate::driver::retry_notice(
                                &self.turn(),
                                None,
                                None,
                                why,
                            )));
                        }
                    }
                    "serverRequest/resolved" => {
                        if let Some(rid) = params.get("requestId") {
                            let request_id = format!("codex-{}", rpc_key(rid));
                            if self.pending.remove(&request_id).is_some() {
                                step.push(DriverEvent::RequestClosed {
                                    request_id,
                                    status: RuntimeRequestStatus::Cancelled,
                                });
                            }
                        }
                    }
                    "turn/completed" if self.turn_id.is_some() => {
                        self.on_turn_completed(&mut step, &params)
                    }
                    _ => {}
                }
            }
            (None, None) => {}
        }
        step
    }
}

/// `mcpServer/startupStatus/updated` as the thread's server list shows it
/// (`starting` | `ready` | `failed`; an auth failure reads as sign-in).
fn codex_mcp_status(name: &str, params: &Value) -> otto_core::agent_runtime::McpServerStatus {
    use otto_core::agent_runtime::{McpServerSource, McpServerState as St, McpServerStatus};
    let error = params
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let state = match params
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "ready" => St::Connected,
        "starting" => St::Starting,
        "failed" if looks_like_auth_error(error) => St::NeedsAuth,
        _ => St::Failed,
    };
    let s = McpServerStatus::new(name, McpServerSource::Cli, state);
    match state {
        St::NeedsAuth => s.because(format!("Sign in with `codex mcp login {name}`")),
        St::Failed if !error.is_empty() => s.because(error),
        St::Failed => s.because("Codex couldn’t start it"),
        _ => s,
    }
}

fn looks_like_auth_error(error: &str) -> bool {
    let hb = error.as_bytes();
    for needle in [b"auth".as_slice(), b"401", b"login", b"oauth"] {
        if needle.len() > hb.len() {
            continue;
        }
        let first = needle[0];
        let first_hi = first.to_ascii_uppercase();
        for i in 0..=(hb.len() - needle.len()) {
            let b = hb[i];
            if (b == first || b == first_hi) && hb[i..i + needle.len()].eq_ignore_ascii_case(needle)
            {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(resume: Option<&str>, sandboxed: bool) -> LaunchContext {
        LaunchContext {
            mcp_servers: Vec::new(),
            session_id: "s".into(),
            cwd: "/w".into(),
            model: None,
            resume: resume.map(str::to_string),
            sandboxed,
            access_mode: RuntimeAccessMode::default(),
        }
    }

    fn parse(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    fn feed(d: &mut CodexDriver, v: Value) -> DriverStep {
        d.on_line(&v.to_string())
    }

    fn ready(d: &mut CodexDriver, sandboxed: bool) {
        let s = d.start(&ctx(None, sandboxed));
        let init = parse(&s.writes[0]);
        assert_eq!(init["method"], "initialize");
        assert!(
            init.get("jsonrpc").is_none(),
            "app-server framing has no jsonrpc"
        );
        let s = feed(d, json!({"id": 1, "result": {"userAgent": "otto/0.166.0"}}));
        assert_eq!(parse(&s.writes[0])["method"], "initialized");
        let start = parse(&s.writes[1]);
        assert_eq!(start["method"], "thread/start");
        assert_eq!(start["params"]["approvalPolicy"], "untrusted");
        let s = feed(
            d,
            json!({"id": start["id"], "result": {"thread": {"id": "th1"}, "model": "gpt"}}),
        );
        assert!(matches!(
            &s.events[0],
            DriverEvent::Ready { native_thread_id: Some(t), .. } if t == "th1"
        ));
    }

    #[test]
    fn native_resume_history_does_not_end_the_waiting_prompt() {
        let mut d = CodexDriver::default();
        d.start(&ctx(Some("old"), false));
        feed(&mut d, json!({"id":1,"result":{}}));
        let waiting = d.prompt("t", &RuntimePromptReq::of("continue")).unwrap();
        assert!(waiting.dispatch_turn.is_none());
        let ready = feed(
            &mut d,
            json!({"id":2,"result":{"thread":{"id":"old","turns":[
                {"id":"done","status":"completed"},{"id":"next","status":"inProgress"}
            ]}}}),
        );
        assert_eq!(ready.dispatch_turn.as_deref(), Some("t"));
        let finish = |id| json!({"method":"turn/completed","params":{"threadId":"old","turn":{"id":id,"status":"completed"}}});
        assert!(feed(&mut d, finish("done")).events.is_empty());
        assert_eq!(d.turn_id.as_deref(), Some("t"));
        assert!(matches!(
            feed(&mut d, finish("next")).events[..],
            [DriverEvent::Terminal { .. }]
        ));
    }

    #[test]
    fn replayed_item_delta_after_adoption_cannot_reopen_a_completed_answer() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        feed(
            &mut d,
            json!({"method":"item/completed","params":{"turnId":"a","item":{"id":"m","type":"agentMessage","text":"done"}}}),
        );
        let mut restored = CodexDriver::default();
        restored.restore_state(&d.snapshot_state()).unwrap();
        let delta = |turn| {
            json!({"method":"item/agentMessage/delta","params":{"turnId":turn,"itemId":"m","delta":"done"}}).to_string()
        };
        assert!(restored.on_line_streaming(&delta("a")).events.is_empty());
        feed(
            &mut restored,
            json!({"method":"turn/completed","params":{"turn":{"id":"a","status":"completed"}}}),
        );
        restored
            .prompt("u", &RuntimePromptReq::of("again"))
            .unwrap();
        assert!(
            matches!(&restored.on_line_streaming(&delta("b")).events[..], [DriverEvent::TextDelta{delta,..}] if delta=="done")
        );
    }

    #[test]
    fn empty_completion_keeps_streamed_answer() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        d.on_line_streaming(
            &json!({"method":"item/agentMessage/delta","params":{"itemId":"a","delta":"answer"}})
                .to_string(),
        );
        let s = feed(
            &mut d,
            json!({"method":"item/completed","params":{"item":{"id":"a","type":"agentMessage","text":""}}}),
        );
        assert!(
            matches!(&s.events[..], [DriverEvent::TurnItem(i)] if matches!(&i.kind, TurnItemKind::AssistantMessage{text,streaming:false,..} if text=="answer"))
        );
    }

    #[test]
    fn empty_reasoning_parts_do_not_hide_content() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        let s = feed(
            &mut d,
            json!({"method":"item/completed","params":{"item":{"id":"r","type":"reasoning","summary":["",""],"content":["why"]}}}),
        );
        assert!(
            matches!(&s.events[..], [DriverEvent::TurnItem(i)] if matches!(&i.kind, TurnItemKind::Reasoning{text,..} if text=="why"))
        );
    }

    #[test]
    fn codex_plan_change_waits_for_the_next_prompt() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        let normal = RuntimePromptReq::of("go");
        let plan = RuntimePromptReq {
            plan: true,
            ..RuntimePromptReq::of("plan")
        };
        d.prompt("t", &normal).unwrap();
        feed(
            &mut d,
            json!({"method":"turn/started","params":{"turn":{"id":"a"}}}),
        );
        assert!(d.steer(&plan).is_err());
        assert!(d.steer(&normal).is_ok());
        feed(
            &mut d,
            json!({"method":"turn/completed","params":{"turn":{"id":"a","status":"completed"}}}),
        );
        d.prompt("u", &plan).unwrap();
        feed(
            &mut d,
            json!({"method":"turn/started","params":{"turn":{"id":"b"}}}),
        );
        assert!(d.steer(&normal).is_err());
        assert!(d.steer(&plan).is_ok());
    }

    #[test]
    fn plan_requested_before_handshake_never_sends_a_normal_turn_without_model() {
        let mut d = CodexDriver::default();
        d.start(&ctx(None, false));
        feed(&mut d, json!({"id":1,"result":{}}));
        let plan = RuntimePromptReq {
            plan: true,
            ..RuntimePromptReq::of("plan")
        };
        d.prompt("t", &plan).unwrap();
        let step = feed(&mut d, json!({"id":2,"result":{"thread":{"id":"th"}}}));
        assert!(step
            .writes
            .iter()
            .all(|w| parse(w)["method"] != "turn/start"));
        assert!(step.events.iter().any(|e| matches!(
            e,
            DriverEvent::Terminal {
                status: TurnTerminalStatus::Failed,
                ..
            }
        )));
        let explicit = RuntimePromptReq {
            model: Some("chosen".into()),
            ..plan
        };
        let retry = d.prompt("u", &explicit).unwrap();
        let mode = &parse(&retry.writes[0])["params"]["collaborationMode"];
        assert_eq!(mode["mode"], "plan");
        assert_eq!(mode["settings"]["model"], "chosen");
    }

    #[test]
    fn codex_usage_sums_distinct_calls_after_resume_and_keeps_context_local() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t1", &RuntimePromptReq::of("go")).unwrap();
        let packet = |input, output, cached| {
            json!({"method":"thread/tokenUsage/updated","params":{
            "threadId":"th1","tokenUsage":{"modelContextWindow":1000,
            "total":{"inputTokens":input,"outputTokens":output,"cachedInputTokens":cached},
            "last":{"inputTokens":10,"outputTokens":4,"cachedInputTokens":2,"totalTokens":14}}}})
        };
        let first = feed(&mut d, packet(510, 104, 42));
        assert!(matches!(&first.events[0],DriverEvent::Usage(u) if u.input_tokens==10));
        let mut restored = CodexDriver::default();
        restored.restore_state(&d.snapshot_state()).unwrap();
        assert!(feed(&mut restored, packet(510, 104, 42)).events.is_empty());
        let next = feed(&mut restored, packet(520, 108, 44));
        assert!(
            matches!(&next.events[0],DriverEvent::Usage(u) if u.input_tokens==20 && u.output_tokens==8 && u.cached_input_tokens==Some(4)
                && (u.model_calls, u.first_context_tokens, u.peak_context_tokens)
                    == (Some(2), Some(10), Some(10)))
        );
        assert!(
            matches!(&next.events[1],DriverEvent::ContextUsage(u) if u.used_tokens==14 && u.max_tokens==Some(1000))
        );
        feed(
            &mut restored,
            json!({"method":"turn/completed","params":{"threadId":"th1","turn":{"id":"native-1","status":"completed"}}}),
        );
        restored
            .prompt("t2", &RuntimePromptReq::of("again"))
            .unwrap();
        let fresh = feed(&mut restored, packet(530, 112, 46));
        assert!(matches!(&fresh.events[0],DriverEvent::Usage(u) if u.input_tokens==10));
    }

    #[test]
    fn usage_preserves_zero_without_inventing_missing_counts() {
        let mut driver = CodexDriver::default();
        let mut step = DriverStep::default();
        driver.on_usage(&mut step, &json!({"tokenUsage":{"last":null}}));
        assert!(step.events.is_empty());
        driver.on_usage(
            &mut step,
            &json!({"tokenUsage":{"last":{"inputTokens":2,"outputTokens":3,"cachedInputTokens":0}}}),
        );
        assert!(matches!(
            &step.events[0],
            DriverEvent::Usage(u) if u.cached_input_tokens == Some(0) && u.reasoning_tokens.is_none()
        ));
    }

    #[test]
    fn sandbox_policy_follows_otto_seatbelt() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, true);
        let s = d.prompt("t1", &RuntimePromptReq::of("hi")).unwrap();
        let turn = parse(&s.writes[0]);
        assert_eq!(turn["params"]["sandboxPolicy"]["type"], "externalSandbox");
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let s = d.prompt("t1", &RuntimePromptReq::of("hi")).unwrap();
        assert_eq!(
            parse(&s.writes[0])["params"]["sandboxPolicy"]["type"],
            "readOnly"
        );
    }

    /// A thread another Codex client is writing is refused, not forked.
    #[test]
    fn resume_of_a_thread_in_use_is_refused_not_forked() {
        let mut d = CodexDriver::with_program("codex");
        let _ = d.start(&ctx(Some("old"), false));
        let s = feed(&mut d, json!({"id": 1, "result": {}}));
        let resume = parse(&s.writes[1]);
        let s = feed(
            &mut d,
            json!({"id": resume["id"], "error": {"code": -32600, "message": "thread old already has an active writer"}}),
        );
        assert!(s.writes.is_empty(), "no fresh thread/start");
        assert!(matches!(&s.events[0], DriverEvent::Fatal(f) if f.class == "thread_in_use"));
    }

    #[test]
    fn resume_failure_never_silently_starts_a_fresh_thread() {
        let mut d = CodexDriver::with_program("codex");
        let _ = d.start(&ctx(Some("old"), false));
        let s = feed(&mut d, json!({"id": 1, "result": {}}));
        let resume = parse(&s.writes[1]);
        assert_eq!(resume["method"], "thread/resume");
        assert_eq!(resume["params"]["threadId"], "old");
        assert_eq!(resume["params"]["excludeTurns"], true);
        let s = feed(
            &mut d,
            json!({"id": resume["id"], "error": {"code": -32600, "message": "no rollout"}}),
        );
        assert!(s.writes.is_empty());
        assert!(matches!(&s.events[0], DriverEvent::Fatal(f) if f.message == "no rollout"));
    }

    #[test]
    fn deltas_items_approval_and_turn_end() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let s = d.prompt("t1", &RuntimePromptReq::of("go")).unwrap();
        let turn_req = parse(&s.writes[0]);
        feed(
            &mut d,
            json!({"id": turn_req["id"], "result": {"turn": {"id": "ct1", "items": [], "status": "inProgress"}}}),
        );
        feed(
            &mut d,
            json!({"method": "item/started", "params": {"threadId": "th1", "turnId": "ct1", "item": {"type": "agentMessage", "id": "a1", "text": ""}}}),
        );
        let s = feed(
            &mut d,
            json!({"method": "item/agentMessage/delta", "params": {"threadId": "th1", "turnId": "ct1", "itemId": "a1", "delta": "he"}}),
        );
        let s2 = feed(
            &mut d,
            json!({"method": "item/agentMessage/delta", "params": {"threadId": "th1", "turnId": "ct1", "itemId": "a1", "delta": "y"}}),
        );
        let DriverEvent::TurnItem(i) = &s2.events[0] else {
            panic!()
        };
        assert!(
            matches!(&i.kind, TurnItemKind::AssistantMessage { text, streaming: true, .. } if text == "hey")
        );
        drop(s);
        // A command approval.
        let s = feed(
            &mut d,
            json!({"id": 7, "method": "item/commandExecution/requestApproval", "params": {"threadId": "th1", "turnId": "ct1", "itemId": "c1", "startedAtMs": 0, "command": "rm -rf build", "reason": "cleanup"}}),
        );
        let DriverEvent::Request {
            id, prompt, reason, ..
        } = &s.events[0]
        else {
            panic!()
        };
        assert_eq!(id, "codex-7");
        assert_eq!(prompt.as_deref(), Some("rm -rf build"));
        assert_eq!(reason.as_deref(), Some("cleanup"));
        let s = d
            .respond("codex-7", ApprovalDecision::AcceptForSession)
            .unwrap();
        let r = parse(&s.writes[0]);
        assert_eq!(r["id"], 7);
        assert_eq!(r["result"]["decision"], "acceptForSession");
        // Output streams; completion settles.
        let s = feed(
            &mut d,
            json!({"method": "item/commandExecution/outputDelta", "params": {"threadId": "th1", "turnId": "ct1", "itemId": "c1", "delta": "ok\n"}}),
        );
        assert!(
            matches!(&s.events[0], DriverEvent::CommandOutput { chunk, .. } if chunk == "ok\n")
        );
        let s = feed(
            &mut d,
            json!({"method": "item/completed", "params": {"threadId": "th1", "turnId": "ct1", "item": {"type": "commandExecution", "id": "c1", "command": "rm -rf build", "status": "completed", "exitCode": 0, "cwd": "/w", "commandActions": []}}}),
        );
        let DriverEvent::TurnItem(i) = &s.events[0] else {
            panic!()
        };
        assert!(
            matches!(&i.kind, TurnItemKind::CommandExecution { exit_code: Some(0), output: Some(o), .. } if o == "ok\n")
        );
        let s = feed(
            &mut d,
            json!({"method": "item/completed", "params": {"threadId": "th1", "turnId": "ct1", "item": {"type": "agentMessage", "id": "a1", "text": "hey"}}}),
        );
        let DriverEvent::TurnItem(i) = &s.events[0] else {
            panic!()
        };
        assert!(!i.is_streaming() && i.status == TurnItemStatus::Completed);
        let s = feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"threadId": "th1", "turn": {"id": "ct1", "items": [], "status": "completed"}}}),
        );
        assert!(matches!(
            s.events[0],
            DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                ..
            }
        ));
    }

    /// T3 Code #29208: `error{willRetry}` is the turn's retry row, not a
    /// silent drop; a final error still fails the turn.
    #[test]
    fn a_retrying_error_is_the_turns_retry_row() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        d.prompt("t1", &RuntimePromptReq::of("go")).unwrap();
        let s = feed(
            &mut d,
            json!({"method":"error","params":{"error":{"message":"Reconnecting... 2/5"},"willRetry":true,"threadId":"th1","turnId":"u1"}}),
        );
        let DriverEvent::TurnItem(row) = &s.events[0] else {
            panic!("{:?}", s.events)
        };
        assert!(row.id.ends_with(crate::driver::RETRY_NOTICE_SUFFIX));
        assert!(
            matches!(&row.kind, TurnItemKind::SystemNotice { message, .. }
            if message == "Provider retry · Reconnecting... 2/5")
        );
        assert!(d.failure.is_none());
    }

    #[test]
    fn interrupt_cancels_requests_and_waits_for_the_codex_turn_id() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let s = d.prompt("t1", &RuntimePromptReq::of("go")).unwrap();
        let turn_req = parse(&s.writes[0]);
        // Interrupt before turn/start answered: deferred until the id is known.
        let s = d.interrupt();
        assert!(s.writes.is_empty());
        let s = feed(
            &mut d,
            json!({"id": turn_req["id"], "result": {"turn": {"id": "ct9", "items": [], "status": "inProgress"}}}),
        );
        let int = parse(&s.writes[0]);
        assert_eq!(int["method"], "turn/interrupt");
        assert_eq!(int["params"]["turnId"], "ct9");
        // Open approvals answer `cancel`.
        feed(
            &mut d,
            json!({"id": 8, "method": "item/fileChange/requestApproval", "params": {"threadId": "th1", "turnId": "ct9", "itemId": "f1", "startedAtMs": 0}}),
        );
        let s = d.interrupt();
        assert_eq!(parse(&s.writes[0])["result"]["decision"], "cancel");
        let s = feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"threadId": "th1", "turn": {"id": "ct9", "items": [], "status": "interrupted"}}}),
        );
        assert!(matches!(
            s.events[0],
            DriverEvent::Terminal {
                status: TurnTerminalStatus::Interrupted,
                ..
            }
        ));
    }

    #[test]
    fn unsupported_server_requests_get_method_not_found() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let s = feed(
            &mut d,
            json!({"id": 3, "method": "unsupported/method", "params": {}}),
        );
        assert_eq!(parse(&s.writes[0])["error"]["code"], -32601);
    }

    #[test]
    fn access_modes_set_each_turns_policy_and_failed_items_carry_errors() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        assert!(d.switches_access_live(RuntimeAccessMode::FullAccess));
        for (mode, approval, sandbox) in [
            (
                RuntimeAccessMode::AutoAcceptEdits,
                "on-request",
                "workspaceWrite",
            ),
            (RuntimeAccessMode::FullAccess, "never", "dangerFullAccess"),
            (RuntimeAccessMode::ApprovalRequired, "untrusted", "readOnly"),
        ] {
            let req = RuntimePromptReq {
                access_mode: Some(mode),
                ..RuntimePromptReq::of("go")
            };
            let p = parse(&d.prompt(approval, &req).unwrap().writes[0])["params"].clone();
            assert_eq!(p["approvalPolicy"], approval);
            assert_eq!(p["sandboxPolicy"]["type"], sandbox);
            feed(
                &mut d,
                json!({"method": "turn/completed", "params": {"threadId": "th1", "turn": {"id": approval, "items": [], "status": "completed"}}}),
            );
        }
        // Seatbelt-confined: always the external sandbox.
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, true);
        let req = RuntimePromptReq {
            access_mode: Some(RuntimeAccessMode::FullAccess),
            ..RuntimePromptReq::of("go")
        };
        let p = parse(&d.prompt("t1", &req).unwrap().writes[0])["params"].clone();
        assert_eq!(
            (
                p["approvalPolicy"].as_str(),
                p["sandboxPolicy"]["type"].as_str()
            ),
            (Some("never"), Some("externalSandbox"))
        );
        let s = feed(
            &mut d,
            json!({"method": "item/completed", "params": {"threadId": "th1", "turnId": "ct1", "item": {"type": "mcpToolCall", "id": "m1", "server": "web", "tool": "fetch", "status": "failed", "error": {"message": "timed out"}}}}),
        );
        let DriverEvent::TurnItem(i) = &s.events[0] else {
            panic!()
        };
        assert_eq!(i.error.as_deref(), Some("timed out"));
        let s = feed(
            &mut d,
            json!({"id": 9, "method": "item/fileChange/requestApproval", "params": {"threadId": "th1", "turnId": "ct1", "itemId": "f1"}}),
        );
        assert!(
            matches!(&s.events[0], DriverEvent::Request { tool_item_id: Some(t), .. } if t == "t1:codex:f1")
        );
        // A PDF goes as the path the runtime saved it at (no document input).
        let pdf = RuntimePromptReq {
            files: vec![otto_core::agent_runtime::PromptFile {
                path: Some("/data/att/x.pdf".into()),
                mime: "application/pdf".into(),
                name: "a.pdf".into(),
                data_base64: "JVBERg==".into(),
            }],
            ..RuntimePromptReq::of("read")
        };
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let s = d.prompt("t1", &pdf).unwrap();
        let turn: Value = serde_json::from_str(s.writes.last().unwrap()).unwrap();
        assert_eq!(
            turn["params"]["input"][0]["text"],
            "read\n\n[Attached file \"a.pdf\" (application/pdf) is saved at: /data/att/x.pdf]"
        );
    }

    #[test]
    fn plan_mode_rides_the_turn_and_leaving_it_restores_the_instructions() {
        let mut d = CodexDriver::with_program("codex");
        let mut spec = LaunchSpec {
            program: "/usr/bin/sandbox-exec".into(),
            args: vec![
                "-p".into(),
                "profile".into(),
                "codex".into(),
                "-c".into(),
                "developer_instructions=CUSTOM".into(),
                "--config=developer_instructions=\"CUSTOM\\n\\nOTTO CONTEXT\"".into(),
                "app-server".into(),
                "--".into(),
                "-c".into(),
                "developer_instructions=positional".into(),
            ],
            ..LaunchSpec::default()
        };
        d.adopt_spec(&mut spec);
        ready(&mut d, false);
        let plan = RuntimePromptReq {
            plan: true,
            ..RuntimePromptReq::of("think first")
        };
        let s = d.prompt("t1", &plan).unwrap();
        let turn: Value = serde_json::from_str(s.writes.last().unwrap()).unwrap();
        assert_eq!(turn["params"]["collaborationMode"]["mode"], "plan");
        assert_eq!(
            turn["params"]["collaborationMode"]["settings"]["model"],
            "gpt"
        );
        assert!(turn["params"]["collaborationMode"]["settings"]
            .get("developer_instructions")
            .is_none());
        feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"threadId": "th1", "turn": {"id": "ct1", "status": "completed"}}}),
        );
        let s = d.prompt("t2", &RuntimePromptReq::of("now do it")).unwrap();
        let turn: Value = serde_json::from_str(s.writes.last().unwrap()).unwrap();
        assert_eq!(turn["params"]["collaborationMode"]["mode"], "default");
        assert_eq!(
            turn["params"]["collaborationMode"]["settings"]["developer_instructions"],
            "CUSTOM\n\nOTTO CONTEXT"
        );
        feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"threadId": "th1", "turn": {"id": "ct2", "status": "completed"}}}),
        );
        // Out of plan mode, turns carry no collaboration mode at all.
        let s = d.prompt("t3", &RuntimePromptReq::of("more")).unwrap();
        let turn: Value = serde_json::from_str(s.writes.last().unwrap()).unwrap();
        assert!(turn["params"].get("collaborationMode").is_none());
    }

    #[test]
    fn first_slash_prompt_waits_for_the_catalog_and_stop_cannot_leak_it() {
        for stop in [false, true] {
            let mut d = CodexDriver::default();
            d.start(&ctx(None, false));
            let init = feed(&mut d, json!({"id":1,"result":{}}));
            let start = parse(&init.writes[1]);
            let queued = d
                .prompt("t", &RuntimePromptReq::of("/review file"))
                .unwrap();
            assert!(queued.writes.is_empty());
            let opened = feed(
                &mut d,
                json!({"id":start["id"],"result":{"thread":{"id":"th1"},"model":"gpt"}}),
            );
            assert_eq!(opened.writes.len(), 1);
            let list = parse(&opened.writes[0]);
            assert_eq!(list["method"], "skills/list");
            if stop {
                d.interrupt();
            }
            let step = feed(
                &mut d,
                json!({"id":list["id"],"result":{"data":[{"skills":[{"name":"review","path":"/w/review/SKILL.md","enabled":true}]}]}}),
            );
            if stop {
                assert!(step.writes.is_empty());
            } else {
                let turn = parse(&step.writes[0]);
                assert_eq!(turn["params"]["input"][0]["type"], "skill");
                assert_eq!(turn["params"]["input"][1]["text"], "file");
            }
        }
    }

    #[test]
    fn rejected_turn_cannot_change_the_next_plan_model_or_effort() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        let step = d
            .prompt(
                "t",
                &RuntimePromptReq {
                    model: Some("unavailable".into()),
                    effort: Some("high".into()),
                    ..RuntimePromptReq::of("try")
                },
            )
            .unwrap();
        let request = parse(&step.writes[0]);
        let failed = feed(
            &mut d,
            json!({"id":request["id"],"error":{"code":-32602,"message":"model unavailable"}}),
        );
        assert!(failed.events.contains(&DriverEvent::ModelNotApplied));
        assert!(!failed
            .events
            .iter()
            .any(|e| matches!(e, DriverEvent::EffortApplied { .. })));
        let plan = d
            .prompt(
                "t2",
                &RuntimePromptReq {
                    plan: true,
                    ..RuntimePromptReq::of("plan")
                },
            )
            .unwrap();
        assert_eq!(
            parse(&plan.writes[0])["params"]["collaborationMode"]["settings"]["model"],
            "gpt"
        );
        assert!(d.effort.is_none());
    }

    #[test]
    fn skills_are_its_commands_and_a_slash_skill_runs_one() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let s = feed(
            &mut d,
            json!({"id": 3, "result": {"data": [{"cwd": "/w", "errors": [], "skills": [
                {"name": "review", "description": "Review a diff thoroughly", "interface": {"shortDescription": "Review a diff"}, "enabled": true, "path": "/s/review/SKILL.md", "scope": "user"},
                {"name": "off", "description": "x", "enabled": false, "path": "/s/off/SKILL.md", "scope": "user"}
            ]}]}}),
        );
        let DriverEvent::Commands(c) = &s.events[0] else {
            panic!("commands missing: {:?}", s.events)
        };
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].name, "review");
        assert_eq!(
            c[0].description, "Review a diff",
            "the short description wins"
        );
        let s = d
            .prompt("t1", &RuntimePromptReq::of("/review the last commit"))
            .unwrap();
        let turn: Value = serde_json::from_str(s.writes.last().unwrap()).unwrap();
        assert_eq!(
            turn["params"]["input"],
            json!([{"type": "skill", "name": "review", "path": "/s/review/SKILL.md"}, {"type": "text", "text": "the last commit"}])
        );
        // An unknown `/word` stays text.
        feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"threadId": "th1", "turn": {"id": "ct1", "status": "completed"}}}),
        );
        let s = d
            .prompt("t2", &RuntimePromptReq::of("/etc/hosts?"))
            .unwrap();
        let turn: Value = serde_json::from_str(s.writes.last().unwrap()).unwrap();
        assert_eq!(
            turn["params"]["input"],
            json!([{"type": "text", "text": "/etc/hosts?"}])
        );
    }

    /// Codex can say its skills changed while it still opens the thread, and
    /// answer the list first: the waiting prompt has no thread to go to yet.
    #[test]
    fn a_skill_list_before_the_thread_does_not_send_the_waiting_prompt() {
        for text in ["go", "/review it"] {
            let mut d = CodexDriver::default();
            d.start(&ctx(None, false));
            let start = parse(&feed(&mut d, json!({"id":1,"result":{}})).writes[1]);
            d.prompt("t", &RuntimePromptReq::of(text)).unwrap();
            let asked = feed(&mut d, json!({"method":"skills/changed","params":{}}));
            let list = parse(&asked.writes[0]);
            assert_eq!(list["method"], "skills/list");
            let listed = feed(&mut d, json!({"id":list["id"],"result":{"data":[]}}));
            assert!(listed.writes.is_empty(), "{:?}", listed.writes);
            assert_eq!(d.pending_dispatch(), Some("t"));

            let mut writes = feed(
                &mut d,
                json!({"id":start["id"],"result":{"thread":{"id":"th1"},"model":"gpt"}}),
            )
            .writes;
            let list = parse(&writes[0]);
            assert_eq!(list["method"], "skills/list");
            writes.extend(feed(&mut d, json!({"id":list["id"],"result":{"data":[]}})).writes);
            let turns: Vec<Value> = (writes.iter().map(|w| parse(w)))
                .filter(|w| w["method"] == "turn/start")
                .collect();
            assert_eq!(turns.len(), 1, "{text}: {writes:?}");
            assert_eq!(turns[0]["params"]["threadId"], "th1");
        }
    }

    #[test]
    fn thread_names_and_image_items_are_projected() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let s = feed(
            &mut d,
            json!({"method": "thread/name/updated", "params": {"threadId": "th1", "threadName": "Fix the login bug"}}),
        );
        assert_eq!(
            s.events,
            vec![DriverEvent::Title("Fix the login bug".into())]
        );
        d.prompt("t1", &RuntimePromptReq::of("draw")).unwrap();
        let s = feed(
            &mut d,
            json!({"method": "item/completed", "params": {"threadId": "th1", "turnId": "ct1", "item": {"type": "imageGeneration", "id": "ig1", "status": "completed", "revisedPrompt": "a cat", "savedPath": "/tmp/cat.png", "inputImages": []}}}),
        );
        let DriverEvent::TurnItem(i) = &s.events[0] else {
            panic!()
        };
        assert!(
            matches!(&i.kind, TurnItemKind::DynamicTool { image_files, tool_name, .. } if image_files == &vec!["/tmp/cat.png".to_string()] && tool_name == "image_generation")
        );
        let s = feed(
            &mut d,
            json!({"method": "item/completed", "params": {"threadId": "th1", "turnId": "ct1", "item": {"type": "imageView", "id": "iv1", "path": "/w/shot.png"}}}),
        );
        let DriverEvent::TurnItem(i) = &s.events[0] else {
            panic!()
        };
        assert!(
            matches!(&i.kind, TurnItemKind::DynamicTool { image_files, .. } if image_files == &vec!["/w/shot.png".to_string()])
        );
    }
    #[test]
    fn questions_preserve_rpc_id_and_validate_before_consuming() {
        use otto_core::agent_runtime::QuestionAnswer;
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let s = feed(
            &mut d,
            json!({"id":"native-7","method":"item/tool/requestUserInput","params":{"questions":[{"id":"q_raw","header":"Choice","question":"Choose?","options":[{"label":"A","description":"First"}]}]}}),
        );
        let DriverEvent::Question { id, questions, .. } = &s.events[0] else {
            panic!("question event missing")
        };
        assert_eq!(questions[0].id, "q_raw");
        assert!(d.respond(id, ApprovalDecision::Accept).is_err());
        assert!(d.respond_question(id, &[]).is_err());
        let answer = QuestionAnswer::Text {
            question_id: "q_raw".into(),
            text: "Custom".into(),
        };
        let response = d.respond_question(id, &[answer]).unwrap();
        assert_eq!(
            parse(&response.writes[0]),
            json!({"id":"native-7","result":{"answers":{"q_raw":{"answers":["Custom"]}}}})
        );
        assert!(d.respond_question(id, &[]).is_err());
    }

    /// T3 Code #34771: an MCP server that fails to start is a notice in the
    /// thread (once), whether Codex reports it before or during a turn.
    /// `mcpServer/elicitation/request` (it was answered -32601) is a question;
    /// the answer is the elicitation's `{action, content}`.
    #[test]
    fn an_mcp_elicitation_is_a_question_and_the_answer_is_its_content() {
        use otto_core::agent_runtime::{QuestionAnswer, QuestionDismissAction};
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let ask = |id: u64, mode: &str| json!({"id": id, "method": "mcpServer/elicitation/request", "params": {"threadId":"th1","serverName":"probe","message":"Which colour?","mode":mode,"requestedSchema":{"type":"object","properties":{"colour":{"type":"string"}},"required":["colour"]}}});
        let s = feed(&mut d, ask(70, "form"));
        let DriverEvent::Question { id, title, .. } = &s.events[0] else {
            panic!("question missing: {:?}", s.events)
        };
        assert_eq!(title.as_deref(), Some("probe: Which colour?"));
        let r = d
            .respond_question(
                id,
                &[QuestionAnswer::Text {
                    question_id: "colour".into(),
                    text: "teal".into(),
                }],
            )
            .unwrap();
        assert_eq!(
            parse(&r.writes[0]),
            json!({"id":70,"result":{"action":"accept","content":{"colour":"teal"}}})
        );
        // The openai/form spelling is the same form; a skip is its action.
        let s = feed(&mut d, ask(71, "openai/form"));
        let DriverEvent::Question { id, .. } = &s.events[0] else {
            panic!()
        };
        let r = d
            .dismiss_question(id, QuestionDismissAction::Cancel)
            .unwrap();
        assert_eq!(
            parse(&r.writes[0]),
            json!({"id":71,"result":{"action":"cancel"}})
        );
        // No fields to fill (how Codex asks MCP tool approval): an approval.
        let s = feed(
            &mut d,
            json!({"id":73,"method":"mcpServer/elicitation/request","params":{"threadId":"th1","serverName":"probe","message":"Allow probe_echo?","mode":"openai/form","requestedSchema":{"type":"object","properties":{}}}}),
        );
        let DriverEvent::Request {
            id, kind, prompt, ..
        } = &s.events[0]
        else {
            panic!("{:?}", s.events)
        };
        assert_eq!(*kind, RequestKind::McpElicitation);
        assert_eq!(prompt.as_deref(), Some("Allow probe_echo?"));
        let r = d.respond(id, ApprovalDecision::Accept).unwrap();
        assert_eq!(
            parse(&r.writes[0]),
            json!({"id":73,"result":{"action":"accept","content":{}}})
        );
        // URL mode: the shared one-choice question; choosing it accepts.
        let s = feed(
            &mut d,
            json!({"id":72,"method":"mcpServer/elicitation/request","params":{"threadId":"th1","serverName":"probe","message":"Sign in","mode":"url","url":"https://x","elicitationId":"e"}}),
        );
        let DriverEvent::Question { id, .. } = &s.events[0] else {
            panic!("{:?}", s.events)
        };
        let r = d
            .respond_question(
                id,
                &[QuestionAnswer::Single {
                    question_id: crate::questions::URL_QUESTION.into(),
                    value: "open".into(),
                }],
            )
            .unwrap();
        assert_eq!(
            parse(&r.writes[0]),
            json!({"id":72,"result":{"action":"accept"}})
        );
    }

    #[test]
    fn an_mcp_server_that_fails_to_start_shows_a_notice_once() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let status = |name: &str, status: &str, error: Value| json!({"method":"mcpServer/startupStatus/updated","params":{"threadId":"th1","name":name,"status":status,"error":error}});
        // Before the turn: held until one runs (the server list hears it at
        // once); a recovered server is dropped.
        let s = feed(
            &mut d,
            status("jira", "failed", json!("spawn jira-mcp: ENOENT")),
        );
        assert!(
            matches!(&s.events[..], [DriverEvent::McpServers { servers, spawn: false }]
            if servers[0].name == "jira"
                && servers[0].state == otto_core::agent_runtime::McpServerState::Failed
                && servers[0].reason.as_deref() == Some("spawn jira-mcp: ENOENT"))
        );
        feed(&mut d, status("slack", "failed", Value::Null));
        feed(&mut d, status("slack", "ready", Value::Null));
        // Another thread's report is not this one's.
        let mut other = status("db", "failed", Value::Null);
        other["params"]["threadId"] = json!("th9");
        feed(&mut d, other);
        let s = d.prompt("t1", &RuntimePromptReq::of("hi")).unwrap();
        let notices: Vec<&TurnItem> = s
            .events
            .iter()
            .filter_map(|e| match e {
                DriverEvent::TurnItem(i) => Some(i),
                _ => None,
            })
            .collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].id, "t1:mcp-startup-failed:jira");
        assert_eq!(
            notices[0].title.as_deref(),
            Some("MCP server jira failed to start")
        );
        assert!(
            matches!(&notices[0].kind, TurnItemKind::SystemNotice { message, .. } if message == "spawn jira-mcp: ENOENT")
        );
        // During a turn: shown at once, with a fallback text.
        let s = feed(&mut d, status("slack", "failed", json!("  ")));
        assert!(matches!(&s.events[1], DriverEvent::TurnItem(i)
            if matches!(&i.kind, TurnItemKind::SystemNotice { message, .. } if message == "MCP server slack failed to start.")));
        // Shown once: the next turn carries nothing.
        feed(
            &mut d,
            json!({"method":"turn/completed","params":{"turn":{"id":"c1","status":"completed"}}}),
        );
        let s = d.prompt("t2", &RuntimePromptReq::of("again")).unwrap();
        assert!(s.events.is_empty(), "{:?}", s.events);
    }

    #[test]
    fn completed_reasoning_without_summary_or_deltas_uses_content() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        let step = feed(
            &mut d,
            json!({"method":"item/completed","params":{"item":{
                "type":"reasoning","id":"r","summary":[],"content":["first","second"]
            }}}),
        );
        assert!(
            matches!(&step.events[..], [DriverEvent::TurnItem(i)] if matches!(&i.kind,TurnItemKind::Reasoning{text,streaming:false} if text=="first\n\nsecond"))
        );
    }

    #[test]
    fn rejected_start_does_not_interrupt_the_next_prompt() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t1", &RuntimePromptReq::of("first")).unwrap();
        assert!(d.interrupt().writes.is_empty());
        let id = d.turn_req.unwrap();
        feed(
            &mut d,
            json!({"id":id,"error":{"message":"start rejected"}}),
        );
        d.prompt("t2", &RuntimePromptReq::of("second")).unwrap();
        let id = d.turn_req.unwrap();
        let start = feed(&mut d, json!({"id":id,"result":{"turn":{"id":"b"}}}));
        assert!(start.writes.is_empty(), "{:?}", start.writes);
    }

    #[test]
    fn stale_turn_notifications_do_not_corrupt_an_active_turn() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t2", &RuntimePromptReq::of("second")).unwrap();
        feed(
            &mut d,
            json!({"method":"turn/started","params":{"turn":{"id":"b"}}}),
        );
        for method in [
            "item/agentMessage/delta",
            "item/commandExecution/outputDelta",
            "item/completed",
            "turn/plan/updated",
            "turn/started",
        ] {
            let step = d.on_line_streaming(
                &json!({"method":method,"params":{
                "threadId":"th1","turnId":"a","turn":{"id":"a"},"itemId":"m",
                "delta":"old","item":{"id":"m","type":"agentMessage","text":"old"}}})
                .to_string(),
            );
            assert!(step.events.is_empty(), "{method}: {:?}", step.events);
        }
        let stop = d.interrupt();
        assert_eq!(parse(&stop.writes[0])["params"]["turnId"], "b");
    }

    #[test]
    fn foreign_thread_error_does_not_become_the_active_failure() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        let err = |thread| json!({"method":"error","params":{"threadId":thread,"error":{"message":thread}}});
        feed(&mut d, err("th1"));
        feed(&mut d, err("foreign"));
        let end = feed(
            &mut d,
            json!({"method":"turn/completed","params":{"turn":{"status":"failed","id":"a"}}}),
        );
        assert!(
            matches!(&end.events[0], DriverEvent::Terminal{failure:Some(f),..} if f.message=="th1"),
            "{:?}",
            end.events
        );
    }

    #[test]
    fn resumed_completed_turn_cannot_reopen_or_settle_a_new_prompt() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t1", &RuntimePromptReq::of("first")).unwrap();
        let done =
            json!({"method":"turn/completed","params":{"turn":{"id":"a","status":"completed"}}});
        feed(&mut d, done.clone());
        let mut restored = CodexDriver::default();
        restored.restore_state(&d.snapshot_state()).unwrap();
        let late = feed(
            &mut restored,
            json!({"method":"item/agentMessage/delta","params":{"turnId":"a","itemId":"m","delta":"late"}}),
        );
        assert!(late.events.is_empty(), "{:?}", late.events);
        restored
            .prompt("t2", &RuntimePromptReq::of("second"))
            .unwrap();
        assert!(feed(&mut restored, done).events.is_empty());
        assert_eq!(restored.turn_id.as_deref(), Some("t2"));
    }

    #[test]
    fn autonomous_item_before_started_is_interruptible_by_native_turn() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        feed(
            &mut d,
            json!({"method":"item/agentMessage/delta","params":{"turnId":"b","itemId":"m","delta":"go"}}),
        );
        let stop = d.interrupt();
        assert_eq!(stop.writes.len(), 1);
        assert_eq!(parse(&stop.writes[0])["params"]["turnId"], "b");
    }

    #[test]
    fn autonomous_server_turn_emits_turn_started_and_settles_on_completed() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let started = feed(
            &mut d,
            json!({"method":"turn/started","params":{"turn":{"id":"bg-turn-1","status":"inProgress"}}}),
        );
        assert!(started
            .events
            .iter()
            .any(|e| matches!(e, DriverEvent::TurnStarted { turn_id } if turn_id == "bg-turn-1")));
        let delta = feed(
            &mut d,
            json!({"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"background reply"}}),
        );
        assert!(delta.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if i.id.starts_with("bg-turn-1:")
                    && matches!(&i.kind, TurnItemKind::AssistantMessage { text, streaming: true, .. } if text == "background reply")
        )));
        let done = feed(
            &mut d,
            json!({"method":"turn/completed","params":{"turn":{"id":"bg-turn-1","status":"completed"}}}),
        );
        assert!(done.events.iter().any(|e| matches!(
            e,
            DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                ..
            }
        )));
    }

    #[test]
    fn steer_sends_turn_steer_with_expected_turn_id_and_keeps_turn_open_on_rpc_error() {
        use otto_core::agent_runtime::PromptImage;
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        assert!(
            d.steer(&RuntimePromptReq::of("too early")).is_err(),
            "idle driver cannot steer"
        );
        let start = d.prompt("t1", &RuntimePromptReq::of("work")).unwrap();
        let start_rpc = parse(&start.writes[0]);
        assert!(
            d.steer(&RuntimePromptReq::of("before server turn id"))
                .is_err(),
            "must wait until expectedTurnId is known"
        );

        feed(
            &mut d,
            json!({"id": start_rpc["id"], "result": {"turn": {"id": "ct-1", "items": [], "status": "inProgress"}}}),
        );
        assert!(
            d.steer(&RuntimePromptReq::default()).is_err(),
            "empty steer is refused"
        );
        let steer_req = RuntimePromptReq {
            images: vec![PromptImage {
                mime: "image/png".into(),
                data_base64: "iVBORw0KGgo=".into(),
                name: None,
            }],
            ..RuntimePromptReq::of("focus on tests")
        };
        let s = d.steer(&steer_req).unwrap();
        let msg = parse(&s.writes[0]);
        assert_eq!(msg["method"], "turn/steer");
        assert!(msg.get("jsonrpc").is_none());
        assert_eq!(msg["params"]["threadId"], "th1");
        assert_eq!(msg["params"]["expectedTurnId"], "ct-1");
        assert_eq!(
            msg["params"]["input"],
            json!([
                {"type": "image", "url": "data:image/png;base64,iVBORw0KGgo="},
                {"type": "text", "text": "focus on tests"},
            ])
        );

        let pending = s.pending_steer_id.unwrap();
        // An RPC error on `turn/steer` surfaces `DriverEvent::Error` without
        // ending the active turn.
        let err_step = feed(
            &mut d,
            json!({"id": msg["id"], "error": {"code": -32600, "message": "turn busy"}}),
        );
        assert!(
            err_step
                .events
                .iter()
                .any(|e| matches!(e, DriverEvent::Error(f) if f.message.contains("turn busy"))),
            "{:?}",
            err_step.events
        );
        assert!(
            !err_step
                .events
                .iter()
                .any(|e| matches!(e, DriverEvent::Terminal { .. })),
            "active turn must remain running"
        );

        assert!(err_step.events.contains(&DriverEvent::Interjection {
            item_id: pending,
            status: TurnItemStatus::Failed,
        }));
        let done = feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"turn": {"id": "ct-1", "status": "completed"}}}),
        );
        assert!(done.events.iter().any(|e| matches!(
            e,
            DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                ..
            }
        )));
    }

    #[test]
    fn snapshot_and_restore_preserve_codex_turn_items_and_pending_rpc_state() {
        let mut d1 = CodexDriver::with_program("codex");
        d1.start(&ctx(None, false));
        feed(&mut d1, json!({"id": 1, "result": {}}));
        feed(
            &mut d1,
            json!({"id": 2, "result": {"thread": {"id": "th-live"}}}),
        );
        let p = d1.prompt("t1", &RuntimePromptReq::of("run")).unwrap();
        let req_id = parse(&p.writes[0])["id"].clone();
        feed(
            &mut d1,
            json!({"id": req_id, "result": {"turn": {"id": "ct-9"}}}),
        );
        feed(
            &mut d1,
            json!({"method": "item/agentMessage/delta", "params": {"itemId": "m1", "delta": "Part 1 "}}),
        );
        feed(
            &mut d1,
            json!({"id": 77, "method": "item/commandExecution/requestApproval", "params": {"itemId": "c1", "command": "cargo test"}}),
        );

        // An earlier build's snapshot: no `program`, none of the later fields.
        let mut snap = d1.snapshot_state();
        let o = snap.as_object_mut().unwrap();
        for k in [
            "program",
            "thread_model",
            "plan",
            "developer_instructions",
            "skills",
            "skills_req",
        ] {
            o.remove(k);
        }
        let mut d2 = CodexDriver::with_program("otto-fake-codex");
        d2.restore_state(&snap).unwrap();
        assert_eq!(d2.program, "otto-fake-codex");

        let approval = d2.respond("codex-77", ApprovalDecision::Accept).unwrap();
        assert_eq!(parse(&approval.writes[0])["id"], 77);
        let delta2 = feed(
            &mut d2,
            json!({"method": "item/agentMessage/delta", "params": {"itemId": "m1", "delta": "Part 2"}}),
        );
        assert!(delta2.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if matches!(&i.kind, TurnItemKind::AssistantMessage { text, streaming: true, .. } if text == "Part 1 Part 2")
        )));
        let fin = feed(
            &mut d2,
            json!({"method": "turn/completed", "params": {"turn": {"id": "ct-9", "status": "completed"}}}),
        );
        assert!(fin.events.iter().any(|e| matches!(
            e,
            DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                ..
            }
        )));
    }

    #[test]
    fn collab_spawn_agent_routes_child_thread_items_and_settles_independently_of_root() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let p = d
            .prompt("t1", &RuntimePromptReq::of("parallel review"))
            .unwrap();
        let req_id = parse(&p.writes[0])["id"].clone();
        feed(
            &mut d,
            json!({"id": req_id, "result": {"turn": {"id": "ct-root", "items": [], "status": "inProgress"}}}),
        );

        // 1. Spawn child subagent (`collabAgentToolCall` / `spawnAgent`).
        let sp_start = feed(
            &mut d,
            json!({
                "method": "item/started",
                "params": {
                    "threadId": "th1",
                    "turnId": "ct-root",
                    "item": {
                        "type": "collabAgentToolCall",
                        "id": "col-1",
                        "tool": "spawnAgent",
                        "role": "security-reviewer",
                        "prompt": "Audit auth middleware\nCheck JWT validation",
                        "status": "inProgress"
                    }
                }
            }),
        );
        assert!(sp_start.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if i.id == "t1:codex:col-1"
                    && i.status == TurnItemStatus::Running
                    && matches!(
                        &i.kind,
                        TurnItemKind::Subagent {
                            tool_name,
                            description: Some(desc),
                            subagent_type: Some(st),
                            background: true,
                            ..
                        } if tool_name == "spawn_agent"
                            && desc == "security-reviewer"
                            && st == "security-reviewer"
                    )
        )));

        let sp_done = feed(
            &mut d,
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "th1",
                    "turnId": "ct-root",
                    "item": {
                        "type": "collabAgentToolCall",
                        "id": "col-1",
                        "tool": "spawnAgent",
                        "role": "security-reviewer",
                        "prompt": "Audit auth middleware\nCheck JWT validation",
                        "receiverThreadIds": ["th-sub-1"],
                        "status": "completed"
                    }
                }
            }),
        );
        assert!(
            sp_done.events.iter().any(|e| matches!(
                e,
                DriverEvent::TurnItem(i)
                    if i.id == "t1:codex:col-1" && i.status == TurnItemStatus::Running
            )),
            "spawnAgent completion must keep Subagent Running until child settles"
        );
        assert!(sp_done.events.iter().any(|e| matches!(
            e,
            DriverEvent::BackgroundTasks(tasks)
                if tasks.iter().any(|t| t.id == "th-sub-1" && t.kind == "agent")
        )));

        // 2. Child thread notifications route under `parent_item_id == Some("t1:codex:col-1")`.
        feed(
            &mut d,
            json!({"method": "turn/started", "params": {"threadId": "th-sub-1", "turn": {"id": "ct-sub-1", "status": "inProgress"}}}),
        );
        let child_cmd = feed(
            &mut d,
            json!({
                "method": "item/started",
                "params": {
                    "threadId": "th-sub-1",
                    "turnId": "ct-sub-1",
                    "item": {
                        "type": "commandExecution",
                        "id": "sub-c1",
                        "command": "rg validate_jwt src/",
                        "status": "inProgress"
                    }
                }
            }),
        );
        assert!(child_cmd.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if i.id == "t1:codex:col-1:child:sub-c1"
                    && i.parent_item_id.as_deref() == Some("t1:codex:col-1")
        )));
        assert!(child_cmd.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if i.id == "t1:codex:col-1"
                    && matches!(
                        &i.kind,
                        TurnItemKind::Subagent {
                            tool_uses: 1,
                            last_tool: Some(lt),
                            ..
                        } if lt == "rg validate_jwt src/"
                    )
        )));

        let out_delta = feed(
            &mut d,
            json!({
                "method": "item/commandExecution/outputDelta",
                "params": {"threadId": "th-sub-1", "itemId": "sub-c1", "delta": "src/auth.rs:42\n"}
            }),
        );
        assert!(out_delta.events.iter().any(|e| matches!(
            e,
            DriverEvent::CommandOutput { item_id, chunk }
                if item_id == "t1:codex:col-1:child:sub-c1" && chunk == "src/auth.rs:42\n"
        )));

        let child_msg = feed(
            &mut d,
            json!({
                "method": "item/agentMessage/delta",
                "params": {"threadId": "th-sub-1", "itemId": "sub-m1", "delta": "JWT validation is strict."}
            }),
        );
        assert!(child_msg.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if i.parent_item_id.as_deref() == Some("t1:codex:col-1")
                    && matches!(&i.kind, TurnItemKind::AssistantMessage { text, .. } if text == "JWT validation is strict.")
        )));

        // Snapshot & restore while child is active!
        let snap = d.snapshot_state();
        let mut d = CodexDriver::with_program("codex");
        d.restore_state(&snap).unwrap();

        // 3. Child `turn/completed` settles ONLY the child subagent, NOT root turn `t1`!
        let child_done = feed(
            &mut d,
            json!({
                "method": "turn/completed",
                "params": {"threadId": "th-sub-1", "turn": {"id": "ct-sub-1", "status": "completed"}}
            }),
        );
        assert!(
            !child_done
                .events
                .iter()
                .any(|e| matches!(e, DriverEvent::Terminal { .. })),
            "child turn/completed must NOT terminate root turn"
        );
        assert!(child_done.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if i.id == "t1:codex:col-1"
                    && i.status == TurnItemStatus::Completed
                    && matches!(
                        &i.kind,
                        TurnItemKind::Subagent { output: Some(o), .. } if o == "JWT validation is strict."
                    )
        )));
        assert!(child_done.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if matches!(
                    &i.kind,
                    TurnItemKind::SystemNotice {
                        message,
                        task_settlement: Some(ts),
                    } if message == "Background agent finished: security-reviewer"
                        && ts.status == "completed"
                )
        )));
        assert!(child_done.events.iter().any(|e| matches!(
            e,
            DriverEvent::BackgroundTasks(tasks) if tasks.is_empty()
        )));
        // 4. Spawn a second child and close it via `closeAgent`.
        feed(
            &mut d,
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "th1",
                    "turnId": "ct-root",
                    "item": {
                        "type": "collabAgentToolCall",
                        "id": "col-2",
                        "tool": "spawn_agent",
                        "agent_role": "perf-helper",
                        "new_thread_id": "th-sub-2",
                        "status": "completed"
                    }
                }
            }),
        );
        let closed = feed(
            &mut d,
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "th1",
                    "turnId": "ct-root",
                    "item": {
                        "type": "collabAgentToolCall",
                        "id": "col-3",
                        "tool": "closeAgent",
                        "receiverThreadIds": ["th-sub-2"],
                        "status": "completed"
                    }
                }
            }),
        );
        assert!(closed.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if i.id == "t1:codex:col-2" && i.status == TurnItemStatus::Cancelled
        )));
        assert!(closed.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i)
                if matches!(
                    &i.kind,
                    TurnItemKind::SystemNotice {
                        message,
                        task_settlement: Some(ts),
                    } if message == "Background agent stopped: perf-helper"
                        && ts.status == "stopped"
                )
        )));
    }

    /// A prompted turn whose spawned agent's child thread `th-sub-1` runs
    /// turn `ct-sub-1`.
    fn with_running_child(d: &mut CodexDriver) {
        ready(d, false);
        let p = d.prompt("t1", &RuntimePromptReq::of("fan out")).unwrap();
        let req_id = parse(&p.writes[0])["id"].clone();
        feed(
            d,
            json!({"id": req_id, "result": {"turn": {"id": "ct-root", "status": "inProgress"}}}),
        );
        feed(
            d,
            json!({"method": "item/completed", "params": {"threadId": "th1", "turnId": "ct-root", "item": {
                "type": "collabAgentToolCall", "id": "col-1", "tool": "spawnAgent",
                "prompt": "Audit auth", "receiverThreadIds": ["th-sub-1"], "status": "completed"}}}),
        );
        feed(
            d,
            json!({"method": "turn/started", "params": {"threadId": "th-sub-1", "turn": {"id": "ct-sub-1", "status": "inProgress"}}}),
        );
    }

    #[test]
    fn replayed_child_turn_cannot_revive_a_worker_or_retarget_stop() {
        let mut d = CodexDriver::default();
        with_running_child(&mut d);
        feed(
            &mut d,
            json!({"method":"turn/completed","params":{"threadId":"th-sub-1","turn":{"id":"ct-sub-1","status":"completed"}}}),
        );
        let mut restored = CodexDriver::default();
        restored.restore_state(&d.snapshot_state()).unwrap();
        let start =
            |id| json!({"method":"turn/started","params":{"threadId":"th-sub-1","turn":{"id":id}}});
        assert!(feed(&mut restored, start("ct-sub-1")).events.is_empty());
        assert!(restored.bg_tasks.is_empty());
        feed(&mut restored, start("ct-sub-2"));
        assert_eq!(restored.bg_tasks.len(), 1);
        feed(&mut restored, start("ct-sub-1"));
        let TaskStop::Native(stop) = restored.stop_task("th-sub-1") else {
            panic!()
        };
        assert_eq!(parse(&stop.writes[0])["params"]["turnId"], "ct-sub-2");
        let old = feed(
            &mut restored,
            json!({"method":"item/agentMessage/delta","params":{"threadId":"th-sub-1","turnId":"ct-sub-1","itemId":"m","delta":"old"}}),
        );
        assert!(old.events.is_empty());
    }

    #[test]
    fn late_child_delta_cannot_replace_final_output_before_settlement() {
        let mut d = CodexDriver::default();
        with_running_child(&mut d);
        feed(
            &mut d,
            json!({"method":"item/completed","params":{"threadId":"th-sub-1","turnId":"ct-sub-1",
            "item":{"type":"agentMessage","id":"m","text":"complete answer"}}}),
        );
        let mut restored = CodexDriver::default();
        restored.restore_state(&d.snapshot_state()).unwrap();
        let delta = |id| {
            json!({"method":"item/agentMessage/delta","params":{
            "threadId":"th-sub-1","turnId":id,"itemId":"m","delta":"fragment"}})
        };
        let stale = feed(&mut restored, delta("ct-sub-1"));
        feed(
            &mut restored,
            json!({"method":"turn/completed","params":{"threadId":"th-sub-1","turn":{"id":"ct-sub-1","status":"completed"}}}),
        );
        assert_eq!(
            restored.subagents["col-1"].output.as_deref(),
            Some("complete answer")
        );
        assert!(stale.events.is_empty());
        feed(
            &mut restored,
            json!({"method":"turn/started","params":{"threadId":"th-sub-1","turn":{"id":"new"}}}),
        );
        assert!(!feed(&mut restored, delta("new")).events.is_empty());
    }

    #[test]
    fn child_output_before_started_keeps_stop_available() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        feed(
            &mut d,
            json!({"method":"item/completed","params":{"item":{
                "type":"collabAgentToolCall","tool":"spawnAgent","id":"col-1","receiverThreadIds":["th-sub-1"],"status":"completed"
            }}}),
        );
        feed(
            &mut d,
            json!({"method":"item/agentMessage/delta","params":{"threadId":"th-sub-1","turnId":"a","itemId":"m","delta":"hello"}}),
        );
        let TaskStop::Native(stop) = d.stop_task("th-sub-1") else {
            panic!("child turn is known")
        };
        assert_eq!(parse(&stop.writes[0])["params"]["turnId"], "a");
        feed(
            &mut d,
            json!({"method":"turn/completed","params":{"threadId":"th1","turn":{"id":"root","status":"interrupted"}}}),
        );
        assert_eq!(d.bg_tasks.len(), 1);
    }

    #[test]
    fn wait_settles_child_stream_buffers_before_follow_up() {
        let mut d = CodexDriver::default();
        with_running_child(&mut d);
        let delta = |id, text| json!({"method":"item/agentMessage/delta","params":{"threadId":"th-sub-1","turnId":id,"itemId":"m","delta":text}});
        feed(&mut d, delta("ct-sub-1", "old"));
        feed(
            &mut d,
            json!({"method":"item/completed","params":{"item":{
                "type":"collabAgentToolCall","tool":"wait","id":"wait","agentsStates":{"th-sub-1":{"status":"completed"}}
            }}}),
        );
        assert!(d.bg_tasks.is_empty());
        feed(
            &mut d,
            json!({"method":"turn/started","params":{"threadId":"th-sub-1","turn":{"id":"new"}}}),
        );
        let s = feed(&mut d, delta("new", "second"));
        assert!(
            matches!(&s.events[..], [DriverEvent::TurnItem(i)] if matches!(&i.kind, TurnItemKind::AssistantMessage{text,..} if text=="second")),
            "{:?}",
            s.events
        );
    }

    #[test]
    fn retry_after_rejected_plan_exit_still_restores_default_mode() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt(
            "t",
            &RuntimePromptReq {
                plan: true,
                ..RuntimePromptReq::of("plan")
            },
        )
        .unwrap();
        feed(
            &mut d,
            json!({"method":"turn/completed","params":{"turn":{"id":"a","status":"completed"}}}),
        );
        let normal = RuntimePromptReq::of("execute");
        d.prompt("u", &normal).unwrap();
        let id = d.turn_req.unwrap();
        let mut restored = CodexDriver::default();
        restored.restore_state(&d.snapshot_state()).unwrap();
        feed(
            &mut restored,
            json!({"id":id,"error":{"message":"rejected"}}),
        );
        let retry = restored.prompt("v", &normal).unwrap();
        assert_eq!(
            parse(&retry.writes[0])["params"]["collaborationMode"]["mode"],
            "default"
        );
    }

    #[test]
    fn failed_command_keeps_streamed_diagnostics_on_empty_completion() {
        let mut d = CodexDriver::default();
        ready(&mut d, false);
        d.prompt("t", &RuntimePromptReq::of("go")).unwrap();
        feed(
            &mut d,
            json!({"method":"item/commandExecution/outputDelta","params":{"itemId":"c","delta":"error: missing file"}}),
        );
        let end = json!({"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c","command":"cat missing","status":"failed","aggregatedOutput":"","exitCode":1}}});
        let s = feed(&mut d, end.clone());
        assert!(
            matches!(&s.events[..], [DriverEvent::TurnItem(i)] if i.error.is_some() && matches!(&i.kind, TurnItemKind::CommandExecution{output:Some(text),..} if text=="error: missing file")),
            "{:?}",
            s.events
        );
        assert!(feed(&mut d, end).events.is_empty());
    }

    #[test]
    fn activity_only_worker_survives_duplicate_start_and_later_rpc_result() {
        let mut d = CodexDriver::default();
        with_running_child(&mut d);
        let activity = json!({"type":"subAgentActivity","kind":"started","agentThreadId":"th-sub-2",
            "agentPath":"/root/test","id":"started","model":"test-model"});
        for method in ["item/started", "item/completed"] {
            feed(
                &mut d,
                json!({"method":method,"params":{"threadId":"th1","item":activity}}),
            );
        }
        feed(
            &mut d,
            json!({"method":"item/completed","params":{"threadId":"th1","item":{
                "type":"collabAgentToolCall","id":"col-2","tool":"spawnAgent","receiverThreadIds":["th-sub-2"],
                "status":"completed","prompt":"Check results"
            }}}),
        );
        assert_eq!(d.bg_tasks.len(), 2);
        assert_eq!(d.subagents.len(), 2);
        let card = &d.subagents["activity:th-sub-2"];
        assert_eq!(card.description.as_deref(), Some("/root/test"));
        assert_eq!(card.prompt.as_deref(), Some("Check results"));
        assert_eq!(card.subagent_type.as_deref(), Some("test-model"));
    }

    #[test]
    fn collab_management_calls_never_spawn_or_finish_from_progress_text() {
        let mut d = CodexDriver::default();
        with_running_child(&mut d);
        for tool in [
            "listAgents",
            "sendMessage",
            "followupTask",
            "interruptAgent",
            "wait",
            "futureTool",
        ] {
            let step = feed(
                &mut d,
                json!({"method":"item/completed", "params":{
                    "threadId":"th1", "item":{"type":"collabAgentToolCall","id":tool,"tool":tool,
                        "receiverThreadIds":["th-sub-1"], "status":"completed",
                        "agentsStates":{"th-sub-1":{"status":"running","message":"Still indexing"}}}
                }}),
            );
            assert_eq!(d.subagents.len(), 1, "{tool} is not a spawn");
            assert_eq!(d.bg_tasks.len(), 1);
            assert!(
                step.events.is_empty(),
                "{tool} must leave the running child alone"
            );
        }
        feed(
            &mut d,
            json!({"method":"item/completed", "params":{"threadId":"th1","item":{
                "type":"collabAgentToolCall","id":"list","tool":"listAgents","status":"completed",
                "agentsStates":{"th-sub-1":{"status":"completed","message":"Reviewed"}}
            }}}),
        );
        assert!(d.bg_tasks.is_empty());
        assert_eq!(d.subagents["col-1"].output.as_deref(), Some("Reviewed"));
    }

    #[test]
    fn collab_interrupted_spawn_and_delayed_activity_do_not_leave_phantom_work() {
        let mut d = CodexDriver::default();
        with_running_child(&mut d);
        for (method, status) in [
            ("item/started", "inProgress"),
            ("item/completed", "interrupted"),
        ] {
            feed(
                &mut d,
                json!({"method":method,"params":{"threadId":"th1","item":{
                    "type":"collabAgentToolCall","tool":"spawnAgent","id":"cancelled","status":status
                }}}),
            );
        }
        assert_eq!(d.subagents["cancelled"].status, TurnItemStatus::Cancelled);
        assert_eq!(d.bg_tasks.len(), 1);
        feed(
            &mut d,
            json!({"method":"turn/completed", "params":{"threadId":"th1","turn":{"id":"ct-root","status":"completed"}}}),
        );
        let step = feed(
            &mut d,
            json!({"method":"item/completed","params":{"threadId":"th1","item":{
                "type":"subAgentActivity","kind":"completed","agentThreadId":"th-sub-1","agentPath":"/root/review","id":"activity"
            }}}),
        );
        assert!(d.bg_tasks.is_empty());
        assert!(
            d.turn_id.is_none(),
            "a child finishing must not start a parent turn"
        );
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, DriverEvent::BackgroundTasks(v) if v.is_empty())));
    }

    #[test]
    fn native_goal_resume_respects_live_updates_clear_and_thread_identity() {
        let mut d = CodexDriver::default();
        d.start(&ctx(Some("old"), false));
        let init = feed(&mut d, json!({"id":1,"result":{}}));
        let resume = parse(&init.writes[1]);
        let ready = feed(
            &mut d,
            json!({"id":resume["id"],"result":{"thread":{"id":"old"}}}),
        );
        let get = ready
            .writes
            .iter()
            .map(|w| parse(w))
            .find(|v| v["method"] == "thread/goal/get")
            .unwrap();
        assert_eq!(get["params"]["threadId"], "old");
        let goal = json!({"threadId":"old","objective":"Ship the report","status":"blocked",
            "tokensUsed":3200,"tokenBudget":null,"timeUsedSeconds":50});
        let update = feed(
            &mut d,
            json!({"method":"thread/goal/updated","params":{"threadId":"old","goal":goal}}),
        );
        assert!(
            matches!(&update.events[..], [DriverEvent::Goal(Some(g))] if g.status=="blocked" && g.tokens_used == Some(3200))
        );
        assert!(feed(&mut d, json!({"id":get["id"],"result":{"goal":null}}))
            .events
            .is_empty());
        assert!(feed(
            &mut d,
            json!({"method":"thread/goal/cleared","params":{"threadId":"foreign"}})
        )
        .events
        .is_empty());
        let clear = feed(
            &mut d,
            json!({"method":"thread/goal/cleared","params":{"threadId":"old"}}),
        );
        assert_eq!(clear.events, vec![DriverEvent::Goal(None)]);
    }

    #[test]
    fn stop_task_interrupts_the_spawned_agents_own_turn_and_relays_the_answer() {
        let mut d = CodexDriver::with_program("codex");
        with_running_child(&mut d);
        assert!(matches!(d.stop_task("unknown"), TaskStop::Unsupported));
        let TaskStop::Native(step) = d.stop_task("th-sub-1") else {
            panic!("a running child stops natively");
        };
        let req = parse(&step.writes[0]);
        assert_eq!(req["method"], "turn/interrupt");
        assert_eq!(
            req["params"],
            json!({"threadId": "th-sub-1", "turnId": "ct-sub-1"})
        );
        let s = feed(&mut d, json!({"id": req["id"], "result": {}}));
        assert_eq!(
            s.events,
            vec![DriverEvent::TaskStopAnswered {
                task_id: "th-sub-1".into(),
                error: None
            }]
        );
        // The child's own end settles the card and empties the list.
        let s = feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"threadId": "th-sub-1", "turn": {"id": "ct-sub-1", "status": "interrupted"}}}),
        );
        assert!(s.events.iter().any(|e| matches!(
            e,
            DriverEvent::BackgroundTasks(l) if l.is_empty()
        )));
    }

    /// The parent's Stop interrupts each running child thread too, and a
    /// child that still runs is not called stopped until it says so.
    #[test]
    fn a_parent_interrupt_interrupts_children_and_keeps_them_listed_until_they_end() {
        let mut d = CodexDriver::with_program("codex");
        with_running_child(&mut d);
        let step = d.interrupt();
        let sent: Vec<Value> = step.writes.iter().map(|w| parse(w)).collect();
        assert!(sent.iter().any(|m| m["method"] == "turn/interrupt"
            && m["params"] == json!({"threadId": "th1", "turnId": "ct-root"})));
        assert!(sent.iter().any(|m| m["method"] == "turn/interrupt"
            && m["params"] == json!({"threadId": "th-sub-1", "turnId": "ct-sub-1"})));
        let s = feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"threadId": "th1", "turn": {"id": "ct-root", "status": "interrupted"}}}),
        );
        assert!(!s.events.iter().any(|e| matches!(
            e,
            DriverEvent::BackgroundTasks(l) if l.is_empty()
        )));
        assert!(!s.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i) if matches!(&i.kind, TurnItemKind::SystemNotice { .. })
        )));
        assert_eq!(d.bg_tasks.len(), 1, "the child still runs");
    }

    #[test]
    fn codex_effort_reaches_turn_start_and_plan_settings() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        d.model = Some("launch-model".into());
        for (i, (model, effort)) in [
            (Some("astra"), Some("persistent")),
            (Some("sol"), Some("max")),
            (Some("astra"), Some("ultra")),
            (None, Some("ultra")),
            (Some("sol"), None),
        ]
        .into_iter()
        .enumerate()
        {
            let req = RuntimePromptReq {
                model: model.map(String::from),
                effort: effort.map(String::from),
                plan: true,
                ..RuntimePromptReq::of("work")
            };
            let sent = d.prompt(&format!("t{i}"), &req).unwrap();
            let call = parse(&sent.writes[0]);
            let params = &call["params"];
            assert_eq!(call["method"], "turn/start");
            assert_eq!(params.get("model").and_then(Value::as_str), model);
            assert_eq!(params.get("effort").and_then(Value::as_str), effort);
            let settings = &params["collaborationMode"]["settings"];
            assert_eq!(settings["model"], model.unwrap_or("astra"));
            assert_eq!(
                settings.get("reasoning_effort").and_then(Value::as_str),
                effort
            );
            let turn = format!("ct{i}");
            feed(
                &mut d,
                json!({"id": call["id"], "result": {"turn":{"id":turn,"status":"inProgress"}}}),
            );
            feed(
                &mut d,
                json!({"method":"turn/completed","params":{"turn":{"id":turn,"status":"completed"}}}),
            );
        }
    }

    #[test]
    fn a_steer_at_another_effort_waits_and_an_unknown_effort_is_dropped_with_a_notice() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let mut req = RuntimePromptReq::of("go");
        req.effort = Some("high".into());
        let p = d.prompt("t1", &req).unwrap();
        let start = parse(&p.writes[0]);
        assert_eq!(start["params"]["effort"], "high");
        feed(
            &mut d,
            json!({"id": start["id"], "result": {"turn": {"id": "ct1", "status": "inProgress"}}}),
        );
        let mut same = RuntimePromptReq::of("and this");
        same.effort = Some("high".into());
        assert!(d.steer(&same).is_ok());
        let mut other = RuntimePromptReq::of("think harder");
        other.effort = Some("xhigh".into());
        assert!(d.steer(&other).is_err(), "queued for the next turn");
        feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"turn": {"id": "ct1", "status": "completed"}}}),
        );
        let mut unknown = RuntimePromptReq::of("go");
        unknown.effort = Some("turbo".into());
        let p = d.prompt("t2", &unknown).expect("dropped, not refused");
        assert!(p.events.iter().any(|e| matches!(
            e,
            DriverEvent::TurnItem(i) if matches!(
                &i.kind,
                TurnItemKind::SystemNotice { message, .. } if message.contains("turbo")
            )
        )));
        let start = parse(p.writes.last().unwrap());
        assert_eq!(start["method"], "turn/start");
        assert!(start["params"].get("effort").is_none());
    }

    #[test]
    fn foreign_thread_and_mismatched_turn_completed_do_not_stop_parent_turn() {
        let mut d = CodexDriver::with_program("codex");
        ready(&mut d, false);
        let p = d.prompt("t1", &RuntimePromptReq::of("work")).unwrap();
        let start = parse(&p.writes[0]);
        feed(
            &mut d,
            json!({"id": start["id"], "result": {"turn": {"id": "ct-parent", "status": "inProgress"}}}),
        );
        feed(
            &mut d,
            json!({"method": "turn/started", "params": {"threadId": "th1", "turn": {"id": "ct-parent"}}}),
        );
        // Untracked foreign thread interrupted: must never end the parent turn.
        let s = feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"threadId": "th-untracked", "turn": {"id": "ct-other", "status": "interrupted"}}}),
        );
        assert!(
            !s.events
                .iter()
                .any(|e| matches!(e, DriverEvent::Terminal { .. })),
            "foreign threadId turn/completed must not end parent turn: {:?}",
            s.events
        );
        assert_eq!(d.turn_id.as_deref(), Some("t1"));
        // Same threadId but stale/mismatched turn id: must also be ignored.
        let s = feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"threadId": "th1", "turn": {"id": "ct-stale", "status": "interrupted"}}}),
        );
        assert!(
            !s.events
                .iter()
                .any(|e| matches!(e, DriverEvent::Terminal { .. })),
            "mismatched turn id must not end active turn: {:?}",
            s.events
        );
        assert_eq!(d.turn_id.as_deref(), Some("t1"));
        // Matching parent thread + turn id settles normally.
        let s = feed(
            &mut d,
            json!({"method": "turn/completed", "params": {"threadId": "th1", "turn": {"id": "ct-parent", "status": "completed"}}}),
        );
        assert!(s.events.iter().any(|e| matches!(
            e,
            DriverEvent::Terminal {
                status: TurnTerminalStatus::Completed,
                ..
            }
        )));
    }
}
