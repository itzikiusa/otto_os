//! Test double: a tiny ACP v1 agent over stdio (JSON-RPC 2.0, one message per
//! line), written against the ACP spec's wire shapes. Behaviour is chosen by
//! the prompt text:
//!
//! * `crash`      — exit 3 at once (mid-turn), after a line on stderr.
//! * `garbage`    — print a non-JSON line, then answer like echo.
//! * `ask`        — a `tool_call`, then `session/request_permission`; waits.
//! * `ask-quoted` — same, but a bridge stringifies the prompt response ID
//!   and forwards that terminal response twice.
//! * `ask2`       — two `tool_call`s and both permission requests at once;
//!   each answer settles its tool (allowed → `completed`, else `failed` with
//!   content), the turn ends when both are answered.
//! * `mode`       — `mode: <current mode id>`.
//! * `model`      — `model: <the session/set_model id, or none>`; the
//!   response carries a draft `usage` (5 in + 2 cached, 3 out).
//! * `system`     — `system: <the _meta.antigravity.systemPrompt.append of
//!   session/new|load, or none>`.
//! * `hang`       — one chunk, then waits for `session/cancel` → `cancelled`.
//! * `hang-hard`  — like `hang` but ignores `session/cancel`.
//! * `plan`       — a `plan` update, then `end_turn`.
//! * `fs`         — calls `fs/read_text_file` on the client and reports the error.
//! * `fs-autonomous` — a later autonomous turn ends silently after a file read.
//! * `term-wait` — a silent client terminal without a separate tool call row.
//! * `agent-mode <id>` — the agent switches its own mode
//!   (`current_mode_update`), then `end_turn`.
//! * `fs-read <path>` / `fs-write <path>` — `fs/read_text_file` /
//!   `fs/write_text_file` (content `written\n`) on the client, then
//!   `read: <content>` / `wrote` (or `refused <code>`).
//! * `term-keep <command>` — `terminal/create` only (left running), then
//!   `started <terminalId>`.
//! * `term <command>` — an `execute` tool call run on a client terminal:
//!   `terminal/create`, the terminal embedded in the call's content,
//!   `wait_for_exit`, `output`, `release`, then `term: <output>`.
//! * `tool`       — two `read` tool calls that complete on their own (no
//!   permission request; the work fold collapses), then `done`.
//! * `notice`     — a `notice` and a finished `compaction_update`, then `noted`.
//! * `image`      — an image (1×1 PNG) as the answer.
//! * `ask-never`  — a permission request offering `reject_always`; answers
//!   `answer: <optionId>`.
//! * `elicit-url <url>` — a url-mode `elicitation/create`; answers
//!   `url: <action>`.
//! * `edit <path>` — an `edit` tool call on `<path>` (relative to the cwd)
//!   that completes with a `diff` content block (`old` → `new` text), as
//!   real ACP agents report a file change, then `edited`.
//! * `big:<n>`    — `n` one-byte message chunks.
//! * `usage`      — a `usage_update` (context 1200 of 1048576, $0.25 so far)
//!   and a `session_info_update` naming the session, then `end_turn`.
//! * anything else — a thought chunk + `echo: <text>` in two chunks.
//!
//! With `--refuse-session` every `session/new` fails with `-32000` (signed
//! out, no auth method to offer). `--approval-mode <m>` sets the starting
//! mode; `session/new|load` advertise the modes `default`, `autoEdit`,
//! `accept-edits` and `plan` (not `yolo`), which `session/set_mode` switches
//! between, a `thought_level` config option (low … xhigh), and list two
//! slash commands (`available_commands_update`).
//! `initialize` advertises `promptCapabilities.embeddedContext` (no images).
//!
//! A prompt with `OTTO_FAKE:` lines acts out that script instead
//! (src/fake_script.rs): `ask` is a form `elicitation/create`, `approve` a
//! `session/request_permission`, `child` / `finish-child` Otto's
//! `otto_thread_*` tools through the `otto` server of `session/new`'s
//! `mcpServers` (no `background`: ACP has no turn of the agent's own).
//!
//! `session/load` replays one history chunk before answering (clients must
//! not show it). stdin EOF ends the process (exit 0), like the real CLIs.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{fake_io, fake_script};

use crate::fake_script::{FailClass, Turn, Wire};

/// stdin's lines off a reader thread, so a script's `sleep` can still see a
/// `session/cancel`.
struct Input(mpsc::Receiver<String>);

