//! Transport connection, handshake, and asynchronous DAP event driver for [`super::session::DapManager`].

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use otto_core::{Error, Result};
use otto_ssh::SshTunnel;
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use super::adapters::{DapAdapterTransport, ResolvedDapAdapter, PICK_PORT};
use super::java_bridge::spawn_java_jdwp_bridge;
use super::node_bridge::spawn_node_inspector_bridge;
use super::session::{
    mark_resumed, ActiveConnection, BoxRead, BoxWrite, DapStartContext, DapWireClient,
    SessionEntry, MAX_TERMINATED_DEBUG_SESSIONS,
};
use super::session_children::on_start_debugging;
use super::session_entry::OutputIngress;
use super::session_inspect::{apply_breakpoint_event, handle_stopped_event, sync_all_breakpoints};
use super::session_steps::on_step_end;
use super::shell_bridge::spawn_shell_dap_bridge;
use super::wire::{DapEvent, DapResponse};
use super::{spawn_target_process, ssh_tunnel_config, BridgeGuard};
use crate::types::{IdeDebugState, IdeStartDebugReq, IdeTargetKind};

/// Drain an adapter pipe to EOF line by line (lossy UTF-8, bounded lines), so a
/// non-UTF-8 byte never closes the pipe under the adapter.
pub(super) fn spawn_line_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    reader: R,
    on_line: impl FnMut(String) + Send + 'static,
) {
    crate::line_reader::spawn_line_drain(
        reader,
        crate::line_reader::MAX_OUTPUT_LINE_BYTES,
        on_line,
    );
}

pub(super) async fn resolve_target_endpoint(
    req: &IdeStartDebugReq,
    ctx: &DapStartContext,
    guard: &BridgeGuard,
    host: String,
    port: u16,
) -> Result<(String, u16)> {
    if req.target.kind != IdeTargetKind::Ssh {
        return Ok((host, port));
    }
    let ssh = ctx
        .ssh
        .as_ref()
        .ok_or_else(|| Error::Invalid("missing SSH spec".into()))?;
    let tunnel = SshTunnel::open(&ssh_tunnel_config(ssh)?, &host, port).await?;
    let local_port = tunnel.local_port();
    guard.push_tunnel(tunnel);
    Ok(("127.0.0.1".to_string(), local_port))
}

fn free_loopback_port() -> Result<u16> {
    // Whoever reaches a debug adapter runs programs through it.
    otto_netguard::free_service_port()
        .map_err(|e| Error::Upstream(format!("no free loopback port for the DAP adapter: {e}")))
}

