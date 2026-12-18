//! Variable expansion, scope loading, restart/teardown helpers, and IntelliJ-style
//! inline ghost variable value computation for [`super::session::DapManager`].

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::future::join_all;

use otto_core::{Error, Result};
use regex::Regex;
use serde_json::{json, Value};

use super::adapters::display_target_path;
use super::read_target_file_for_inline;
use super::session::{ActiveConnection, DapManager, DapWireClient, SessionEntry};
use super::session_steps::{install_plan, start_next_step};
use super::session_transport::boot_session_connection;
use crate::types::{
    IdeDebugEvaluateReq, IdeDebugEvaluateResp, IdeDebugSessionSnapshot, IdeDebugSetVariableReq,
    IdeDebugSetVariableResp, IdeDebugState, IdeInlineValue, IdeScope, IdeStartDebugReq,
    IdeTargetKind, IdeVariable,
};

pub(super) async fn fetch_variables(
    wire: &DapWireClient,
    variables_reference: i64,
    supports_variable_paging: bool,
) -> Result<Vec<IdeVariable>> {
    let mut args = json!({ "variablesReference": variables_reference });
    if supports_variable_paging {
        args["start"] = json!(0);
        args["count"] = json!(200);
    }
    let mut resp = wire.request("variables", Some(args)).await?;
    let arr = resp
        .body
        .as_mut()
        .and_then(|b| b.get_mut("variables"))
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .unwrap_or_default();
    Ok(arr
        .into_iter()
        .take(200)
        .filter_map(|mut v| {
            let obj = v.as_object_mut()?;
            let name = match obj.get_mut("name").map(Value::take) {
                Some(Value::String(s)) => s,
                _ => return None,
            };
            let value = match obj.get_mut("value").map(Value::take) {
                Some(Value::String(s)) => s,
                _ => String::new(),
            };
            let var_type = match obj.get_mut("type").map(Value::take) {
                Some(Value::String(s)) => Some(s),
                _ => None,
            };
            let variables_reference = obj
                .get("variablesReference")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let indexed_variables = obj
                .get("indexedVariables")
                .and_then(Value::as_u64)
                .map(|n| n as usize);
            let memory_reference = match obj.get_mut("memoryReference").map(Value::take) {
                Some(Value::String(s)) => Some(s),
                _ => None,
            };
            Some(IdeVariable {
                name,
                value,
                var_type,
                variables_reference,
                indexed_variables,
                memory_reference,
            })
        })
        .collect())
}

pub(super) fn try_cached_ssh_inline_values(
    entry: &SessionEntry,
    paused_path: &str,
    paused_line: u32,
    scopes: &[IdeScope],
) -> Option<Vec<IdeInlineValue>> {
    entry
        .get_cached_source(paused_path, None)
        .map(|src| compute_inline_values(&src, paused_line, scopes))
}

pub(super) async fn load_and_compute_inline_values(
    entry: &SessionEntry,
    paused_path: Option<&str>,
    paused_line: u32,
    scopes: &[IdeScope],
) -> Vec<IdeInlineValue> {
    let Some(path) = paused_path.filter(|p| !p.is_empty()) else {
        return Vec::new();
    };
    let rev = entry.source_revision();
    let (target, ssh, caller_is_root) = {
        let req = entry.orig_req.read().unwrap_or_else(|e| e.into_inner());
        let ctx = entry.orig_ctx.read().unwrap_or_else(|e| e.into_inner());
        (req.target.clone(), ctx.ssh.clone(), ctx.caller_is_root)
    };
    if ssh.is_none() && target.kind == IdeTargetKind::Local {
        let local_path = if std::path::Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            PathBuf::from(&target.root).join(path)
        };
        if let Ok(meta) = tokio::fs::metadata(&local_path).await {
            let stamp = (meta.modified().ok(), meta.len());
            if let Some(cached_src) = entry.get_cached_source(path, Some(stamp)) {
                return compute_inline_values(&cached_src, paused_line, scopes);
            }
            let Some(source) =
                read_target_file_for_inline(&target, None, path, caller_is_root).await
            else {
                return Vec::new();
            };
            let arc_src = Arc::new(source);
            entry.insert_cached_source(path.to_string(), rev, Some(stamp), Arc::clone(&arc_src));
            return compute_inline_values(&arc_src, paused_line, scopes);
        }
        return Vec::new();
    }
    if let Some(cached_src) = entry.get_cached_source(path, None) {
        return compute_inline_values(&cached_src, paused_line, scopes);
    }
    let Some(source) =
        read_target_file_for_inline(&target, ssh.as_ref(), path, caller_is_root).await
    else {
        return Vec::new();
    };
    let arc_src = Arc::new(source);
    entry.insert_cached_source(path.to_string(), rev, None, Arc::clone(&arc_src));
    compute_inline_values(&arc_src, paused_line, scopes)
}

