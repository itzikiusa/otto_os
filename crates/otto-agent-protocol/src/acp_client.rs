//! ACP client methods Otto serves to the agent (`fs/read_text_file`,
//! `fs/write_text_file`, `terminal/*`), advertised per flavour
//! (`AcpFlavor::client_fs` / `client_terminal`). The driver stays sans-IO:
//! it validates, asks the person where the access mode says so, and hands the
//! work to the runtime as a [`DriverEvent::ClientCall`] (`runtime/client_calls.rs`
//! runs it off the session lock, confined to the session folder, terminals
//! under the agent's own sandbox profile); the answer comes back through
//! `on_client_result` / `on_client_output`.

use super::*;
use crate::driver::ClientOp;

/// What a client call is waiting for.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum ClientWait {
    /// Answer the agent with the runtime's result as is.
    Plain { rpc_id: Value },
    /// A write: answer `{}` and show the change as a file diff.
    Write {
        rpc_id: Value,
        path: String,
        content: String,
    },
    /// A terminal start: answer `{terminalId}`.
    Create { rpc_id: Value, terminal_id: String },
}

/// A call held for the person's answer (approval-required).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct HeldCall {
    rpc_id: Value,
    op: ClientOpRepr,
}

/// `ClientOp` for the snapshot (the ops a person approves).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum ClientOpRepr {
    Write {
        root: String,
        path: String,
        content: String,
    },
    Create {
        #[serde(default)]
        root: String,
        terminal_id: String,
        program: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
        cwd: String,
        byte_limit: Option<u64>,
    },
}

const NOT_SUPPORTED: i64 = -32601;
/// Output kept per client terminal for a tool row that embeds it late.
const TERMINAL_KEEP: usize = 256 << 10;

/// What a held write / command shows the person: up to 4 KB of it, and
/// how much more there is.
fn preview(text: &str) -> String {
    const MAX: usize = 4096;
    if text.len() <= MAX {
        return text.to_string();
    }
    let end = text.floor_char_boundary(MAX);
    format!("{}\n… {} more bytes", &text[..end], text.len() - end)
}

/// Keep the last [`TERMINAL_KEEP`] bytes of `s` (on a char boundary).
fn tail_cap(s: &mut String) {
    if s.len() > TERMINAL_KEEP {
        let cut = s.ceil_char_boundary(s.len() - TERMINAL_KEEP);
        s.drain(..cut);
    }
}

/// An env key whose name says it holds a secret: the prompt shows "(hidden)".
fn secret_named(key: &str) -> bool {
    let kb = key.as_bytes();
    const WORDS: [&[u8]; 8] = [
        b"TOKEN",
        b"KEY",
        b"SECRET",
        b"PASSWORD",
        b"PASSWD",
        b"AUTH",
        b"CREDENTIAL",
        b"COOKIE",
    ];
    WORDS
        .iter()
        .any(|w| kb.len() >= w.len() && kb.windows(w.len()).any(|win| win.eq_ignore_ascii_case(w)))
}

fn error_line(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}).to_string()
}

impl AcpDriver {
    /// `fs/*` is served only for an agent that runs unconfined: under
    /// Seatbelt the daemon's own write would skip the profile's denials
    /// (`.git/hooks`, a read-only thread's `.claude/settings.json` …), so a
    /// confined agent keeps its own file tools, inside the profile.
    fn serves_fs(&self) -> bool {
        self.flavor.client_fs && self.state.confine.is_empty()
    }

    /// The client capabilities this flavour advertises in `initialize`.
    pub(super) fn client_capabilities(&self, init: &mut Value) {
        if self.serves_fs() {
            init["clientCapabilities"]["fs"] = json!({"readTextFile": true, "writeTextFile": true});
        }
        if self.flavor.client_terminal {
            init["clientCapabilities"]["terminal"] = json!(true);
        }
    }