pub(super) fn parse_listening_port(line: &str) -> Option<u16> {
    if let Some(idx) = line.rfind(':') {
        let tail = line[idx + 1..].trim().trim_end_matches('.');
        if let Some(port) = tail.parse::<u16>().ok().filter(|&p| p > 0) {
            return Some(port);
        }
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    for win in words.windows(2) {
        if win[0].eq_ignore_ascii_case("port") {
            let trimmed = win[1].trim_matches(|c: char| !c.is_ascii_digit());
            if let Some(p) = trimmed.parse::<u16>().ok().filter(|&p| p > 0) {
                return Some(p);
            }
        }
    }
    None
}

pub(super) fn evict_terminated_sessions(sessions: &DashMap<String, Arc<SessionEntry>>) {
    let mut terminated: Vec<(String, u64)> = sessions
        .iter()
        .filter_map(|item| {
            item.value()
                .is_terminal()
                .then(|| (item.key().clone(), item.value().created_seq))
        })
        .collect();
    if terminated.len() <= MAX_TERMINATED_DEBUG_SESSIONS {
        return;
    }
    terminated.sort_by_key(|(_, seq)| *seq);
    let excess = terminated
        .len()
        .saturating_sub(MAX_TERMINATED_DEBUG_SESSIONS);
    for (id, _) in terminated.into_iter().take(excess) {
        if let Some((_, entry)) = sessions.remove(&id) {
            entry.disconnect_and_kill();
        }
    }
}

pub(super) async fn boot_session_connection(
    sessions: &Arc<DashMap<String, Arc<SessionEntry>>>,
    entry: &Arc<SessionEntry>,
    resolved: ResolvedDapAdapter,
    req: &IdeStartDebugReq,
    ctx: &DapStartContext,
) -> Result<()> {
    let io = connect_adapter_transport(entry, &resolved.adapter_name, resolved.transport, req, ctx)
        .await?;
    // A Unity attach names the Editor's soft-debugger port as `processId`.
    let unity_port = (resolved.adapter_name == super::adapters_dotnet::unity::MONODBG)
        .then(|| resolved.launch_args["processId"].as_u64())
        .flatten();
    let cmds = (
        resolved.initialize_args,
        resolved.launch_command.as_str(),
        resolved.launch_args,
    );
    let res = handshake_and_run(sessions, entry, io, cmds).await;
    match unity_port {
        Some(port) => {
            use super::adapters_dotnet::unity::{attach_failed, ATTACHED_HINT};
            let err = match res {
                Ok(()) if !entry.is_terminal() => {
                    entry.append_output("console", ATTACHED_HINT.into());
                    return Ok(());
                }
                // monodbg answers the attach, then reports `terminated` when the
                // Editor's soft debugger refuses the connection (Release mode).
                Ok(()) => {
                    attach_failed(port as u16, "the Editor's debugger refused the connection")
                }
                Err(e) => attach_failed(port as u16, &e.to_string()),
            };
            // That `terminated` may have ended the session already: say why anyway.
            entry.fail_start(sessions, &err);
            Err(err)
        }
        None => res,
    }
}

async fn connect_adapter_transport(
    entry: &Arc<SessionEntry>,
    adapter_name: &str,
    transport: DapAdapterTransport,
    req: &IdeStartDebugReq,
    ctx: &DapStartContext,
) -> Result<(BoxRead, BoxWrite, Arc<BridgeGuard>)> {
    let guard = BridgeGuard::new();
    match transport {
        DapAdapterTransport::Stdio {
            command,
            args,
            cwd,
            env,
        } => {
            let mut child =
                spawn_target_process(&req.target, ctx.ssh.as_ref(), &command, &args, &cwd, &env)
                    .await?;
            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| Error::Internal("missing DAP adapter stdin".into()))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| Error::Internal("missing DAP adapter stdout".into()))?;
            if let Some(stderr) = child.stderr.take() {
                let entry_err = entry.clone();
                spawn_line_reader(stderr, move |l| {
                    entry_err.append_output("stderr", format!("{l}\n"));
                });
            }
            guard.push_child(child);
            Ok((Box::new(stdout), Box::new(stdin), guard))
        }
        DapAdapterTransport::StdioWithCompanion {
            command,
            args,
            cwd,
            env,
            companion,
        } => {
            if let Some(mut lines) = companion.take_output() {
                let entry_out = entry.clone();
                tokio::spawn(async move {
                    while let Some(line) = lines.recv().await {
                        entry_out.append_output("stdout", format!("{line}\n"));
                    }
                });
            }
            guard.push_companion(companion);
            let mut child =
                spawn_target_process(&req.target, ctx.ssh.as_ref(), &command, &args, &cwd, &env)
                    .await?;
            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| Error::Internal("missing DAP adapter stdin".into()))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| Error::Internal("missing DAP adapter stdout".into()))?;
            if let Some(stderr) = child.stderr.take() {
                let entry_err = entry.clone();
                spawn_line_reader(stderr, move |l| {
                    entry_err.append_output("stderr", format!("{l}\n"));
                });
            }
            guard.push_child(child);
            Ok((Box::new(stdout), Box::new(stdin), guard))
        }
        DapAdapterTransport::TcpListen {
            command,
            args,
            cwd,
            env,
        } => {
            let cmd_spec = (command.as_str(), args.as_slice(), cwd.as_str(), &env);
            spawn_tcp_listen_adapter(entry, adapter_name, cmd_spec, req, ctx, guard)
                .await
                .map(|(io, _)| io)
        }
        DapAdapterTransport::JsDebug {
            command,
            args,
            cwd,
            env,
            companion,
        } => {
            if let Some(companion) = companion {
                if let Some(mut lines) = companion.take_output() {
                    let entry_out = entry.clone();
                    tokio::spawn(async move {
                        while let Some(line) = lines.recv().await {
                            entry_out.append_output("stdout", format!("{line}\n"));
                        }
                    });
                }
                guard.push_companion(companion);
            }
            let cmd_spec = (command.as_str(), args.as_slice(), cwd.as_str(), &env);
            let (io, (host, port)) =
                spawn_tcp_listen_adapter(entry, adapter_name, cmd_spec, req, ctx, guard).await?;
            // Each process js-debug debugs gets its own connection to this endpoint;
            // a breakpoint's state is rebuilt from those connections.
            entry.targets.enable(host, port);
            entry.mutate_and_broadcast(|snap| {
                for bp in &mut snap.breakpoints {
                    bp.verified = None;
                    bp.message = None;
                }
            });
            Ok(io)
        }
        DapAdapterTransport::DirectTcpAttach { host, port } => {
            let (connect_host, connect_port) =
                resolve_target_endpoint(req, ctx, &guard, host, port).await?;
            let tcp = TcpStream::connect((connect_host.as_str(), connect_port))
                .await
                .map_err(|e| {
                    Error::Upstream(format!("attach DAP {connect_host}:{connect_port}: {e}"))
                })?;
            let _ = tcp.set_nodelay(true);
            let (r, w) = tcp.into_split();
            Ok((Box::new(r), Box::new(w), guard))
        }
        DapAdapterTransport::NodeInspectorBridge(spec) => {
            let (duplex, bridge_guard) =
                spawn_node_inspector_bridge(&req.target, ctx.ssh.as_ref(), spec).await?;
            let (r, w) = tokio::io::split(duplex);
            Ok((Box::new(r), Box::new(w), bridge_guard))
        }
        DapAdapterTransport::JavaJdwpBridge(spec) => {
            let (duplex, bridge_guard) =
                spawn_java_jdwp_bridge(&req.target, ctx.ssh.as_ref(), spec).await?;
            let (r, w) = tokio::io::split(duplex);
            Ok((Box::new(r), Box::new(w), bridge_guard))
        }
        DapAdapterTransport::ShellBridge(spec) => {
            let (duplex, bridge_guard) =
                spawn_shell_dap_bridge(&req.target, ctx.ssh.as_ref(), spec).await?;
            let (r, w) = tokio::io::split(duplex);
            Ok((Box::new(r), Box::new(w), bridge_guard))
        }
    }
}