/// Match scope variable identifiers against lines near `paused_line` to produce
/// IntelliJ/GoLand-style inline ghost variable values for the editor.
pub fn compute_inline_values(
    source_text: &str,
    paused_line: u32,
    scopes: &[IdeScope],
) -> Vec<IdeInlineValue> {
    let mut vars_by_name: HashMap<&str, String> = HashMap::new();
    for scope in scopes {
        for var in &scope.variables {
            let name = var.name.trim();
            if name.is_empty() || name.starts_with('_') {
                continue;
            }
            vars_by_name.entry(name).or_insert_with(|| {
                let single_line = var.value.lines().next().unwrap_or("").trim();
                if single_line.chars().count() > 64 {
                    let head: String = single_line.chars().take(61).collect();
                    format!("{head}…")
                } else {
                    single_line.to_string()
                }
            });
        }
    }
    if vars_by_name.is_empty() || paused_line == 0 {
        return Vec::new();
    }

    // Up to 25 lines back, but never above the paused function's own header: a function
    // above with the same local names must not show this frame's values.
    static FN_HEADER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^\s*(?:(?:pub(?:\([^)]*\))?|async|unsafe|export|static|const)\s+)*(?:func|def|fn|function)\b",
            r"|^\s*(?:(?:public|private|protected|static|final|synchronized|abstract)\s+)+[\w<>\[\],.? ]+\s+\w+\s*\(",
        ))
        .expect("valid static regex")
    });
    let fn_header = &*FN_HEADER;
    let end_line = paused_line as usize;
    let window_start = paused_line.saturating_sub(25).max(1) as usize;
    let start_line = source_text
        .lines()
        .enumerate()
        .take(end_line)
        .skip(window_start - 1)
        .filter(|(_, l)| fn_header.is_match(l))
        .last()
        .map_or(window_start, |(idx, _)| idx + 1);
    let mut out = Vec::new();
    let mut seen_on_line = BTreeSet::new();

    for (idx, raw_line) in source_text.lines().enumerate() {
        let line_no = idx + 1;
        if line_no < start_line || line_no > end_line {
            continue;
        }
        let trimmed = raw_line.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with('#') || trimmed.starts_with("/*") {
            continue;
        }
        let code_part = raw_line.split("//").next().unwrap_or(raw_line);
        seen_on_line.clear();
        for tok in code_part.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
            if tok.is_empty() || seen_on_line.len() >= 4 || seen_on_line.contains(tok) {
                continue;
            }
            if let Some(val) = vars_by_name.get(tok) {
                seen_on_line.insert(tok.to_string());
                out.push(IdeInlineValue {
                    line: line_no as u32,
                    name: tok.to_string(),
                    value: val.clone(),
                });
            }
        }
    }
    out
}