    /// The prepared spec's sandbox wrapper (`sandbox-exec -p <profile>`) and
    /// env: a client terminal runs exactly as confined as the agent.
    pub(super) fn adopt_confinement(&mut self, spec: &LaunchSpec) {
        if !self.flavor.client_terminal && !self.flavor.client_fs {
            return;
        }
        let wrapped = spec.program.ends_with("sandbox-exec")
            && spec.args.first().map(String::as_str) == Some("-p")
            && spec.args.len() >= 2;
        self.state.confine = if wrapped {
            vec![
                spec.program.clone(),
                spec.args[0].clone(),
                spec.args[1].clone(),
            ]
        } else {
            Vec::new()
        };
        self.state.child_env = spec.env.clone();
    }

    /// An `fs/*` / `terminal/*` request from the agent.
    pub(super) fn on_client_request(
        &mut self,
        step: &mut DriverStep,
        method: &str,
        rpc_id: Value,
        params: &Value,
    ) {
        let enabled = if method.starts_with("fs/") {
            self.serves_fs()
        } else {
            self.flavor.client_terminal
        };
        if !enabled {
            step.write(error_line(
                &rpc_id,
                NOT_SUPPORTED,
                &format!("method not supported: {method}"),
            ));
            return;
        }
        if params.get("sessionId").and_then(Value::as_str) != self.state.session_id.as_deref()
            || self.state.session_id.is_none()
        {
            step.write(error_line(&rpc_id, -32602, "not this session"));
            return;
        }
        // A cancelled turn starts no new write or command.
        if self.state.cancelling && matches!(method, "fs/write_text_file" | "terminal/create") {
            step.write(error_line(&rpc_id, -32000, "The turn was cancelled."));
            return;
        }
        let s = |k: &str| params.get(k).and_then(Value::as_str).map(str::to_string);
        let root = self.state.cwd.clone();
        let tid = || s("terminalId").unwrap_or_default();
        let supervised = self.state.access == RuntimeAccessMode::ApprovalRequired;
        let op = match method {
            "fs/read_text_file" => ClientOp::ReadFile {
                root,
                path: s("path").unwrap_or_default(),
                line: params.get("line").and_then(Value::as_u64),
                limit: params.get("limit").and_then(Value::as_u64),
            },
            "fs/write_text_file" => {
                let (path, content) = (
                    s("path").unwrap_or_default(),
                    s("content").unwrap_or_default(),
                );
                let op = ClientOpRepr::Write {
                    root,
                    path: path.clone(),
                    content,
                };
                if supervised {
                    let preview = match &op {
                        ClientOpRepr::Write { content, .. } => preview(content),
                        ClientOpRepr::Create { .. } => String::new(),
                    };
                    self.hold(
                        step,
                        rpc_id,
                        op,
                        RequestKind::FileChange,
                        format!("Write {path}"),
                        format!("Write {path}\n{preview}"),
                    );
                } else {
                    self.run_held(step, rpc_id, op);
                }
                return;
            }
            "terminal/create" => {
                let command = s("command").unwrap_or_default();
                let args: Vec<String> = params
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let line = std::iter::once(command.clone())
                    .chain(args.iter().cloned())
                    .collect::<Vec<_>>()
                    .join(" ");
                // A bare command line runs through the shell, as ACP agents send it.
                let (program, args) = if args.is_empty() {
                    ("/bin/sh".to_string(), vec!["-c".to_string(), command])
                } else {
                    (command, args)
                };
                let (program, args) = match self.state.confine.as_slice() {
                    [wrapper, rest @ ..] => (
                        wrapper.clone(),
                        rest.iter()
                            .cloned()
                            .chain(std::iter::once(program))
                            .chain(args)
                            .collect(),
                    ),
                    [] => (program, args),
                };
                // The prompt shows each applied key with its value (a
                // secret-named one as "(hidden)"); what it could not show
                // plainly is dropped and named (the command still runs).
                let (mut extra, mut ignored) = (Vec::new(), Vec::<String>::new());
                for e in params
                    .get("env")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let (Some(k), Some(v)) = (
                        e.get("name").and_then(Value::as_str),
                        e.get("value").and_then(Value::as_str),
                    ) else {
                        continue;
                    };
                    match self.env_refusal(k, v) {
                        Some(why) => ignored.push(why),
                        None => extra.push((k.to_string(), v.to_string())),
                    }
                }
                if !ignored.is_empty() {
                    tracing::debug!(keys = ?ignored, "acp terminal/create: env ignored");
                }
                let mut env = self.state.child_env.clone();
                env.extend(extra.iter().cloned());
                self.state.terminals += 1;
                let terminal_id = format!("term-{}", self.state.terminals);
                self.bind_terminal(&terminal_id, &line);
                let op = ClientOpRepr::Create {
                    root: root.clone(),
                    terminal_id,
                    program,
                    args,
                    env,
                    cwd: s("cwd").unwrap_or(root),
                    byte_limit: params.get("outputByteLimit").and_then(Value::as_u64),
                };
                // Auto-accept edits covers edits only: a command asks unless
                // the thread is on Full access.
                if self.state.access != RuntimeAccessMode::FullAccess {
                    let detail = match &op {
                        ClientOpRepr::Create { cwd, .. } => {
                            use std::fmt::Write as _;
                            let mut d = format!("{}\nin {cwd}", preview(&line));
                            if !extra.is_empty() {
                                d.push_str("\nenv: ");
                                for (idx, (k, v)) in extra.iter().enumerate() {
                                    if idx > 0 {
                                        d.push_str(", ");
                                    }
                                    if secret_named(k) {
                                        let _ = write!(d, "{k}=(hidden)");
                                    } else {
                                        let _ = write!(d, "{k}={v}");
                                    }
                                }
                            }
                            if !ignored.is_empty() {
                                d.push_str("\nenv ignored: ");
                                for (idx, name) in ignored.iter().enumerate() {
                                    if idx > 0 {
                                        d.push_str(", ");
                                    }
                                    d.push_str(name);
                                }
                            }
                            d
                        }
                        ClientOpRepr::Write { .. } => line.clone(),
                    };
                    self.hold(step, rpc_id, op, RequestKind::Command, line, detail);
                } else {
                    self.run_held(step, rpc_id, op);
                }
                return;
            }
            "terminal/output" => ClientOp::TerminalOutput { terminal_id: tid() },
            "terminal/wait_for_exit" => ClientOp::TerminalWait { terminal_id: tid() },
            "terminal/kill" => ClientOp::TerminalKill { terminal_id: tid() },
            "terminal/release" => {
                self.state.terminal_output.remove(&tid());
                ClientOp::TerminalRelease { terminal_id: tid() }
            }
            _ => {
                step.write(error_line(
                    &rpc_id,
                    NOT_SUPPORTED,
                    &format!("method not supported: {method}"),
                ));
                return;
            }
        };
        self.call(step, ClientWait::Plain { rpc_id }, op);
    }

    /// Review R1-003: why a served command may not take this env entry
    /// (`None` = it applies, shown with its value): a key that is not a plain
    /// name, one that makes an innocent command run other code (loaders, shell
    /// rc / xtrace hooks, interpreter hooks, proxies), one Otto set itself, or
    /// a value the prompt cannot show in full.
    fn env_refusal(&self, key: &str, value: &str) -> Option<String> {
        let plain = key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !plain {
            return Some("a key that is not a plain name".into());
        }
        const KEYS: [&str; 20] = [
            "PATH",
            "BASH_ENV",
            "ENV",
            "ZDOTDIR",
            "NODE_OPTIONS",
            "PYTHONSTARTUP",
            "PYTHONPATH",
            "PERL5OPT",
            "RUBYOPT",
            "RUSTC_WRAPPER",
            "GIT_SSH",
            "GIT_SSH_COMMAND",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "SHELLOPTS",
            "BASHOPTS",
            "PS4",
            "PROMPT_COMMAND",
            "FPATH",
        ];
        let k = key.to_ascii_uppercase();
        if KEYS.contains(&k.as_str())
            || ["DYLD_", "LD_", "OTTO_", "GIT_CONFIG"]
                .iter()
                .any(|p| k.starts_with(p))
        {
            return Some(format!("{key} (not allowed)"));
        }
        if self
            .state
            .child_env
            .iter()
            .any(|(own, _)| own.eq_ignore_ascii_case(key))
        {
            return Some(format!("{key} (set by Otto)"));
        }
        if value.chars().nth(512).is_some() || value.chars().any(char::is_control) {
            return Some(format!("{key} (value multi-line or over 512 chars)"));
        }
        None
    }

    fn call(&mut self, step: &mut DriverStep, wait: ClientWait, op: ClientOp) {
        self.state.client_seq += 1;
        let id = format!("client-{}", self.state.client_seq);
        self.state.client_waits.insert(id.clone(), wait);
        step.push(DriverEvent::ClientCall { id, op });
    }

    /// Supervised: the person approves the write / command first.
    fn hold(
        &mut self,
        step: &mut DriverStep,
        rpc_id: Value,
        op: ClientOpRepr,
        kind: RequestKind,
        title: String,
        prompt: String,
    ) {
        self.ensure_autonomous_turn(step);
        self.close_segment(step);
        self.state.client_seq += 1;
        let request_id = format!("acp-client-{}", self.state.client_seq);
        self.state
            .client_held
            .insert(request_id.clone(), HeldCall { rpc_id, op });
        step.push(DriverEvent::Request {
            id: request_id,
            kind,
            title: Some(title),
            prompt: Some(prompt),
            reason: None,
            options: vec![
                ApprovalOption {
                    decision: ApprovalDecision::Accept,
                    label: "Allow".into(),
                },
                ApprovalOption {
                    decision: ApprovalDecision::Decline,
                    label: "Deny".into(),
                },
            ],
            tool_item_id: None,
        });
    }

    fn run_held(&mut self, step: &mut DriverStep, rpc_id: Value, op: ClientOpRepr) {
        match op {
            ClientOpRepr::Write {
                root,
                path,
                content,
            } => self.call(
                step,
                ClientWait::Write {
                    rpc_id,
                    path: path.clone(),
                    content: content.clone(),
                },
                ClientOp::WriteFile {
                    root,
                    path,
                    content,
                },
            ),
            ClientOpRepr::Create {
                root,
                terminal_id,
                program,
                args,
                env,
                cwd,
                byte_limit,
            } => {
                let root = if root.is_empty() {
                    self.state.cwd.clone()
                } else {
                    root
                };
                self.call(
                    step,
                    ClientWait::Create {
                        rpc_id,
                        terminal_id: terminal_id.clone(),
                    },
                    ClientOp::TerminalCreate {
                        root,
                        terminal_id,
                        program,
                        args,
                        env,
                        cwd,
                        byte_limit,
                    },
                )
            }
        }
    }

    /// After a daemon restart (holder adoption): the calls in flight died
    /// with the old daemon, and its terminals were killed. Each restored wait
    /// is answered with an error on the next line, so the agent never waits
    /// for an answer nobody will send (review R5).
    pub(super) fn orphan_restored_waits(&mut self) {
        for (_, wait) in self.state.client_waits.drain() {
            let rpc_id = match wait {
                ClientWait::Plain { rpc_id }
                | ClientWait::Write { rpc_id, .. }
                | ClientWait::Create { rpc_id, .. } => rpc_id,
            };
            self.state.client_orphans.push(rpc_id);
        }
    }

    pub(super) fn answer_orphans(&mut self, step: &mut DriverStep) {
        for rpc_id in std::mem::take(&mut self.state.client_orphans) {
            step.write(error_line(
                &rpc_id,
                -32000,
                "Otto restarted; this call was not completed.",
            ));
        }
    }

    /// The person's answer to a held client call, if `request_id` is one.
    pub(super) fn respond_client(
        &mut self,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Option<DriverStep> {
        let held = self.state.client_held.remove(request_id)?;
        let mut step = DriverStep::default();
        if matches!(
            decision,
            ApprovalDecision::Accept
                | ApprovalDecision::AcceptForSession
                | ApprovalDecision::AcceptAlways
        ) {
            self.run_held(&mut step, held.rpc_id, held.op);
        } else {
            step.write(error_line(
                &held.rpc_id,
                -32000,
                "The person declined this.",
            ));
        }
        Some(step)
    }

    /// Open held calls are refused when the turn is cancelled.
    pub(super) fn cancel_client_held(&mut self, step: &mut DriverStep) {
        for (_, held) in self.state.client_held.drain() {
            step.write(error_line(&held.rpc_id, -32000, "The turn was cancelled."));
        }
    }

    pub(super) fn client_result(&mut self, id: &str, result: Result<Value, String>) -> DriverStep {
        let mut step = DriverStep::default();
        let Some(wait) = self.state.client_waits.remove(id) else {
            return step;
        };
        let reply = |rpc_id: &Value, r: Result<Value, String>| match r {
            Ok(v) => json!({"jsonrpc":"2.0","id":rpc_id,"result":v}).to_string(),
            Err(e) => error_line(rpc_id, -32000, &e),
        };
        match wait {
            ClientWait::Plain { rpc_id } => step.write(reply(&rpc_id, result)),
            ClientWait::Create {
                rpc_id,
                terminal_id,
            } => step.write(reply(
                &rpc_id,
                result.map(|_| json!({"terminalId": terminal_id})),
            )),
            ClientWait::Write {
                rpc_id,
                path,
                content,
            } => {
                if let Ok(v) = &result {
                    // The change as a reviewable diff row.
                    let old = v.get("old").and_then(Value::as_str).map(str::to_string);
                    let (diff_str, old_str, new_str) =
                        crate::diff_compact::compact_file_change_fields(
                            &path,
                            None,
                            old,
                            Some(content),
                        );
                    self.state.client_seq += 1;
                    step.push(DriverEvent::TurnItem(item(
                        format!("{}:fs-write:{}", self.turn(), self.state.client_seq),
                        TurnItemStatus::Completed,
                        Some(format!("Write {path}")),
                        TurnItemKind::FileChange {
                            file_name: path,
                            diff_str,
                            old_str,
                            new_str,
                        },
                    )));
                }
                step.write(reply(&rpc_id, result.map(|_| json!({}))));
            }
        }
        step
    }

    /// The running command tool a new terminal belongs to: agents such as
    /// grok never embed `terminal` content, so the open `execute` call
    /// whose command the terminal runs (else the latest open one) gets it.
    fn bind_terminal(&mut self, terminal_id: &str, line: &str) {
        let open = |t: &&mut Tool| {
            t.kind == ToolKind::Execute
                && t.terminal.is_none()
                && matches!(
                    t.status,
                    ToolCallStatus::InProgress | ToolCallStatus::Pending
                )
        };
        let mut open: Vec<(&String, &mut Tool)> = self
            .state
            .tools
            .iter_mut()
            .filter(|(_, t)| open(t))
            .collect();
        open.sort_by(|a, b| a.0.cmp(b.0));
        let pick = open
            .iter()
            .position(|(_, t)| {
                command_text(t.raw_input.as_ref())
                    .is_some_and(|c| !c.is_empty() && line.contains(&c))
            })
            .or_else(|| open.len().checked_sub(1));
        if let Some(i) = pick {
            open[i].1.terminal = Some(terminal_id.to_string());
        }
    }

    /// Live output of a client terminal: into the tool row that embeds it
    /// (kept, bounded, for a row that embeds it later).
    pub(super) fn client_output(&mut self, terminal_id: &str, chunk: &str) -> DriverStep {
        let mut step = DriverStep::default();
        let turn = self.turn();
        let kept = self
            .state
            .terminal_output
            .entry(terminal_id.to_string())
            .or_default();
        kept.push_str(chunk);
        tail_cap(kept);
        if let Some((id, t)) = self
            .state
            .tools
            .iter_mut()
            .find(|(_, t)| t.terminal.as_deref() == Some(terminal_id))
        {
            t.output.push_str(chunk);
            // A long-running command (a dev server): the row keeps the tail.
            tail_cap(&mut t.output);
            step.push(DriverEvent::CommandOutput {
                item_id: format!("{turn}:tool:{id}"),
                chunk: chunk.to_string(),
            });
        }
        step
    }
}