async fn spawn_tcp_listen_adapter(
    entry: &Arc<SessionEntry>,
    adapter_name: &str,
    (command, args, cwd, env): (&str, &[String], &str, &BTreeMap<String, String>),
    req: &IdeStartDebugReq,
    ctx: &DapStartContext,
    guard: Arc<BridgeGuard>,
) -> Result<((BoxRead, BoxWrite, Arc<BridgeGuard>), (String, u16))> {
    // An adapter that prints no port gets one: free now, bound by the adapter next.
    let picked = args
        .iter()
        .any(|a| a.contains(PICK_PORT))
        .then(free_loopback_port)
        .transpose()?;
    let args: Vec<String> = match picked {
        Some(p) => args
            .iter()
            .map(|a| a.replace(PICK_PORT, &p.to_string()))
            .collect(),
        // One that binds and prints its own: on this Mac, of Otto's ports too.
        None if req.target.kind != IdeTargetKind::Ssh => args
            .iter()
            .enumerate()
            .map(|(i, a)| match a.strip_suffix("127.0.0.1:0") {
                Some(flag) => free_loopback_port().map(|p| format!("{flag}127.0.0.1:{p}")),
                // js-debug: "0 127.0.0.1".
                None if a == "0" && args.get(i + 1).is_some_and(|n| n == "127.0.0.1") => {
                    free_loopback_port().map(|p| p.to_string())
                }
                None => Ok(a.clone()),
            })
            .collect::<Result<_>>()?,
        None => args.to_vec(),
    };
    let mut child =
        spawn_target_process(&req.target, ctx.ssh.as_ref(), command, &args, cwd, env).await?;
    let (port_tx, mut port_rx) = mpsc::unbounded_channel::<(String, String)>();
    if let Some(out) = child.stdout.take() {
        let tx = port_tx.clone();
        spawn_line_reader(out, move |l| {
            let _ = tx.send(("stdout".into(), l));
        });
    }
    if let Some(err) = child.stderr.take() {
        let tx = port_tx.clone();
        spawn_line_reader(err, move |l| {
            let _ = tx.send(("stderr".into(), l));
        });
    }
    drop(port_tx);

    let mut found_port = picked;
    let mut diag = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while found_port.is_none() && tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(3), port_rx.recv()).await {
            Ok(Some((_, line))) => {
                if let Some(p) = parse_listening_port(&line) {
                    found_port = Some(p);
                    break;
                }
                if diag.len() < 4096 {
                    diag.push_str(&line);
                    diag.push('\n');
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
    }
    let Some(remote_port) = found_port else {
        let _ = child.start_kill();
        return Err(Error::Upstream(format!(
            "DAP adapter '{adapter_name}' failed to report listening port: {}",
            diag.trim()
        )));
    };
    let entry_out = entry.clone();
    tokio::spawn(async move {
        while let Some((cat, l)) = port_rx.recv().await {
            entry_out.append_output(&cat, format!("{l}\n"));
        }
    });
    guard.push_child(child);

    let (connect_host, connect_port) =
        resolve_target_endpoint(req, ctx, &guard, "127.0.0.1".into(), remote_port).await?;
    // A picked port is listening once the adapter has started: retry until then.
    let mut attempts = if picked.is_some() { 150 } else { 1 };
    let tcp = loop {
        attempts -= 1;
        match TcpStream::connect((connect_host.as_str(), connect_port)).await {
            Ok(tcp) => break tcp,
            Err(e) if attempts == 0 => {
                return Err(Error::Upstream(format!(
                    "connect DAP {connect_host}:{connect_port}: {e}"
                )))
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    };
    let _ = tcp.set_nodelay(true);
    let (r, w) = tcp.into_split();
    Ok((
        (Box::new(r), Box::new(w), guard),
        (connect_host, connect_port),
    ))
}

pub(super) async fn handshake_and_run(
    sessions: &Arc<DashMap<String, Arc<SessionEntry>>>,
    entry: &Arc<SessionEntry>,
    (read_io, write_io, guard): (BoxRead, BoxWrite, Arc<BridgeGuard>),
    (initialize_args, launch_command, launch_args): (Value, &str, Value),
) -> Result<()> {
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let output_ingress = OutputIngress::new();
    let wire = DapWireClient::spawn_with_output(
        read_io,
        write_io,
        ev_tx,
        Some(Arc::clone(&output_ingress)),
    );

    spawn_output_drain(entry.clone(), wire.clone(), Arc::clone(&output_ingress));
    spawn_event_driver(
        Arc::clone(sessions),
        entry.clone(),
        wire.clone(),
        ev_rx,
        output_ingress,
    );

    // Without it an adapter may leave `memoryReference` off variables (the Memory view).
    let mut initialize_args = initialize_args;
    if let Some(o) = initialize_args.as_object_mut() {
        o.insert("supportsMemoryReferences".into(), Value::Bool(true));
    }
    let init_resp = wire.request("initialize", Some(initialize_args)).await?;
    let caps = init_resp.body.as_ref();
    let supports_config_done = caps
        .and_then(|c| c.get("supportsConfigurationDoneRequest"))
        .and_then(Value::as_bool);
    let supports_terminate = caps
        .and_then(|c| c.get("supportsTerminateRequest"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cap = |k: &str| caps.and_then(|c| c.get(k)).and_then(Value::as_bool) == Some(true);
    let supports_set_variable = cap("supportsSetVariable");
    let supports_variable_paging = cap("supportsVariablePaging");
    wire.set_supports_variable_paging(supports_variable_paging);
    let supports_hot_swap = cap("supportsOttoHotSwap");
    let (supports_read_memory, supports_disassemble) = (
        cap("supportsReadMemoryRequest"),
        cap("supportsDisassembleRequest"),
    );
    let exception_filters: Vec<String> = caps
        .and_then(|c| c.get("exceptionBreakpointFilters"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|f| f.get("filter").and_then(Value::as_str).map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let active_conn = Arc::new(ActiveConnection {
        wire: wire.clone(),
        guard,
        supports_terminate,
        supports_set_variable,
        exception_filters,
        attached: launch_command == "attach",
    });
    *entry.conn.write().unwrap_or_else(|e| e.into_inner()) = Some(active_conn.clone());
    entry.mutate_and_broadcast(|snap| {
        snap.supports_set_variable = supports_set_variable;
        snap.supports_hot_swap = supports_hot_swap;
        snap.supports_read_memory = supports_read_memory;
        snap.supports_disassemble = supports_disassemble;
    });

    let mut launch_rx = wire
        .send_request_nowait(launch_command, Some(launch_args))
        .await?;

    let mut launch_done = false;
    tokio::select! {
        _ = tokio::time::timeout(Duration::from_secs(8), entry.initialized_notify.notified()) => {}
        launch_res = &mut launch_rx => {
            launch_done = true;
            match launch_res {
                Ok(resp) if !resp.success => {
                    let msg = refused_launch(&resp);
                    return Err(Error::Invalid(msg));
                }
                Err(_) => {
                    return Err(Error::Upstream(
                        "DAP adapter closed before initialization completed".into(),
                    ));
                }
                Ok(_) => {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(200),
                        entry.initialized_notify.notified(),
                    )
                    .await;
                }
            }
        }
    }

    sync_all_breakpoints(entry, &active_conn).await?;
    // DAP: `configurationDone` only when the adapter advertises it, as VS Code
    // does (DotRush's monodbg does not, and exits on the request).
    if supports_config_done == Some(true) {
        wire.request("configurationDone", Some(json!({})))
            .await
            .map_err(|err| Error::Invalid(format!("configurationDone failed: {err}")))?;
    }

    if !launch_done {
        if let Ok(launch_res) =
            tokio::time::timeout(Duration::from_millis(60), &mut launch_rx).await
        {
            launch_done = true;
            if let Ok(resp) = launch_res {
                if !resp.success {
                    let msg = refused_launch(&resp);
                    return Err(Error::Invalid(msg));
                }
            }
        }
    }

    entry.mutate_and_broadcast(|snap| {
        if snap.state == IdeDebugState::Starting {
            snap.state = IdeDebugState::Running;
        }
    });

    if !launch_done {
        let sessions_launch = Arc::clone(sessions);
        let entry_launch = entry.clone();
        tokio::spawn(async move {
            if let Ok(resp) = launch_rx.await {
                if !resp.success {
                    let msg = refused_launch(&resp);
                    entry_launch.fail_and_evict(&sessions_launch, msg);
                }
            }
        });
    }

    Ok(())
}

/// Why the target did not launch, with the next step for an outdated tool.
fn refused_launch(resp: &DapResponse) -> String {
    let msg = (resp.refusal()).unwrap_or_else(|| "Debug target launch failed".into());
    outdated_tool_message(&msg).unwrap_or(msg)
}

fn spawn_output_drain(
    entry: Arc<SessionEntry>,
    wire: Arc<DapWireClient>,
    output_ingress: Arc<OutputIngress>,
) {
    tokio::spawn(async move {
        loop {
            let notified = output_ingress.notified();
            let closed = output_ingress.is_closed();
            if !wire.is_retired() {
                output_ingress.drain_into(&entry);
            }
            if closed || wire.is_retired() {
                break;
            }
            notified.await;
        }
    });
}

fn spawn_event_driver(
    sessions: Arc<DashMap<String, Arc<SessionEntry>>>,
    entry: Arc<SessionEntry>,
    wire: Arc<DapWireClient>,
    mut ev_rx: mpsc::UnboundedReceiver<DapEvent>,
    output_ingress: Arc<OutputIngress>,
) {
    tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            if wire.is_retired() {
                break;
            }
            match ev.event.as_str() {
                "initialized" => {
                    entry.initialized_notify.notify_one();
                }
                "__startDebugging__" => on_start_debugging(&entry, wire.clone(), ev),
                "breakpoint" => {
                    if let Some(body) = &ev.body {
                        apply_breakpoint_event(&entry, &wire.bp_ids, body);
                    }
                }
                "continued" => {
                    if !entry.suppress_transient_pause.load(Ordering::SeqCst) {
                        mark_resumed(&entry);
                    }
                }
                "stopped" => {
                    let reason = stop_reason(ev.body.as_ref());
                    if entry.suppress_transient_pause.load(Ordering::SeqCst)
                        && matches!(reason.as_str(), "pause" | "halt" | "interrupt")
                    {
                        entry.halted_notify.notify_waiters();
                        continue;
                    }
                    output_ingress.drain_into(&entry);
                    let stopped_tid = ev
                        .body
                        .as_ref()
                        .and_then(|b| b.get("threadId"))
                        .and_then(Value::as_i64);
                    if let Ok(conn) = entry.active_conn() {
                        if Arc::ptr_eq(&conn.wire, &wire) {
                            handle_stopped_event(&entry, &conn, reason, stopped_tid).await;
                        }
                    }
                }
                "exited" => {
                    output_ingress.drain_into(&entry);
                    let exit_code = ev
                        .body
                        .as_ref()
                        .and_then(|b| b.get("exitCode"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let cat = if exit_code == 0 { "console" } else { "stderr" };
                    entry.append_output(cat, format!("Process exited with code {exit_code}\n"));
                    if let Some(run) = entry
                        .steps
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                    {
                        run.exit_code = Some(exit_code);
                    }
                    let sessions_fallback = Arc::clone(&sessions);
                    let entry_fallback = entry.clone();
                    let wire_fallback = wire.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        if wire_fallback.is_retired()
                            || on_step_end(&sessions_fallback, &entry_fallback, &wire_fallback)
                        {
                            return;
                        }
                        entry_fallback.disconnect_and_kill();
                        if !entry_fallback.is_terminal() {
                            entry_fallback.mark_terminated();
                        }
                        evict_terminated_sessions(&sessions_fallback);
                    });
                }
                "terminated" | "__eof__" => {
                    output_ingress.drain_into(&entry);
                    if on_step_end(&sessions, &entry, &wire) {
                        break;
                    }
                    entry.disconnect_and_kill();
                    if !entry.is_terminal() {
                        entry.mark_terminated();
                    }
                    evict_terminated_sessions(&sessions);
                    if ev.event == "__eof__" {
                        break;
                    }
                }
                _ => {}
            }
        }
    });
}

/// Delve refuses a newer Go ("Version of Delve is too old for Go version 1.25.0
/// (maximum supported version 1.24, …)"): a stable `tool_outdated:go:dap` prefix
/// lets the UI offer "Update Delve" instead of the raw adapter text.
/// A `stopped` event's reason. lldb-dap reports a Pause of an attached process (and any
/// `kill -STOP`) as an `exception` "signal SIGSTOP": a pause, not a crash.
fn stop_reason(body: Option<&Value>) -> String {
    let field = |k: &str| body.and_then(|b| b.get(k)).and_then(Value::as_str);
    match field("reason").unwrap_or("breakpoint") {
        "exception" if field("description") == Some("signal SIGSTOP") => "pause".into(),
        other => other.to_string(),
    }
}

pub(crate) fn outdated_tool_message(msg: &str) -> Option<String> {
    let rest = msg
        .split("Version of Delve is too old for Go version")
        .nth(1)?;
    let go = rest
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_start_matches("go")
        .trim_end_matches(['.', ',']);
    let go = go.splitn(3, '.').take(2).collect::<Vec<_>>().join(".");
    Some(format!(
        "tool_outdated:go:dap — Delve is too old for Go {go}. Update Delve."
    ))
}

#[cfg(test)]
mod outdated_tool_tests {
    #[test]
    fn delve_too_old_maps_to_an_update_action() {
        let raw = "could not launch process: Version of Delve is too old for Go version 1.25.0 (maximum supported version 1.24, suppress this error with --check-go-version=false)";
        assert_eq!(
            super::outdated_tool_message(raw).as_deref(),
            Some("tool_outdated:go:dap — Delve is too old for Go 1.25. Update Delve.")
        );
        assert_eq!(super::outdated_tool_message("exec: no such file"), None);
    }

    /// Delve's real reply: the short text says nothing, the reason is in the body.
    #[test]
    fn a_refused_launch_reads_the_body_and_offers_the_update() {
        let refused = |format: &str| super::DapResponse {
            body: Some(serde_json::json!({"error": {"id": 3000, "format": format}})),
            ..super::DapResponse::err(1, 2, "launch", "Failed to launch")
        };
        assert_eq!(
            super::refused_launch(&refused("Failed to launch: Version of Delve is too old for Go version go1.27.3 (maximum supported version 1.25)")),
            "tool_outdated:go:dap — Delve is too old for Go 1.27. Update Delve."
        );
        assert_eq!(
            super::refused_launch(&refused("Failed to launch: no such file")),
            "Failed to launch: no such file"
        );
    }
}

#[cfg(test)]
mod stop_reason_tests {
    use serde_json::json;

    #[test]
    fn a_sigstop_stop_is_a_pause_and_a_real_exception_stays_one() {
        let lldb_pause =
            json!({ "reason": "exception", "description": "signal SIGSTOP", "threadId": 1 });
        assert_eq!(super::stop_reason(Some(&lldb_pause)), "pause");
        let crash =
            json!({ "reason": "exception", "description": "EXC_BAD_ACCESS (code=1, address=0x0)" });
        assert_eq!(super::stop_reason(Some(&crash)), "exception");
        assert_eq!(
            super::stop_reason(Some(&json!({ "reason": "step" }))),
            "step"
        );
        assert_eq!(super::stop_reason(None), "breakpoint");
    }
}

#[cfg(test)]
mod listen_port_tests {
    use std::collections::BTreeMap;

    use tokio::io::AsyncReadExt;

    use super::super::adapters::{DapAdapterTransport, PICK_PORT};
    use super::super::session::SessionEntry;
    use super::super::DapStartContext;
    use super::connect_adapter_transport;
    use crate::types::{IdeStartDebugReq, IdeTargetSpec};

    /// Serves `hello` to the first client on the port it is given (argv[1], or
    /// a free one it prints dlv-style), after a delay before it listens.
    const SERVER: &str = "import socket, sys, time\n\
        time.sleep(0.4)\n\
        s = socket.socket()\n\
        s.bind(('127.0.0.1', int(sys.argv[1]) if len(sys.argv) > 1 else 0))\n\
        s.listen(1)\n\
        if len(sys.argv) == 1: print('DAP server listening at: 127.0.0.1:%d' % s.getsockname()[1], flush=True)\n\
        c, _ = s.accept()\n\
        c.sendall(b'hello')\n\
        c.recv(1)\n";

    async fn first_bytes(args: Vec<String>) -> String {
        let dir = tempfile::tempdir().unwrap();
        let req = IdeStartDebugReq {
            target: IdeTargetSpec::local(dir.path().to_string_lossy()),
            ..Default::default()
        };
        let meta = ("s1".into(), "t".into(), "cpp".into(), "codelldb".into());
        let entry = SessionEntry::new(1, meta, Vec::new(), req.clone(), DapStartContext::new());
        let transport = DapAdapterTransport::TcpListen {
            command: "python3".into(),
            args: [vec!["-c".to_string(), SERVER.to_string()], args].concat(),
            cwd: dir.path().to_string_lossy().into_owned(),
            env: BTreeMap::new(),
        };
        let ctx = DapStartContext::new();
        let (mut r, _w, _guard) =
            connect_adapter_transport(&entry, "codelldb", transport, &req, &ctx)
                .await
                .unwrap();
        let mut buf = [0u8; 5];
        r.read_exact(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// CodeLLDB prints no port: Otto picks one, passes it and connects once the
    /// adapter listens (it used to wait 15 s for a line and fail).
    #[tokio::test]
    async fn an_adapter_that_prints_no_port_listens_on_the_one_otto_picks() {
        assert_eq!(first_bytes(vec![PICK_PORT.to_string()]).await, "hello");
    }

    /// dlv / js-debug print the port they bound: still read from that line.
    #[tokio::test]
    async fn an_adapter_that_prints_its_port_is_reached_there() {
        assert_eq!(first_bytes(Vec::new()).await, "hello");
    }
}