pub(super) async fn fetch_scopes_with_variables(
    wire: &DapWireClient,
    frame_id: i64,
    supports_variable_paging: bool,
) -> Result<Vec<IdeScope>> {
    let mut resp = wire
        .request("scopes", Some(json!({ "frameId": frame_id })))
        .await?;
    let arr = resp
        .body
        .as_mut()
        .and_then(|b| b.get_mut("scopes"))
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .unwrap_or_default();
    let futs = arr.into_iter().take(4).map(|mut sc| async move {
        let (name, vref, expensive) = if let Some(obj) = sc.as_object_mut() {
            let name = match obj.get_mut("name").map(Value::take) {
                Some(Value::String(s)) => s,
                _ => "Locals".to_string(),
            };
            let vref = obj
                .get("variablesReference")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let expensive = obj
                .get("expensive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            (name, vref, expensive)
        } else {
            ("Locals".to_string(), 0, false)
        };
        let variables = if vref > 0 && !expensive {
            fetch_variables(wire, vref, supports_variable_paging)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        IdeScope {
            name,
            variables_reference: vref,
            variables,
        }
    });
    Ok(join_all(futs).await)
}

impl DapManager {
    pub(super) async fn restart_entry(
        &self,
        entry: &Arc<SessionEntry>,
    ) -> Result<IdeDebugSessionSnapshot> {
        use futures_util::FutureExt;

        let my_gen = entry.bump_generation();
        entry.restarting.store(true, Ordering::SeqCst);
        teardown_connection(entry).await;
        let lifecycle_guard = entry.lifecycle_lock.lock().await;
        if entry.boot_generation.load(Ordering::SeqCst) != my_gen {
            entry.restarting.store(false, Ordering::SeqCst);
            return Ok(entry.read_snapshot());
        }
        entry.bump_source_revision();
        tokio::task::yield_now().await;

        if let Ok(mut rtc) = entry.temp_run_to_cursor.lock() {
            *rtc = None;
        }
        entry
            .suppress_transient_pause
            .store(false, Ordering::SeqCst);
        let _ = entry.initialized_notify.notified().now_or_never();
        let _ = entry.halted_notify.notified().now_or_never();

        let (mut orig_req, mut orig_ctx) = {
            let mut r = entry
                .orig_req
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            r.breakpoints = entry.read_snapshot().breakpoints;
            let c = entry
                .orig_ctx
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            (r, c)
        };
        if orig_ctx.netbridge.is_none() {
            if let Some(ref dormant) = orig_ctx.dormant_netbridge {
                if let Some(reacquired) = dormant.reacquire().await {
                    orig_ctx.netbridge = Some(Arc::clone(&reacquired));
                    entry
                        .orig_ctx
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .netbridge = Some(reacquired);
                }
            }
        }
        for bp in &mut orig_req.breakpoints {
            bp.path = display_target_path(&orig_req.target, &bp.path);
        }
        entry.mutate_and_broadcast(|snap| {
            snap.config_id = orig_req.config_id.clone();
            snap.launch = Some(orig_req.launch.clone());
            snap.state = IdeDebugState::Starting;
            snap.stopped_reason = None;
            snap.paused_file = None;
            snap.paused_line = None;
            snap.selected_frame_file = None;
            snap.selected_frame_line = None;
            snap.threads.clear();
            snap.stack_frames.clear();
            snap.scopes.clear();
            snap.inline_values.clear();
            snap.error = None;
            snap.error_kind = None;
            snap.error_ecosystem = None;
            snap.steps.clear();
            snap.current_step = None;
        });
        *entry.steps.lock().unwrap_or_else(|e| e.into_inner()) = None;
        entry.restarting.store(false, Ordering::SeqCst);
        drop(lifecycle_guard);

        // A Debug All run restarts from step 1 with a fresh plan (and build).
        let plan = self.resolver.plan(&orig_req, &orig_ctx);
        let Some(plan) = entry.unless_superseded(my_gen, plan).await else {
            return Ok(entry.read_snapshot());
        };
        match plan {
            Ok(Some(plan)) => {
                let _guard = entry.lifecycle_lock.lock().await;
                if entry.boot_generation.load(Ordering::SeqCst) == my_gen && !entry.is_terminal() {
                    install_plan(entry, Arc::clone(&self.resolver), plan);
                    start_next_step(&self.sessions, entry, my_gen).await;
                }
                return Ok(entry.read_snapshot());
            }
            Ok(None) => {}
            Err(err) => {
                let _guard = entry.lifecycle_lock.lock().await;
                if entry.boot_generation.load(Ordering::SeqCst) == my_gen && !entry.is_terminal() {
                    entry.fail_start(&self.sessions, &err);
                }
                return Err(err);
            }
        }
        let resolve = self.resolver.resolve(&orig_req, &orig_ctx);
        let Some(resolved) = entry.unless_superseded(my_gen, resolve).await else {
            return Ok(entry.read_snapshot());
        };
        let resolved = match resolved {
            Ok(res) => res,
            Err(err) => {
                let _guard = entry.lifecycle_lock.lock().await;
                if entry.boot_generation.load(Ordering::SeqCst) == my_gen && !entry.is_terminal() {
                    entry.fail_start(&self.sessions, &err);
                }
                return Err(err);
            }
        };
        let _guard = entry.lifecycle_lock.lock().await;
        if entry.boot_generation.load(Ordering::SeqCst) != my_gen || entry.is_terminal() {
            return Ok(entry.read_snapshot());
        }
        for item in &resolved.initial_output {
            entry.append_output(&item.category, item.text.clone());
        }
        entry.mutate_and_broadcast(|snap| {
            snap.language = resolved.language.clone();
            snap.adapter = resolved.adapter_name.clone();
            snap.config_id = orig_req.config_id.clone();
            snap.launch = Some(orig_req.launch.clone());
        });
        let boot = boot_session_connection(&self.sessions, entry, resolved, &orig_req, &orig_ctx);
        if let Some(Err(err)) = entry.unless_superseded(my_gen, boot).await {
            if entry.boot_generation.load(Ordering::SeqCst) == my_gen && !entry.is_terminal() {
                entry.fail_start(&self.sessions, &err);
            }
            return Err(err);
        }
        Ok(entry.read_snapshot())
    }

    /// Expand child properties/elements of a compound variable (`variablesReference > 0`).
    pub async fn expand_variables(
        &self,
        id: &str,
        variables_reference: i64,
    ) -> Result<Vec<IdeVariable>> {
        if variables_reference <= 0 {
            return Ok(Vec::new());
        }
        let conn = self.get_entry(id)?.active_conn()?;
        fetch_variables(
            &conn.wire,
            variables_reference,
            conn.wire.supports_variable_paging(),
        )
        .await
    }

    /// Evaluate an expression in the active (or specified) stack frame.
    pub async fn evaluate(
        &self,
        id: &str,
        req: IdeDebugEvaluateReq,
    ) -> Result<IdeDebugEvaluateResp> {
        if req.expression.trim().is_empty() {
            return Err(Error::Invalid("expression must not be empty".into()));
        }
        let entry = self.get_entry(id)?;
        let conn = entry.active_conn()?;
        let frame_id = req
            .frame_id
            .or_else(|| entry.read_snapshot().active_frame_id);
        let context = req.context.unwrap_or_else(|| "repl".to_string());
        let mut args = json!({ "expression": req.expression, "context": context });
        if let Some(fid) = frame_id {
            args["frameId"] = json!(fid);
        }
        let resp = conn.wire.request("evaluate", Some(args)).await?;
        let body = resp.body.unwrap_or_else(|| json!({}));
        Ok(IdeDebugEvaluateResp {
            result: body
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            var_type: body.get("type").and_then(Value::as_str).map(String::from),
            variables_reference: body
                .get("variablesReference")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            memory_reference: body
                .get("memoryReference")
                .and_then(Value::as_str)
                .map(String::from),
        })
    }

    /// Mutate a variable's value in the paused debuggee via DAP `setVariable` and refresh
    /// the active frame's scopes + inline ghost values.
    pub async fn set_variable(
        &self,
        id: &str,
        req: IdeDebugSetVariableReq,
    ) -> Result<IdeDebugSetVariableResp> {
        let name = req.name.trim();
        if req.variables_reference <= 0 || name.is_empty() {
            return Err(Error::Invalid(
                "variables_reference (> 0) and non-empty variable name are required".into(),
            ));
        }
        let entry = self.get_entry(id)?;
        let conn = entry.active_conn()?;
        if !conn.supports_set_variable {
            return Err(Error::Invalid(
                "debug adapter does not support setVariable".into(),
            ));
        }
        let resp = conn
            .wire
            .request(
                "setVariable",
                Some(json!({
                    "variablesReference": req.variables_reference,
                    "name": name,
                    "value": req.value,
                })),
            )
            .await?;
        let body = resp.body.unwrap_or_else(|| json!({}));
        let updated_value = body
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                Error::Upstream(
                    "debug adapter did not return an updated value for setVariable".into(),
                )
            })?
            .to_string();
        let out = IdeDebugSetVariableResp {
            value: updated_value,
            var_type: body.get("type").and_then(Value::as_str).map(String::from),
            variables_reference: body
                .get("variablesReference")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        };
        let snap = entry.read_snapshot();
        if let Some(fid) = snap.active_frame_id {
            if let Ok(scopes) =
                fetch_scopes_with_variables(&conn.wire, fid, conn.wire.supports_variable_paging())
                    .await
            {
                let inline = match (
                    snap.selected_frame_file.as_deref(),
                    snap.selected_frame_line,
                ) {
                    (Some(p), Some(ln)) => {
                        load_and_compute_inline_values(&entry, Some(p), ln, &scopes).await
                    }
                    _ => Vec::new(),
                };
                entry.mutate_and_broadcast(|s| {
                    s.scopes = scopes;
                    s.inline_values = inline;
                });
            }
        }
        Ok(out)
    }
}