impl Input {
    fn spawn() -> Self {
        let (tx, rx) = mpsc::channel();
        let lines = fake_io::stdin_lines();
        fake_io::spawn(move || {
            for line in lines {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self(rx)
    }
}

impl Iterator for Input {
    type Item = std::io::Result<String>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.recv().ok().map(Ok)
    }
}

/// One stdio MCP server from `session/new` (`mcpServers`).
struct McpServer {
    name: String,
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
}

fn mcp_servers(params: &Value) -> Vec<McpServer> {
    params["mcpServers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| McpServer {
            name: s["name"].as_str().unwrap_or_default().into(),
            command: s["command"].as_str().unwrap_or_default().into(),
            args: s["args"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a.as_str().map(str::to_string))
                .collect(),
            env: s["env"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| {
                    let s = |k: &str| e[k].as_str().unwrap_or_default().to_string();
                    (s("name"), s("value"))
                })
                .collect(),
        })
        .collect()
}

struct AcpWire<'a> {
    lines: &'a mut Input,
    id: &'a Value,
    sid: &'a str,
    servers: &'a [McpServer],
    usage: Option<(u64, u64)>,
    asks: u32,
}

impl AcpWire<'_> {
    fn finish(&self, stop: &str) {
        let mut result = json!({"stopReason": stop});
        if let Some((i, o)) = self.usage {
            result["usage"] = json!({"inputTokens": i, "outputTokens": o});
        }
        reply(self.id, result);
    }

    /// The answer to our request `rid` (`Ok`), `Err(true)` on `session/cancel`,
    /// `Err(false)` when `until` came first.
    fn wait_for(&mut self, rid: Option<&str>, until: Option<Instant>) -> Result<Value, bool> {
        loop {
            let line = match until {
                Some(at) => match self
                    .lines
                    .0
                    .recv_timeout(at.saturating_duration_since(Instant::now()))
                {
                    Ok(l) => l,
                    Err(mpsc::RecvTimeoutError::Timeout) => return Err(false),
                    Err(mpsc::RecvTimeoutError::Disconnected) => fake_io::exit(0),
                },
                None => self.lines.0.recv().unwrap_or_else(|_| fake_io::exit(0)),
            };
            let Ok(m) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if method(&m) == "session/cancel" {
                self.finish("cancelled");
                return Err(true);
            }
            if rid.is_some() && m.get("method").is_none() && m["id"].as_str() == rid {
                return Ok(m);
            }
        }
    }
}

impl Wire for AcpWire<'_> {
    fn say(&mut self, text: &str) {
        chunk(self.sid, "agent_message_chunk", text);
    }

    fn wait(&mut self, d: Duration) -> bool {
        self.wait_for(None, Some(Instant::now() + d)) == Err(false)
    }

    fn ask(&mut self, question: &str) -> Option<String> {
        self.asks += 1;
        let rid = format!("elicit-f{}", self.asks);
        out(
            json!({"jsonrpc":"2.0","id":rid,"method":"elicitation/create","params":{"sessionId":self.sid,
            "mode":"form","message":question,"requestedSchema":{"type":"object",
            "properties":{"answer":{"type":"string","title":question}},"required":["answer"]}}}),
        );
        let m = self.wait_for(Some(&rid), None).ok()?;
        Some(match m["result"]["action"].as_str() {
            Some("accept") => m["result"]["content"]["answer"]
                .as_str()
                .unwrap_or_default()
                .into(),
            other => other.unwrap_or("declined").into(),
        })
    }

    fn approve(&mut self, tool: &str) -> Option<bool> {
        self.asks += 1;
        let rid = format!("perm-f{}", self.asks);
        update(
            self.sid,
            json!({"sessionUpdate":"tool_call","toolCallId":rid,"title":tool,"kind":"execute","status":"pending"}),
        );
        out(
            json!({"jsonrpc":"2.0","id":rid,"method":"session/request_permission","params":{
            "sessionId":self.sid,"toolCall":{"toolCallId":rid,"kind":"execute","title":tool},
            "options":[{"optionId":"a1","name":"Allow","kind":"allow_once"},
                {"optionId":"r1","name":"Deny","kind":"reject_once"}]}}),
        );
        let m = self.wait_for(Some(&rid), None).ok()?;
        let outcome = &m["result"]["outcome"];
        let allowed = match (outcome["outcome"].as_str(), outcome["optionId"].as_str()) {
            (Some("selected"), Some("a1")) => true,
            (Some("selected"), _) => false,
            _ => {
                self.finish("cancelled");
                return None;
            }
        };
        let status = if allowed { "completed" } else { "failed" };
        update(
            self.sid,
            json!({"sessionUpdate":"tool_call_update","toolCallId":rid,"status":status}),
        );
        Some(allowed)
    }

    fn usage(&mut self, input: u64, output: u64) {
        let (i, o) = self.usage.unwrap_or_default();
        self.usage = Some((i + input, o + output));
    }

    fn fail(&mut self, class: FailClass, message: &str) {
        // `-32000` is ACP's auth_required; the rest read by their text.
        let code = if class == FailClass::Auth {
            -32000
        } else {
            -32603
        };
        out(json!({"jsonrpc":"2.0","id":self.id,"error":{"code":code,"message":message}}));
    }

    fn background(&mut self, _after: Duration, _rest: Turn) {
        unreachable!("ACP has no background turn")
    }

    fn mcp(&mut self, tool: &str, args: Value) -> Result<Value, String> {
        let s = self
            .servers
            .iter()
            .find(|s| s.name == "otto")
            .ok_or("no otto MCP server")?;
        self.asks += 1;
        let call = format!("mcp-f{}", self.asks);
        update(
            self.sid,
            json!({"sessionUpdate":"tool_call","toolCallId":call,"title":format!("otto: {tool}"),"kind":"other","status":"in_progress","rawInput":args}),
        );
        let res = fake_script::mcp_call(&s.command, &s.args, &s.env, tool, args);
        let status = if res.is_ok() { "completed" } else { "failed" };
        update(
            self.sid,
            json!({"sessionUpdate":"tool_call_update","toolCallId":call,"status":status}),
        );
        res
    }

    fn done(&mut self) {
        self.finish("end_turn");
    }
}