pub(super) fn build_session_title(req: &IdeStartDebugReq, adapter: &str) -> String {
    if req
        .launch
        .program
        .trim()
        .eq_ignore_ascii_case("unity://editor")
    {
        return "Attach to Unity Editor".into();
    }
    if let Some(tname) = req.launch.test_name.as_deref().filter(|s| !s.is_empty()) {
        return format!("Debug {tname} ({adapter})");
    }
    let prog_label = std::path::Path::new(&req.launch.program)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&req.language);
    // An npm script (the toolbar names it) says which script, not `package.json`.
    if prog_label.eq_ignore_ascii_case("package.json") {
        if let Some(script) = req
            .launch
            .env
            .get("OTTO_NPM_SCRIPT")
            .filter(|s| !s.is_empty())
        {
            return format!("Debug npm run {script} ({adapter})");
        }
    }
    format!("Debug {prog_label} ({adapter})")
}

pub(super) fn mark_resumed(entry: &SessionEntry) {
    if entry.is_terminal() {
        return;
    }
    entry.mutate_and_broadcast(|snap| {
        if matches!(snap.state, IdeDebugState::Terminated | IdeDebugState::Error) {
            return;
        }
        snap.state = IdeDebugState::Running;
        snap.stopped_reason = None;
        snap.paused_file = None;
        snap.paused_line = None;
        snap.selected_frame_file = None;
        snap.selected_frame_line = None;
        snap.inline_values.clear();
    });
}

async fn teardown_connection(entry: &SessionEntry) {
    // js-debug ends its child targets (and their browser) with the session.
    entry.targets.clear();
    let old = entry.conn.write().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(conn) = old {
        teardown_conn(&conn).await;
    }
}

/// End one adapter connection: a launched debuggee is terminated, an attached
/// one detached; then Otto's own processes for it are killed.
pub(super) async fn teardown_conn(conn: &ActiveConnection) {
    conn.wire.retire();
    if conn.supports_terminate && !conn.attached {
        let _ = tokio::time::timeout(
            Duration::from_millis(800),
            conn.wire.request("terminate", Some(json!({}))),
        )
        .await;
    }
    let _ = tokio::time::timeout(
        Duration::from_millis(900),
        conn.wire.request(
            "disconnect",
            Some(json!({ "terminateDebuggee": !conn.attached })),
        ),
    )
    .await;
    conn.wire.abort_pending();
    conn.guard.kill_all();
}

pub(super) async fn stop_entry(entry: &SessionEntry) {
    // Superseding the generation cancels a boot in flight (its build is killed
    // and it lets go of the lifecycle lock), so the lock below is not held for
    // the length of a compile or an adapter timeout.
    entry.bump_generation();
    teardown_connection(entry).await;
    let _guard = entry.lifecycle_lock.lock().await;
    teardown_connection(entry).await;
    entry.mark_terminated();
}

/// How long Kill waits for the adapter's `disconnect` before killing its processes.
const KILL_DISCONNECT: Duration = Duration::from_millis(250);

/// Kill (Stop pressed twice): no graceful `terminate`, a short `disconnect` that ends
/// the debuggee, then the session's processes are killed. It never waits on the
/// lifecycle lock: a boot in flight is cancelled, and a Stop already tearing the
/// connection down ends it within its own bounded timeouts.
pub(super) async fn kill_entry(entry: &SessionEntry) {
    entry.bump_generation();
    entry.targets.clear();
    let conn = entry.conn.write().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(conn) = conn {
        conn.wire.retire();
        let args = json!({ "terminateDebuggee": !conn.attached });
        let _ = tokio::time::timeout(KILL_DISCONNECT, conn.wire.request("disconnect", Some(args)))
            .await;
        conn.shutdown_immediately();
    }
    entry.mark_terminated();
}