fn out(v: Value) {
    fake_io::out(&v.to_string());
}

fn next(lines: &mut impl Iterator<Item = std::io::Result<String>>) -> Option<Value> {
    loop {
        let line = lines.next()?.ok()?;
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            return Some(v);
        }
    }
}

fn method(v: &Value) -> &str {
    v.get("method").and_then(Value::as_str).unwrap_or_default()
}

fn update(sid: &str, update: Value) {
    out(
        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":sid,"update":update}}),
    );
}

fn chunk(sid: &str, kind: &str, text: &str) {
    update(
        sid,
        json!({"sessionUpdate":kind,"content":{"type":"text","text":text}}),
    );
}

/// The agent's slash commands (`available_commands_update`).
fn commands(sid: &str) {
    update(
        sid,
        json!({"sessionUpdate":"available_commands_update","availableCommands":[
            {"name":"compact","description":"Summarize the conversation"},
            {"name":"review","description":"Review changes","input":{"hint":"what to focus on"}}]}),
    );
}

/// A request to the client; waits for its answer (other lines are dropped).
fn call(
    lines: &mut impl Iterator<Item = std::io::Result<String>>,
    id: &str,
    method: &str,
    params: Value,
) -> Option<Value> {
    out(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
    loop {
        let m = next(lines)?;
        if m.get("id") == Some(&json!(id)) && m.get("method").is_none() {
            return Some(m);
        }
    }
}

fn reply(id: &Value, result: Value) {
    out(json!({"jsonrpc":"2.0","id":id,"result":result}));
}

fn finish_ask(id: &Value, quoted: bool) {
    if quoted {
        let quoted = json!(id.to_string());
        for _ in 0..2 {
            reply(&quoted, json!({"stopReason":"end_turn"}));
        }
    } else {
        reply(id, json!({"stopReason":"end_turn"}));
    }
}

fn prompt_text(params: &Value) -> String {
    let text = params["prompt"]
        .as_array()
        .and_then(|b| b.iter().find_map(|b| b["text"].as_str()))
        .unwrap_or_default()
        .to_string();
    // Otto's delegation rules ride a thread's first prompt (runtime::delegation).
    let text = match text.split_once("</otto_instructions>\n\n") {
        Some((_, t)) => t.to_string(),
        None => text,
    };
    // A subagent's task header (runtime::delegation): act on the task.
    match text.split_once("]\n\n") {
        Some((h, t)) if h.starts_with("[Subagent task from thread ") => t.to_string(),
        _ => text,
    }
}

/// Report a fixture marker only. Never echo a background block into the
/// provider's response or Otto's saved transcript.
fn inspect_workspace(sid: &str, text: &str, params: &Value) {
    let included = params["prompt"].as_array().is_some_and(|blocks| {
        blocks.iter().skip(1).any(|v| {
            v["text"]
                .as_str()
                .is_some_and(|text| text.contains("CURATED_WORKSPACE_FIXTURE"))
        })
    });
    chunk(
        sid,
        "agent_message_chunk",
        &format!("{text} shared={included}"),
    );
}

pub fn main() {
    fake_script::log_start();
    let cfg = fake_script::Config::from_env("acp", &["background"]);
    let cwd = fake_io::cwd();
    let mut lines = Input::spawn();
    let mut servers: Vec<McpServer> = Vec::new();
    let mut turns = 0u32;
    let mut asks = 0u32;
    let args: Vec<String> = fake_io::args().into_iter().collect();
    let refuse = args.iter().any(|a| a == "--refuse-session");
    // Never answer session/new (a handshake cut by a daemon restart).
    let hang = fake_io::var("OTTO_FAKE_HANG_SESSION").is_some();
    let mut mode = args
        .windows(2)
        .find(|w| w[0] == "--approval-mode")
        .map_or("default".to_string(), |w| w[1].clone());
    let modes = json!({"currentModeId": "default", "availableModes": [
        {"id": "default", "name": "Default"}, {"id": "autoEdit", "name": "Auto edit"},
        {"id": "accept-edits", "name": "Accept edits"}, {"id": "plan", "name": "Plan"}]});
    // Grok's interjection carries no effort. A changed effort has to go
    // through this config option on the next prompt instead.
    let effort_key = if args.iter().any(|a| a == "stdio") {
        "reasoning_effort"
    } else {
        "thought_level"
    };
    let efforts = json!([{"id":effort_key,"category":"thought_level","type":"select",
        "currentValue":"medium","options":[{"value":"low"},{"value":"medium"},{"value":"high"},{"value":"xhigh"}]}]);
    let mut model = "none".to_string();
    let mut effort = "none".to_string();
    let mut reject_next_effort = false;
    let mut system = "none".to_string();
    let system_of = |p: &Value| {
        p.pointer("/_meta/antigravity/systemPrompt/append")
            .and_then(Value::as_str)
            .unwrap_or("none")
            .to_string()
    };
    while let Some(msg) = next(&mut lines) {
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        match method(&msg) {
            "initialize" => reply(
                &id,
                json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true,
                    "promptCapabilities":{"image":args.iter().any(|a| a == "acp"),"embeddedContext":true}}}),
            ),
            "session/new" if hang => {}
            "session/new" if refuse => out(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"Authentication required"}}),
            ),
            "session/new" => {
                system = system_of(&params);
                servers = mcp_servers(&params);
                let sid = format!("fake-{}", fake_io::pid());
                reply(
                    &id,
                    json!({"sessionId": sid, "modes": modes, "configOptions": efforts}),
                );
                commands(&sid);
            }
            "session/set_model" => {
                model = params["modelId"].as_str().unwrap_or_default().to_string();
                fake_script::argv_log(json!({"model": model}));
                reply(&id, json!({}));
            }
            "session/set_config_option" => {
                let value = params["value"].as_str().unwrap_or_default().to_string();
                match params["configId"].as_str() {
                    Some("model") => model = value,
                    Some(key) if key == effort_key && std::mem::take(&mut reject_next_effort) => {
                        out(
                            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"unsupported effort"}}),
                        );
                        continue;
                    }
                    Some(key) if key == effort_key => effort = value,
                    _ => {}
                }
                fake_script::argv_log(
                    json!({"config": params["configId"], "value": params["value"]}),
                );
                reply(&id, json!({}));
            }
            "session/set_mode" => {
                mode = params["modeId"].as_str().unwrap_or_default().to_string();
                reply(&id, json!({}));
            }
            "session/load" => {
                system = system_of(&params);
                servers = mcp_servers(&params);
                let sid = params["sessionId"].as_str().unwrap_or_default().to_string();
                chunk(&sid, "agent_message_chunk", "(history)");
                reply(&id, json!({"modes": modes}));
                commands(&sid);
            }
            "session/prompt" => {
                let sid = params["sessionId"].as_str().unwrap_or_default().to_string();
                let text = prompt_text(&params);
                turns += 1;
                if let Some(script) = Turn::start(&text, &cwd, &sid, turns, &cfg) {
                    let mut wire = AcpWire {
                        lines: &mut lines,
                        id: &id,
                        sid: &sid,
                        servers: &servers,
                        usage: None,
                        asks: 0,
                    };
                    fake_script::drive(script, &mut wire);
                    continue;
                }
                let done = |stop: &str| reply(&id, json!({"stopReason":stop}));
                match text.as_str() {
                    t if t.trim_start_matches('/').starts_with("inspect-workspace ") => {
                        inspect_workspace(&sid, t, &params);
                        done("end_turn");
                    }
                    "crash" => {
                        eprintln!("fake agent: crashing on purpose");
                        fake_io::exit(3);
                    }
                    "ask" | "ask-quoted" => {
                        if text == "ask-quoted" {
                            chunk(&sid, "agent_message_chunk", "checking…");
                        }
                        asks += 1;
                        let rid = format!("perm-{asks}");
                        update(
                            &sid,
                            json!({"sessionUpdate":"tool_call","toolCallId":"c1","title":"ls","kind":"execute","status":"pending","rawInput":{"command":"ls"}}),
                        );
                        out(
                            json!({"jsonrpc":"2.0","id":rid,"method":"session/request_permission","params":{
                            "sessionId":sid,
                            "toolCall":{"toolCallId":"c1","kind":"execute","title":"Run ls"},
                            "options":[
                                {"optionId":"a1","name":"Allow","kind":"allow_once"},
                                {"optionId":"a2","name":"Always allow","kind":"allow_always"},
                                {"optionId":"r1","name":"Deny","kind":"reject_once"}]}}),
                        );
                        loop {
                            let Some(m) = next(&mut lines) else { return };
                            if m.get("id") != Some(&json!(rid)) || m.get("result").is_none() {
                                continue; // session/cancel arrives too; the answer decides
                            }
                            let outcome = &m["result"]["outcome"];
                            match (outcome["outcome"].as_str(), outcome["optionId"].as_str()) {
                                (Some("selected"), Some("a1" | "a2")) => {
                                    update(
                                        &sid,
                                        json!({"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"a.txt\n"}}]}),
                                    );
                                    chunk(&sid, "agent_message_chunk", "allowed");
                                    finish_ask(&id, text == "ask-quoted");
                                }
                                (Some("selected"), _) => {
                                    update(
                                        &sid,
                                        json!({"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"failed"}),
                                    );
                                    done("end_turn");
                                }
                                _ => done("cancelled"),
                            }
                            break;
                        }
                    }
                    "mode" => {
                        chunk(&sid, "agent_message_chunk", &format!("mode: {mode}"));
                        done("end_turn");
                    }
                    "model" => {
                        chunk(&sid, "agent_message_chunk", &format!("model: {model}"));
                        reply(
                            &id,
                            json!({"stopReason":"end_turn","usage":{"inputTokens":5,
                                "cachedReadTokens":2,"outputTokens":3,"thoughtTokens":1}}),
                        );
                    }
                    "effort" | "reject-next-effort" => {
                        reject_next_effort = text == "reject-next-effort";
                        chunk(&sid, "agent_message_chunk", &format!("effort: {effort}"));
                        done("end_turn");
                    }
                    "system" => {
                        chunk(&sid, "agent_message_chunk", &format!("system: {system}"));
                        done("end_turn");
                    }
                    "ask2" => {
                        for c in ["c1", "c2"] {
                            update(
                                &sid,
                                json!({"sessionUpdate":"tool_call","toolCallId":c,"title":c,"kind":"fetch","status":"pending"}),
                            );
                        }
                        for c in ["c1", "c2"] {
                            out(
                                json!({"jsonrpc":"2.0","id":format!("p-{c}"),"method":"session/request_permission","params":{
                                "sessionId":sid,
                                "toolCall":{"toolCallId":c,"kind":"fetch","title":c},
                                "options":[
                                    {"optionId":"a1","name":"Allow","kind":"allow_once"},
                                    {"optionId":"r1","name":"Deny","kind":"reject_once"}]}}),
                            );
                        }
                        let mut open = 2;
                        while open > 0 {
                            let Some(m) = next(&mut lines) else { return };
                            let Some(c) = m["id"].as_str().and_then(|i| i.strip_prefix("p-"))
                            else {
                                continue;
                            };
                            open -= 1;
                            let allowed = m["result"]["outcome"]["optionId"] == "a1";
                            let (status, text) = if allowed {
                                ("completed", "ok")
                            } else {
                                ("failed", "denied by the user")
                            };
                            update(
                                &sid,
                                json!({"sessionUpdate":"tool_call_update","toolCallId":c,"status":status,
                                "content":[{"type":"content","content":{"type":"text","text":text}}]}),
                            );
                        }
                        done("end_turn");
                    }
                    "hang"
                    | "hang-hard"
                    | "steer-reject"
                    | "steer-reject-after-original"
                    | "steer-cancel" => {
                        if !handle_hang_prompt(&text, &sid, &id, &mut lines) {
                            return;
                        }
                    }
                    "swarm-start" | "swarm-stop" => {
                        let action = if text == "swarm-start" { "add" } else { "kill" };
                        update(
                            &sid,
                            json!({"sessionUpdate":"tool_call","toolCallId":text,
                            "title":"Run swarm","kind":"other","status":"completed",
                            "rawInput":{"action":action,"name":"worker","brief":"work"}}),
                        );
                        done("end_turn");
                    }
                    "usage" => {
                        update(
                            &sid,
                            json!({"sessionUpdate":"usage_update","used":1200,"size":1048576,
                                "cost":{"amount":0.25,"currency":"USD"}}),
                        );
                        update(
                            &sid,
                            json!({"sessionUpdate":"session_info_update","title":"Named by the agent"}),
                        );
                        chunk(&sid, "agent_message_chunk", "counted");
                        done("end_turn");
                    }
                    "hold-chunk" => {
                        chunk(&sid, "agent_message_chunk", "part1");
                        chunk(&sid, "agent_message_chunk", "part2");
                        loop {
                            let Some(m) = next(&mut lines) else { return };
                            if method(&m) == "session/cancel" {
                                done("cancelled");
                                break;
                            }
                        }
                    }
                    "timed-think" => {
                        chunk(&sid, "agent_thought_chunk", "step 1 ");
                        std::thread::sleep(std::time::Duration::from_millis(25));
                        chunk(&sid, "agent_thought_chunk", "step 2");
                        std::thread::sleep(std::time::Duration::from_millis(25));
                        chunk(&sid, "agent_message_chunk", "answer 1 ");
                        std::thread::sleep(std::time::Duration::from_millis(25));
                        chunk(&sid, "agent_message_chunk", "answer 2");
                        std::thread::sleep(std::time::Duration::from_millis(25));
                        done("end_turn");
                    }
                    "schedule" => {
                        update(
                            &sid,
                            json!({"sessionUpdate":"tool_call","toolCallId":"sc1","title":"schedule","kind":"other","status":"pending","rawInput":{"DurationSeconds":10,"Prompt":"check status"}}),
                        );
                        update(
                            &sid,
                            json!({"sessionUpdate":"tool_call_update","toolCallId":"sc1","status":"completed"}),
                        );
                        chunk(&sid, "agent_message_chunk", "scheduled");
                        done("end_turn");
                        let bg_sid = sid.clone();
                        fake_io::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(40));
                            chunk(&bg_sid, "agent_thought_chunk", "timer fired");
                            chunk(&bg_sid, "agent_message_chunk", "autonomous report 1");
                            std::thread::sleep(std::time::Duration::from_millis(180));
                            chunk(&bg_sid, "agent_message_chunk", "autonomous report 2");
                        });
                    }
                    "plan" => {
                        update(
                            &sid,
                            json!({"sessionUpdate":"plan","entries":[
                            {"content":"read","priority":"high","status":"completed"},
                            {"content":"write","priority":"medium","status":"in_progress"}]}),
                        );
                        done("end_turn");
                    }
                    t if t.starts_with("agent-mode ") => {
                        mode = t[11..].trim().to_string();
                        update(
                            &sid,
                            json!({"sessionUpdate":"current_mode_update","currentModeId":mode}),
                        );
                        done("end_turn");
                    }
                    t if t.starts_with("fs-")
                        || t.starts_with("term ")
                        || t == "term-wait"
                        || t.starts_with("term-keep ") =>
                    {
                        if client_turn(&mut lines, &id, &sid, t).is_none() {
                            return;
                        }
                    }
                    t @ ("tool" | "notice" | "image" | "ask-never") => {
                        if more_turn(&mut lines, &id, &sid, t).is_none() {
                            return;
                        }
                    }
                    t if t.starts_with("elicit-url ") => {
                        if more_turn(&mut lines, &id, &sid, t).is_none() {
                            return;
                        }
                    }
                    t if t.starts_with("edit ") => {
                        // ACP paths are absolute; the fake runs in the session cwd.
                        let path = fake_io::cwd().join(t[5..].trim()).display().to_string();
                        let path = path.as_str();
                        update(
                            &sid,
                            json!({"sessionUpdate":"tool_call","toolCallId":"e1","title":format!("Edit {path}"),"kind":"edit","status":"in_progress","locations":[{"path":path}]}),
                        );
                        update(
                            &sid,
                            json!({"sessionUpdate":"tool_call_update","toolCallId":"e1","status":"completed","locations":[{"path":path}],
                                "content":[{"type":"diff","path":path,"oldText":"old line\n","newText":"new line\n"}]}),
                        );
                        chunk(&sid, "agent_message_chunk", "edited");
                        done("end_turn");
                    }
                    "fs" => {
                        out(
                            json!({"jsonrpc":"2.0","id":"fs1","method":"fs/read_text_file","params":{"sessionId":sid,"path":"/etc/hosts"}}),
                        );
                        let Some(m) = next(&mut lines) else { return };
                        let code = m["error"]["code"].as_i64().unwrap_or(0);
                        chunk(&sid, "agent_message_chunk", &format!("fs refused {code}"));
                        done("end_turn");
                    }
                    // `stream:<n>:<ms>`: `c0 `…`c<n-1> `, one chunk per <ms>.
                    t if t.starts_with("stream:") => {
                        let mut f = t[7..].split(':');
                        let n: usize = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                        let ms: u64 = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                        for i in 0..n {
                            chunk(&sid, "agent_message_chunk", &format!("c{i} "));
                            std::thread::sleep(std::time::Duration::from_millis(ms));
                        }
                        done("end_turn");
                    }
                    t if t.starts_with("big:") => {
                        let n: usize = t[4..].parse().unwrap_or(0);
                        for _ in 0..n {
                            chunk(&sid, "agent_message_chunk", "x");
                        }
                        done("end_turn");
                    }
                    t => {
                        if t == "garbage" {
                            fake_io::out("this is not json");
                        }
                        chunk(&sid, "agent_thought_chunk", "thinking");
                        chunk(&sid, "agent_message_chunk", "echo: ");
                        chunk(&sid, "agent_message_chunk", t);
                        done("end_turn");
                    }
                }
            }
            _ => {}
        }
    }
}