/// Graceful `terminate`/`disconnect` allowed per session on daemon shutdown.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(1200);
/// How long shutdown waits for a cancelled boot to let go of the session.
const SHUTDOWN_BOOT_UNWIND: Duration = Duration::from_millis(500);

/// Daemon-shutdown stop: bounded, and it never waits indefinitely on the
/// lifecycle lock. Whatever is left is killed outright.
pub(super) async fn shutdown_entry(entry: &SessionEntry) {
    entry.bump_generation();
    let _ = tokio::time::timeout(SHUTDOWN_GRACE, teardown_connection(entry)).await;
    force_disconnect(entry);
    // A boot that was mid-handshake may have attached a connection before it
    // saw the cancel; once it lets go of the lock, sweep again.
    let _guard = tokio::time::timeout(SHUTDOWN_BOOT_UNWIND, entry.lifecycle_lock.lock()).await;
    force_disconnect(entry);
    entry.mark_terminated();
}

fn force_disconnect(entry: &SessionEntry) {
    entry.targets.clear();
    let conn = entry.conn.write().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(conn) = conn {
        conn.shutdown_immediately();
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn an_npm_script_session_is_titled_by_its_script() {
        let mut req = IdeStartDebugReq {
            language: "javascript".into(),
            ..Default::default()
        };
        req.launch.program = "/ws/web/package.json".into();
        req.launch
            .env
            .insert("OTTO_NPM_SCRIPT".into(), "start".into());
        assert_eq!(
            build_session_title(&req, "node-inspector"),
            "Debug npm run start (node-inspector)"
        );
        req.launch.program = "/ws/web/server.ts".into();
        assert_eq!(
            build_session_title(&req, "node-inspector"),
            "Debug server.ts (node-inspector)"
        );
    }
}

#[cfg(test)]
mod paging_tests {
    use super::*;
    use crate::dap::wire::{DapMessage, DapReader, DapWriter};
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn fetch_variables_requests_paging_only_when_supported_and_caps_at_200() {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (cr, cw) = tokio::io::split(client_io);
        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
        let wire = DapWireClient::spawn(Box::new(cr), Box::new(cw), ev_tx);

        let recorded_args = Arc::new(std::sync::Mutex::new(Vec::<Option<Value>>::new()));
        let rec = Arc::clone(&recorded_args);
        let srv = tokio::spawn(async move {
            let (sr, sw) = tokio::io::split(server_io);
            let mut r = DapReader::new(sr);
            let mut w = DapWriter::new(sw);
            while let Ok(Some(DapMessage::Request(req))) = r.next_message().await {
                rec.lock().unwrap().push(req.arguments.clone());
                let vars: Vec<Value> = (0..250)
                    .map(|i| {
                        json!({
                            "name": format!("v{i}"),
                            "value": format!("{i}"),
                            "type": "int",
                            "variablesReference": 0
                        })
                    })
                    .collect();
                w.send_response(
                    req.seq,
                    &req.command,
                    Ok(Some(json!({ "variables": vars }))),
                )
                .await
                .unwrap();
            }
        });

        let paged = fetch_variables(&wire, 42, true).await.unwrap();
        assert_eq!(paged.len(), 200);
        assert_eq!(paged[0].name, "v0");
        assert_eq!(paged[199].name, "v199");

        let unpaged = fetch_variables(&wire, 42, false).await.unwrap();
        assert_eq!(unpaged.len(), 200);

        wire.retire();
        drop(wire);
        // The reader task owns an `Arc` of the wire (and so the client write
        // half) until the server side closes, and the server loop only ends on
        // client EOF: awaiting it would deadlock. Both replies are in; abort.
        srv.abort();
        let _ = srv.await;

        let calls = recorded_args.lock().unwrap();
        assert_eq!(calls.len(), 2);
        let first = calls[0].as_ref().unwrap();
        assert_eq!(first["variablesReference"], 42);
        assert_eq!(first["start"], 0);
        assert_eq!(first["count"], 200);
        let second = calls[1].as_ref().unwrap();
        assert_eq!(second["variablesReference"], 42);
        assert!(second.get("start").is_none());
        assert!(second.get("count").is_none());
    }
}