/// The `fs-read` / `fs-write` / `term` prompts: client methods Otto serves.
fn client_turn(
    lines: &mut impl Iterator<Item = std::io::Result<String>>,
    id: &Value,
    sid: &str,
    text: &str,
) -> Option<()> {
    let sid = sid.to_string();
    let done = |stop: &str| reply(id, json!({"stopReason":stop}));
    let mut lines = lines;
    match text {
        "term-wait" => {
            let created = call(
                &mut lines,
                "create",
                "terminal/create",
                json!({"sessionId":sid,"command":"sleep 1"}),
            )?;
            let tid = created["result"]["terminalId"].as_str()?;
            let params = json!({"sessionId":sid,"terminalId":tid});
            call(&mut lines, "wait", "terminal/wait_for_exit", params.clone())?;
            call(&mut lines, "release", "terminal/release", params)?;
            chunk(&sid, "agent_message_chunk", "finished waiting");
            done("end_turn");
        }
        // An autonomous turn with no end frame and a file read as its
        // last action. The daemon has to notice the read finishing itself.
        "fs-autonomous" => {
            done("end_turn");
            chunk(&sid, "agent_message_chunk", "checking");
            let path = fake_io::cwd().join("README.md").display().to_string();
            let result = call(
                lines,
                "automatic-read",
                "fs/read_text_file",
                json!({"sessionId":sid,"path":path}),
            )?;
            assert_eq!(result["result"]["content"], "checked");
        }
        // A terminal left running: created, never waited on or released.
        t if t.starts_with("term-keep ") => {
            let m = call(
                lines,
                "tk",
                "terminal/create",
                json!({"sessionId":sid,"command":t[10..].to_string()}),
            )?;
            let tid = m["result"]["terminalId"]
                .as_str()
                .unwrap_or("none")
                .to_string();
            chunk(&sid, "agent_message_chunk", &format!("started {tid}"));
            done("end_turn");
        }
        t if t.starts_with("fs-read ") || t.starts_with("fs-write ") => {
            let path = fake_io::cwd()
                .join(t[t.find(' ').unwrap() + 1..].trim())
                .display()
                .to_string();
            let read = t.starts_with("fs-read ");
            let (method, params) = if read {
                ("fs/read_text_file", json!({"sessionId":sid,"path":path}))
            } else {
                (
                    "fs/write_text_file",
                    json!({"sessionId":sid,"path":path,"content":"written\n"}),
                )
            };
            let m = call(&mut lines, "fs1", method, params)?;
            let text = match (&m["error"]["code"], read) {
                (Value::Number(c), _) => format!("refused {c}"),
                (_, true) => format!(
                    "read: {}",
                    m["result"]["content"].as_str().unwrap_or_default()
                ),
                (_, false) => "wrote".into(),
            };
            chunk(&sid, "agent_message_chunk", &text);
            done("end_turn");
        }
        t if t.starts_with("term ") => {
            let command = t[5..].to_string();
            update(
                &sid,
                json!({"sessionUpdate":"tool_call","toolCallId":"x1","title":command,"kind":"execute","status":"in_progress","rawInput":{"command":command}}),
            );
            let m = call(
                &mut lines,
                "t1",
                "terminal/create",
                json!({"sessionId":sid,"command":command}),
            )?;
            let Some(tid) = m["result"]["terminalId"].as_str().map(str::to_string) else {
                chunk(
                    &sid,
                    "agent_message_chunk",
                    &format!("refused {}", m["error"]["code"]),
                );
                update(
                    &sid,
                    json!({"sessionUpdate":"tool_call_update","toolCallId":"x1","status":"failed"}),
                );
                done("end_turn");
                return Some(());
            };
            update(
                &sid,
                json!({"sessionUpdate":"tool_call_update","toolCallId":"x1","content":[{"type":"terminal","terminalId":tid}]}),
            );
            let ids = json!({"sessionId":sid,"terminalId":tid});
            call(&mut lines, "t2", "terminal/wait_for_exit", ids.clone());
            let o = call(&mut lines, "t3", "terminal/output", ids.clone())?;
            call(&mut lines, "t4", "terminal/release", ids);
            let output = o["result"]["output"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            update(
                &sid,
                json!({"sessionUpdate":"tool_call_update","toolCallId":"x1","status":"completed"}),
            );
            chunk(
                &sid,
                "agent_message_chunk",
                &format!("term: {}", output.trim()),
            );
            done("end_turn");
        }
        _ => {}
    }
    Some(())
}

/// The `tool` / `notice` / `image` / `ask-never` / `elicit-url` prompts.
fn more_turn(
    lines: &mut impl Iterator<Item = std::io::Result<String>>,
    id: &Value,
    sid: &str,
    text: &str,
) -> Option<()> {
    let done = |stop: &str| reply(id, json!({"stopReason":stop}));
    match text {
        "tool" => {
            for (c, f) in [("t1", "README.md"), ("t2", "Cargo.toml")] {
                update(
                    sid,
                    json!({"sessionUpdate":"tool_call","toolCallId":c,"title":format!("Read {f}"),"kind":"read","status":"in_progress","rawInput":{"path":f}}),
                );
                update(
                    sid,
                    json!({"sessionUpdate":"tool_call_update","toolCallId":c,"status":"completed","content":[{"type":"content","content":{"type":"text","text":"hello\n"}}]}),
                );
            }
            chunk(sid, "agent_message_chunk", "done");
        }
        "notice" => {
            update(
                sid,
                json!({"sessionUpdate":"notice","severity":"warning","title":"Rate limited","description":"retrying in 5s"}),
            );
            update(
                sid,
                json!({"sessionUpdate":"compaction_update","compactionId":"k1","status":"completed"}),
            );
            chunk(sid, "agent_message_chunk", "noted");
        }
        "image" => {
            update(
                sid,
                json!({"sessionUpdate":"agent_message_chunk","content":{"type":"image","mimeType":"image/png",
                    "data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="}}),
            );
        }
        "ask-never" => {
            update(
                sid,
                json!({"sessionUpdate":"tool_call","toolCallId":"n1","title":"rm -rf build","kind":"execute","status":"pending","rawInput":{"command":"rm -rf build"}}),
            );
            let m = call(
                lines,
                "pn",
                "session/request_permission",
                json!({"sessionId":sid,"toolCall":{"toolCallId":"n1","kind":"execute","title":"rm -rf build"},
                    "options":[{"optionId":"a1","name":"Allow","kind":"allow_once"},
                        {"optionId":"r1","name":"Deny","kind":"reject_once"},
                        {"optionId":"never","name":"Always reject","kind":"reject_always"}]}),
            )?;
            let picked = m["result"]["outcome"]["optionId"]
                .as_str()
                .unwrap_or("cancelled")
                .to_string();
            update(
                sid,
                json!({"sessionUpdate":"tool_call_update","toolCallId":"n1","status":"failed"}),
            );
            chunk(sid, "agent_message_chunk", &format!("answer: {picked}"));
        }
        t => {
            let url = t.trim_start_matches("elicit-url ").to_string();
            let m = call(
                lines,
                "eu",
                "elicitation/create",
                json!({"sessionId":sid,"mode":"url","elicitationId":"e1","url":url,"message":"Sign in to continue"}),
            )?;
            let action = m["result"]["action"]
                .as_str()
                .unwrap_or("error")
                .to_string();
            chunk(sid, "agent_message_chunk", &format!("url: {action}"));
        }
    }
    done("end_turn");
    Some(())
}

fn handle_hang_prompt(
    text: &str,
    sid: &str,
    id: &Value,
    lines: &mut impl Iterator<Item = std::io::Result<String>>,
) -> bool {
    let done = |stop: &str| reply(id, json!({"stopReason": stop}));
    update(
        sid,
        json!({"sessionUpdate":"agent_message_chunk",
        "messageId":"shared","content":{"type":"text","text":"working"}}),
    );
    if text == "steer-reject" {
        update(
            sid,
            json!({"sessionUpdate":"tool_call","toolCallId":"original",
            "title":"sleep","kind":"execute","status":"in_progress"}),
        );
    }
    let mut steers = 0;
    let mut held_interjection = None;
    loop {
        let Some(m) = next(lines) else { return false };
        if method(&m) == "_x.ai/interject" {
            match m["params"]["text"].as_str() {
                Some("hold-interjection") => held_interjection = Some(m["id"].clone()),
                Some("reject-interjection") => {
                    reply(&m["id"], json!({"status": "rejected"}));
                    if let Some(first) = held_interjection.take() {
                        reply(&first, json!({"status": "queued"}));
                    }
                }
                _ => {}
            }
            continue;
        }
        if method(&m) == "session/cancel" && text != "hang-hard" {
            if text == "steer-cancel" && steers != 2 {
                done("refusal");
                return true;
            }
            done("cancelled");
            return true;
        }
        if method(&m) == "session/prompt" && text != "hang-hard" {
            steers += 1;
            if text == "steer-cancel" {
                continue; // the cancel ack goes to the original prompt
            }
            let steer_id = m["id"].clone();
            if text == "steer-reject-after-original" {
                reply(
                    id,
                    json!({"stopReason":"end_turn","usage":{"inputTokens":11,"outputTokens":3}}),
                );
                out(json!({"jsonrpc":"2.0","id":steer_id,
                    "error":{"code":-32000,"message":"steer rejected"}}));
                return true;
            }
            if text == "steer-reject" {
                out(json!({"jsonrpc":"2.0","id":steer_id,
                    "error":{"code":-32000,"message":"steer rejected"}}));
                update(
                    sid,
                    json!({"sessionUpdate":"tool_call_update",
                    "toolCallId":"original","status":"completed"}),
                );
                chunk(sid, "agent_message_chunk", "original finished");
                done("end_turn");
                return true;
            }
            // Mirror `agy acp`: a mid-turn `session/prompt` resolves the
            // superseded prompt immediately and runs the steered prompt.
            done("end_turn");
            let blocks = m["params"]["prompt"].as_array().unwrap();
            let steer_text = blocks.iter().find_map(|b| b["text"].as_str());
            let answer = if let Some(t) = steer_text {
                format!("steered: {t}")
            } else {
                format!(
                    "steered images: {}",
                    blocks.iter().filter(|b| b["type"] == "image").count()
                )
            };
            update(
                sid,
                json!({"sessionUpdate":"agent_message_chunk",
                "messageId":"shared","content":{"type":"text","text":answer}}),
            );
            reply(&steer_id, json!({"stopReason":"end_turn"}));
            return true;
        }
    }
}
