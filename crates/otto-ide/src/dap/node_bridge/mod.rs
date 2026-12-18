//! Built-in Node.js / V8 Inspector-to-DAP Bridge (`node --inspect-brk=127.0.0.1:0`).
//!
//! Speaks RFC 6455 loopback WebSocket + Chrome DevTools Protocol (`Debugger.*` and
//! `Runtime.*`) to Node.js on one side and `Content-Length` DAP over an in-memory
//! [`tokio::io::DuplexStream`] on the other, supporting `.js`, `.mjs`, `.cjs`, and `.ts`
//! (`--experimental-strip-types` / `tsx`), symlinked macOS paths (`/var` <-> `/private/var`),
//! conditional/hit-count/logpoint breakpoints, `callFrames`, `Runtime.getProperties`,
//! `Debugger.evaluateOnCallFrame`, stepping, stdout/stderr streaming, and clean teardown.

pub(crate) mod cdp;
mod events;
mod mapped;
mod sourcemap;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use otto_core::Result;
use serde_json::{json, Value};
use tokio::io::{AsyncWrite, DuplexStream};
use tokio::sync::mpsc;

use self::cdp::{
    discover_attach_ws_path, maybe_tunnel_port, spawn_inspected_node, CdpEvent, InspectorWs,
};
use self::events::handle_node_cdp_msg;
use super::wire::{DapMessage, DapReader, DapRequest, DapWriter};
use super::BridgeGuard;
use crate::types::{IdeSshSpec, IdeTargetSpec};

/// Launch/attach parameters for the built-in Node/V8 Inspector-to-DAP bridge.
#[derive(Clone)]
pub struct NodeInspectorBridgeSpec {
    pub node_bin: String,
    pub node_flags: Vec<String>,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    pub attach_port: Option<u16>,
    /// True when attaching to a browser CDP target (URL or `browser`/`chrome` language alias).
    pub is_browser_attach: bool,
}

/// Spawn the built-in Node/V8 Inspector-to-DAP bridge, returning an in-memory
/// [`DuplexStream`] speaking standard `Content-Length` DAP.
pub(crate) async fn spawn_node_inspector_bridge(
    target: &IdeTargetSpec,
    ssh: Option<&IdeSshSpec>,
    spec: NodeInspectorBridgeSpec,
) -> Result<(DuplexStream, Arc<BridgeGuard>)> {
    let guard = BridgeGuard::new();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(String, String)>();

    let requested_url = (spec.program.starts_with("http://")
        || spec.program.starts_with("https://"))
    .then_some(spec.program.as_str());
    let is_browser_attach = spec.is_browser_attach
        || (spec.attach_port.is_some()
            && (requested_url.is_some()
                || spec.program.starts_with("chrome://")
                || spec.program.starts_with("browser://")));

    let (local_port, ws_path) = if let Some(attach_port) = spec.attach_port {
        let port = maybe_tunnel_port(target, ssh, &guard, attach_port).await?;
        let path = discover_attach_ws_path(port, requested_url).await?;
        (port, path)
    } else {
        let (remote_port, path) = spawn_inspected_node(target, ssh, &spec, &guard, &out_tx).await?;
        let port = maybe_tunnel_port(target, ssh, &guard, remote_port).await?;
        (port, path)
    };

    let ws = InspectorWs::connect(local_port, &ws_path).await?;
    let (client_io, server_io) = tokio::io::duplex(65536);
    let guard_for_task = guard.clone();
    let workspace_cwd = spec.cwd.clone();
    tokio::spawn(async move {
        let _ = run_node_bridge_loop(
            server_io,
            ws,
            &mut out_rx,
            guard_for_task,
            workspace_cwd,
            is_browser_attach,
        )
        .await;
    });
    Ok((client_io, guard))
}

pub(super) struct PendingBpBatch {
    pub(super) req_seq: i64,
    pub(super) path: String,
    pub(super) requested_lines: Vec<u32>,
    pub(super) results: Vec<Option<Value>>,
    pub(super) remaining: usize,
}

/// A breakpoint the client set: its 1-based line and the CDP condition built for it.
#[derive(Clone)]
pub(super) struct UserBp {
    pub(super) line: u32,
    pub(super) condition: String,
}

pub(super) struct NodeBridgeState {
    pub(super) workspace_cwd: String,
    pub(super) is_browser_attach: bool,
    pub(super) cdp_id: i64,
    pub(super) pending_cdp: HashMap<i64, (i64, String, String)>,
    pub(super) script_urls: HashMap<String, String>,
    pub(super) bp_ids_by_file: HashMap<String, Vec<String>>,
    /// Maps CDP `breakpointId` -> `(dap_bp_id, orig_path, current_1based_line)`.
    pub(super) bp_meta_by_id: HashMap<String, (i64, String, u32)>,
    pub(super) next_dap_bp_id: i64,
    pub(super) pending_bp_batches: HashMap<i64, PendingBpBatch>,
    pub(super) next_bp_batch_id: i64,
    pub(super) user_bps: HashMap<String, Vec<UserBp>>,
    /// Pre-canonicalized path per `user_bps` key so `Debugger.paused` never runs
    /// synchronous `std::fs::canonicalize` O(B) times on the Tokio reactor.
    pub(super) user_bp_canon: HashMap<String, Option<PathBuf>>,
    /// Node targets: the source map of each script that has one, by CDP `scriptId`.
    pub(super) source_maps: HashMap<String, sourcemap::ScriptMap>,
    /// Paths a loaded script's map names: their breakpoints bind through the map.
    pub(super) mapped_sources: HashSet<String>,
    /// CDP ids of the breakpoints set at mapped positions, by original path.
    pub(super) mapped_bp_ids: HashMap<String, Vec<String>>,
    /// The pause before each source-mapped script is on (asked for), and its CDP id once
    /// V8 answered (see `mapped::sync_instrumentation`).
    pub(super) instr_on: bool,
    pub(super) instr_bp: Option<String>,
    pub(super) initial_brk_skipped: bool,
    /// `configurationDone` arrived, so the debuggee may run.
    pub(super) config_done: bool,
    pub(super) frames: Vec<Value>,
    pub(super) obj_refs: HashMap<i64, String>,
    pub(super) next_var_ref: i64,
}

impl NodeBridgeState {
    fn new(workspace_cwd: String, is_browser_attach: bool) -> Self {
        Self {
            workspace_cwd,
            is_browser_attach,
            cdp_id: 1,
            pending_cdp: HashMap::new(),
            script_urls: HashMap::new(),
            bp_ids_by_file: HashMap::new(),
            bp_meta_by_id: HashMap::new(),
            next_dap_bp_id: 1,
            pending_bp_batches: HashMap::new(),
            next_bp_batch_id: 1,
            user_bps: HashMap::new(),
            user_bp_canon: HashMap::new(),
            source_maps: HashMap::new(),
            mapped_sources: HashSet::new(),
            mapped_bp_ids: HashMap::new(),
            instr_on: false,
            instr_bp: None,
            initial_brk_skipped: false,
            config_done: false,
            frames: Vec::new(),
            obj_refs: HashMap::new(),
            next_var_ref: 1000,
        }
    }

    pub(super) fn alloc_cdp(&mut self) -> i64 {
        let id = self.cdp_id;
        self.cdp_id += 1;
        id
    }

    pub(super) fn alloc_obj_ref(&mut self, object_id: String) -> i64 {
        let r = self.next_var_ref;
        self.next_var_ref += 1;
        self.obj_refs.insert(r, object_id);
        r
    }
}

pub(super) fn file_url_to_path(url: &str) -> Option<String> {
    file_url_to_path_in_cwd(url, "")
}

/// Resolve a CDP script URL (`file:///...`, absolute path, or browser dev-server URL
/// such as `http://localhost:5173/src/App.svelte?t=123` or `webpack:///./src/app.ts`)
/// to a local filesystem path when it maps into `workspace_cwd`.
#[allow(clippy::disallowed_methods)]
pub(crate) fn file_url_to_path_in_cwd(url: &str, workspace_cwd: &str) -> Option<String> {
    if url.is_empty() || url.starts_with("node:") || url.starts_with("chrome-extension:") {
        return None;
    }
    let without_qf = url.split(['?', '#']).next().unwrap_or(url);
    let path = if without_qf
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
    {
        let normalized = format!("file://{}", &without_qf[7..]);
        otto_core::paths::file_uri_to_path(&normalized)?
    } else if without_qf.starts_with('/') {
        std::path::PathBuf::from(without_qf)
    } else if !workspace_cwd.is_empty() {
        let rel = if let Some(rest) = without_qf
            .strip_prefix("http://")
            .or_else(|| without_qf.strip_prefix("https://"))
        {
            let (_, path_part) = rest.split_once('/')?;
            path_part
                .strip_prefix("@fs/")
                .map(|abs| format!("/{abs}"))
                .unwrap_or_else(|| path_part.trim_start_matches('/').to_string())
        } else {
            let rest = without_qf
                .strip_prefix("webpack:///")
                .or_else(|| without_qf.strip_prefix("webpack://"))
                .or_else(|| without_qf.strip_prefix("vite://"))?;
            let trimmed = rest.trim_start_matches('/');
            trimmed
                .strip_prefix("./")
                .or_else(|| trimmed.split_once("/./").map(|(_, r)| r))
                .unwrap_or(trimmed)
                .to_string()
        };
        if rel.is_empty() || rel.contains("..") {
            return None;
        }
        let cand = if rel.starts_with('/') {
            std::path::PathBuf::from(&rel)
        } else {
            Path::new(workspace_cwd).join(&rel)
        };
        if cand.is_file() {
            cand
        } else {
            return None;
        }
    } else {
        return None;
    };
    if let Ok(canon) = std::fs::canonicalize(&path) {
        return Some(canon.to_string_lossy().into_owned());
    }
    Some(path.to_string_lossy().into_owned())
}

fn escape_js_regex(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        if matches!(
            ch,
            '\\' | '.'
                | '+'
                | '*'
                | '?'
                | '('
                | ')'
                | '|'
                | '['
                | ']'
                | '{'
                | '}'
                | '^'
                | '$'
                | '/'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn push_url_alts_for_abs_path(alts: &mut Vec<String>, abs_path: &str) {
    let mut variants = vec![abs_path.to_string()];
    if let Some(tail) = abs_path.strip_prefix("/private/var/") {
        variants.push(format!("/var/{tail}"));
    } else if let Some(tail) = abs_path.strip_prefix("/var/") {
        variants.push(format!("/private/var/{tail}"));
    } else if let Some(tail) = abs_path.strip_prefix("/private/tmp/") {
        variants.push(format!("/tmp/{tail}"));
    } else if let Some(tail) = abs_path.strip_prefix("/tmp/") {
        variants.push(format!("/private/tmp/{tail}"));
    }
    for v in variants {
        let encoded_uri = otto_core::paths::path_to_file_uri(Path::new(&v));
        let enc_pat = format!("^{}(?:[?#].*)?$", escape_js_regex(&encoded_uri));
        if !alts.contains(&enc_pat) {
            alts.push(enc_pat);
        }
        let raw_uri = format!("file://{v}");
        if raw_uri != encoded_uri {
            let raw_uri_pat = format!("^{}(?:[?#].*)?$", escape_js_regex(&raw_uri));
            if !alts.contains(&raw_uri_pat) {
                alts.push(raw_uri_pat);
            }
        }
        let raw_pat = format!("^{}$", escape_js_regex(&v));
        if !alts.contains(&raw_pat) {
            alts.push(raw_pat);
        }
    }
}

pub(crate) fn path_to_url_regex_in_cwd(path: &str, workspace_cwd: &str) -> String {
    let normalized =
        file_url_to_path_in_cwd(path, workspace_cwd).unwrap_or_else(|| path.to_string());
    let canon = std::fs::canonicalize(&normalized)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| normalized.clone());
    let mut alts = Vec::new();
    let is_win_drive = canon.len() >= 3
        && canon.as_bytes()[0].is_ascii_alphabetic()
        && canon.as_bytes()[1] == b':'
        && matches!(canon.as_bytes()[2], b'/' | b'\\');
    if canon.starts_with('/') || is_win_drive {
        push_url_alts_for_abs_path(&mut alts, &canon);
        if canon != normalized && (normalized.starts_with('/') || is_win_drive) {
            push_url_alts_for_abs_path(&mut alts, &normalized);
        }
        // Match browser dev-server URLs (`http://localhost:5173/src/App.svelte?t=...`,
        // `webpack:///./src/app.component.ts`, Vite `/@fs/...`) when path is inside `workspace_cwd`.
        if !workspace_cwd.is_empty() {
            let cwd_canon = std::fs::canonicalize(workspace_cwd)
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| workspace_cwd.to_string());
            if let Ok(rel) = Path::new(&canon).strip_prefix(Path::new(&cwd_canon)) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if !rel_str.is_empty() {
                    let esc = escape_js_regex(&rel_str);
                    alts.push(format!(
                        "(?:https?://[^/]+|webpack://[^/]*/\\.?)/{esc}(?:[?#].*)?$"
                    ));
                }
            }
        }
    } else if let Some(name) = Path::new(&canon).file_name().and_then(|n| n.to_str()) {
        alts.push(format!("[\\\\/]{}(?:[?#].*)?$", escape_js_regex(name)));
    } else {
        alts.push(escape_js_regex(&canon));
    }
    format!("(?:{})", alts.join("|"))
}

fn build_cdp_bp_condition(bp: &Value) -> String {
    let cond = bp
        .get("condition")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let log_msg = bp.get("logMessage").and_then(Value::as_str).unwrap_or("");
    if !log_msg.is_empty() {
        let mut js_tpl = String::new();
        let mut rest = log_msg;
        while let Some(open) = rest.find('{') {
            js_tpl.push_str(&escape_js_template(&rest[..open]));
            if let Some(close) = rest[open + 1..].find('}') {
                let expr = rest[open + 1..open + 1 + close].trim();
                js_tpl.push_str("${");
                js_tpl.push_str(expr);
                js_tpl.push('}');
                rest = &rest[open + 1 + close + 1..];
            } else {
                js_tpl.push_str(&escape_js_template(&rest[open..]));
                rest = "";
                break;
            }
        }
        js_tpl.push_str(&escape_js_template(rest));
        if cond.is_empty() {
            return format!("(console.log(`{js_tpl}`), false)");
        }
        return format!("(({cond}) ? (console.log(`{js_tpl}`), false) : false)");
    }
    cond.to_string()
}

fn escape_js_template(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('`', "\\`")
        .replace("${", "\\${")
}

/// Return whether a breakpoint can honestly be marked verified immediately (BUG-31).
/// In browser attach mode, compiled source files (`.ts`/`.tsx`/`.svelte`/`.vue`) are
/// bundled under different URLs without source-map resolution here, so keep them
/// unverified unless a loaded script URL directly maps to `path`.
#[cfg(test)]
pub(crate) fn is_initial_bp_verified(
    path: &str,
    is_browser_attach: bool,
    script_urls: &HashMap<String, String>,
    workspace_cwd: &str,
) -> bool {
    if !is_browser_attach {
        return true;
    }
    let low = path.to_ascii_lowercase();
    let is_compiled_src = low.ends_with(".ts")
        || low.ends_with(".tsx")
        || low.ends_with(".mts")
        || low.ends_with(".cts")
        || low.ends_with(".svelte")
        || low.ends_with(".vue");
    if !is_compiled_src {
        return true;
    }
    script_urls
        .values()
        .any(|u| file_url_to_path_in_cwd(u, workspace_cwd).is_some_and(|mapped| mapped == path))
}

async fn run_node_bridge_loop(
    server_io: DuplexStream,
    mut ws: InspectorWs,
    out_rx: &mut mpsc::UnboundedReceiver<(String, String)>,
    guard: Arc<BridgeGuard>,
    workspace_cwd: String,
    is_browser_attach: bool,
) -> io::Result<()> {
    let (r, w) = tokio::io::split(server_io);
    let mut dap_rx = DapReader::new(r).into_channel();
    let mut dap_w = DapWriter::new(w);
    let mut st = NodeBridgeState::new(workspace_cwd, is_browser_attach);

    loop {
        tokio::select! {
            Some((cat, text)) = out_rx.recv() => {
                dap_w.send_event("output", Some(json!({ "category": cat, "output": text }))).await?;
            }
            dap_msg = dap_rx.recv() => {
                let Some(DapMessage::Request(req)) = dap_msg.unwrap_or(Ok(None))? else { break; };
                if handle_node_dap_req(&req, &mut st, &mut ws, &mut dap_w, &guard).await? {
                    break;
                }
            }
            cdp_ev = ws.next_event() => {
                while let Ok((cat, text)) = out_rx.try_recv() {
                    dap_w.send_event("output", Some(json!({ "category": cat, "output": text }))).await?;
                }
                let should_terminate = match cdp_ev? {
                    Some(CdpEvent::Ping) => {
                        ws.flush_pongs().await?;
                        false
                    }
                    Some(CdpEvent::Json(msg)) => {
                        ws.flush_pongs().await?;
                        handle_node_cdp_msg(msg, &mut st, &mut ws, &mut dap_w).await?
                    }
                    None => true,
                };
                if should_terminate {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    while let Ok((cat, text)) = out_rx.try_recv() {
                        let _ = dap_w
                            .send_event("output", Some(json!({ "category": cat, "output": text })))
                            .await;
                    }
                    let _ = dap_w.send_event("terminated", Some(json!({}))).await;
                    break;
                }
            }
        }
    }
    guard.kill_all();
    Ok(())
}

async fn handle_node_dap_req<W: AsyncWrite + Unpin>(
    req: &DapRequest,
    st: &mut NodeBridgeState,
    ws: &mut InspectorWs,
    dap_w: &mut DapWriter<W>,
    guard: &BridgeGuard,
) -> io::Result<bool> {
    let args = req.arguments.as_ref();
    match req.command.as_str() {
        "initialize" => {
            dap_w
                .send_response(
                    req.seq,
                    "initialize",
                    Ok(Some(json!({
                        "supportsConfigurationDoneRequest": true,
                        "supportsConditionalBreakpoints": true,
                        "supportsLogPoints": true,
                        "supportsTerminateRequest": true,
                        "supportsEvaluateForHovers": true,
                        "exceptionBreakpointFilters": [
                            { "filter": "uncaught", "label": "Uncaught Exceptions" },
                            { "filter": "all", "label": "All Exceptions" }
                        ]
                    }))),
                )
                .await?;
        }
        "launch" | "attach" => {
            let id1 = st.alloc_cdp();
            ws.send_json(&json!({ "id": id1, "method": "Runtime.enable" }))
                .await?;
            let id2 = st.alloc_cdp();
            ws.send_json(&json!({ "id": id2, "method": "Debugger.enable" }))
                .await?;
            // Announces `NodeRuntime.waitingForDebugger` once Node's main thread really
            // waits (see `events.rs`).
            let id3 = st.alloc_cdp();
            ws.send_json(&json!({ "id": id3, "method": "NodeRuntime.enable" }))
                .await?;
            dap_w
                .send_response(req.seq, &req.command, Ok(Some(json!({}))))
                .await?;
            dap_w.send_event("initialized", Some(json!({}))).await?;
        }
        "setBreakpoints" => {
            handle_node_set_bps(req.seq, args, st, ws, dap_w).await?;
            mapped::sync_instrumentation(st, ws).await?;
        }
        "setExceptionBreakpoints" => {
            let filters = args
                .and_then(|a| a.get("filters"))
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                .unwrap_or_default();
            let mode = if filters.contains(&"all") {
                "all"
            } else if !filters.is_empty() {
                "uncaught"
            } else {
                "none"
            };
            let cid = st.alloc_cdp();
            ws.send_json(&json!({
                "id": cid,
                "method": "Debugger.setPauseOnExceptions",
                "params": { "state": mode }
            }))
            .await?;
            dap_w
                .send_response(req.seq, "setExceptionBreakpoints", Ok(Some(json!({}))))
                .await?;
        }
        "configurationDone" => {
            st.config_done = true;
            let cid = st.alloc_cdp();
            ws.send_json(&json!({ "id": cid, "method": "Runtime.runIfWaitingForDebugger" }))
                .await?;
            dap_w
                .send_response(req.seq, "configurationDone", Ok(Some(json!({}))))
                .await?;
        }
        "threads" => {
            dap_w
                .send_response(
                    req.seq,
                    "threads",
                    Ok(Some(
                        json!({ "threads": [{ "id": 1, "name": "Node.js Main" }] }),
                    )),
                )
                .await?;
        }
        "stackTrace" => {
            let frames_out = build_node_stack_frames(st);
            dap_w
                .send_response(
                    req.seq,
                    "stackTrace",
                    Ok(Some(
                        json!({ "stackFrames": frames_out, "totalFrames": frames_out.len() }),
                    )),
                )
                .await?;
        }
        "scopes" => {
            let fid = args
                .and_then(|a| a.get("frameId"))
                .and_then(Value::as_i64)
                .unwrap_or(1);
            let scopes_out = build_node_scopes(st, (fid.saturating_sub(1)) as usize);
            dap_w
                .send_response(req.seq, "scopes", Ok(Some(json!({ "scopes": scopes_out }))))
                .await?;
        }
        "variables" | "evaluate" => {
            handle_node_inspect_req(req, args, st, ws, dap_w).await?;
        }
        "continue" | "next" | "stepIn" | "stepOut" | "pause" => {
            let cdp_method = match req.command.as_str() {
                "continue" => "Debugger.resume",
                "next" => "Debugger.stepOver",
                "stepIn" => "Debugger.stepInto",
                "stepOut" => "Debugger.stepOut",
                _ => "Debugger.pause",
            };
            let cid = st.alloc_cdp();
            ws.send_json(&json!({ "id": cid, "method": cdp_method }))
                .await?;
            let body = if req.command == "continue" {
                json!({ "allThreadsContinued": true })
            } else {
                json!({})
            };
            dap_w
                .send_response(req.seq, &req.command, Ok(Some(body)))
                .await?;
        }
        "disconnect" | "terminate" => {
            guard.kill_all();
            dap_w
                .send_response(req.seq, &req.command, Ok(Some(json!({}))))
                .await?;
            let _ = dap_w.send_event("terminated", Some(json!({}))).await;
            return Ok(true);
        }
        "setVariable" => {
            dap_w
                .send_response(
                    req.seq,
                    "setVariable",
                    Err("setVariable is not supported by the bundled Node CDP adapter".into()),
                )
                .await?;
        }
        other => {
            dap_w
                .send_response(req.seq, other, Ok(Some(json!({}))))
                .await?;
        }
    }
    Ok(false)
}

async fn handle_node_set_bps<W: AsyncWrite + Unpin>(
    req_seq: i64,
    args: Option<&Value>,
    st: &mut NodeBridgeState,
    ws: &mut InspectorWs,
    dap_w: &mut DapWriter<W>,
) -> io::Result<()> {
    let raw_path = args
        .and_then(|a| a.get("source"))
        .and_then(|s| s.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let decoded_raw = file_url_to_path(raw_path).unwrap_or_else(|| raw_path.to_string());
    let path = std::fs::canonicalize(&decoded_raw)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or(decoded_raw);
    let old_ids = st
        .bp_ids_by_file
        .remove(&path)
        .into_iter()
        .chain(st.mapped_bp_ids.remove(&path))
        .flatten();
    for bid in old_ids.collect::<Vec<_>>() {
        st.bp_meta_by_id.remove(&bid);
        let cid = st.alloc_cdp();
        ws.send_json(&json!({
            "id": cid,
            "method": "Debugger.removeBreakpoint",
            "params": { "breakpointId": bid }
        }))
        .await?;
    }
    let specs: Vec<UserBp> = args
        .and_then(|a| a.get("breakpoints"))
        .and_then(Value::as_array)
        .map(|bps| {
            bps.iter()
                .map(|bp| UserBp {
                    line: bp.get("line").and_then(Value::as_u64).unwrap_or(1) as u32,
                    condition: build_cdp_bp_condition(bp),
                })
                .collect()
        })
        .unwrap_or_default();
    st.user_bps.insert(path.clone(), specs.clone());
    let canon = tokio::fs::canonicalize(&path).await.ok();
    st.user_bp_canon.insert(path.clone(), canon);

    // BUG-31: answer once V8 says where each breakpoint bound, so `verified` reflects real
    // CDP locations. A source a loaded script's map names binds at its mapped positions.
    let batch_id = st.next_bp_batch_id;
    st.next_bp_batch_id += 1;
    let mut batch = PendingBpBatch {
        req_seq,
        path: path.clone(),
        requested_lines: specs.iter().map(|s| s.line).collect(),
        results: vec![None; specs.len()],
        remaining: 0,
    };
    let url_re = path_to_url_regex_in_cwd(&path, &st.workspace_cwd);
    let mapped = !st.is_browser_attach && st.mapped_sources.contains(&path);
    for (idx, sp) in specs.iter().enumerate() {
        let msgs: Vec<(&str, Value)> = if mapped {
            mapped::mapped_targets(st, &path, sp.line)
                .into_iter()
                .map(|(sid, gl, gc)| {
                    let loc = json!({ "scriptId": sid, "lineNumber": gl, "columnNumber": gc });
                    let params = json!({ "location": loc, "condition": sp.condition });
                    (
                        "setBpMapped",
                        json!({ "method": "Debugger.setBreakpoint", "params": params }),
                    )
                })
                .collect()
        } else {
            let params = json!({
                "lineNumber": sp.line.saturating_sub(1),
                "urlRegex": url_re,
                "condition": sp.condition
            });
            vec![(
                "setBpUrl",
                json!({ "method": "Debugger.setBreakpointByUrl", "params": params }),
            )]
        };
        for (kind, mut msg) in msgs {
            let cid = st.alloc_cdp();
            msg["id"] = json!(cid);
            st.pending_cdp
                .insert(cid, (batch_id, kind.into(), format!("{idx}:{path}")));
            ws.send_json(&msg).await?;
            batch.remaining += 1;
        }
    }
    if batch.remaining == 0 {
        return finish_bp_batch(dap_w, batch).await;
    }
    st.pending_bp_batches.insert(batch_id, batch);
    Ok(())
}

/// Answer a `setBreakpoints` once every CDP reply of its batch arrived; a breakpoint
/// nothing bound is `verified: false`.
pub(super) async fn finish_bp_batch<W: AsyncWrite + Unpin>(
    dap_w: &mut DapWriter<W>,
    batch: PendingBpBatch,
) -> io::Result<()> {
    let out: Vec<Value> = batch
        .results
        .into_iter()
        .enumerate()
        .map(|(i, v)| {
            v.unwrap_or_else(|| {
                let line = batch.requested_lines.get(i).copied().unwrap_or(1);
                json!({
                    "verified": false,
                    "line": line,
                    "source": { "path": batch.path },
                    "message": "No code on this line in the loaded script"
                })
            })
        })
        .collect();
    dap_w
        .send_response(
            batch.req_seq,
            "setBreakpoints",
            Ok(Some(json!({ "breakpoints": out }))),
        )
        .await?;
    Ok(())
}

fn build_node_stack_frames(st: &NodeBridgeState) -> Vec<Value> {
    st.frames
        .iter()
        .enumerate()
        .map(|(idx, cf)| {
            let name = cf
                .get("functionName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("(anonymous)");
            let (path, line, col) = mapped::frame_position(st, cf);
            json!({
                "id": (idx + 1) as i64,
                "name": name,
                "source": path.map(|p| json!({ "path": p })),
                "line": line,
                "column": col
            })
        })
        .collect()
}

fn build_node_scopes(st: &mut NodeBridgeState, frame_idx: usize) -> Vec<Value> {
    let mut scopes_out = Vec::new();
    let Some(chain) = st
        .frames
        .get(frame_idx)
        .and_then(|cf| cf.get("scopeChain"))
        .and_then(Value::as_array)
        .cloned()
    else {
        return scopes_out;
    };
    for sc in chain {
        let stype = sc.get("type").and_then(Value::as_str).unwrap_or("local");
        if stype == "global" {
            continue;
        }
        if let Some(oid) = sc
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str)
        {
            let vref = st.alloc_obj_ref(oid.to_string());
            let title = match stype {
                "local" => "Locals",
                "block" => "Block",
                "closure" => "Closure",
                "module" | "script" => "Module",
                other => other,
            };
            scopes_out.push(json!({
                "name": title,
                "variablesReference": vref,
                "expensive": false
            }));
        }
    }
    scopes_out
}

async fn handle_node_inspect_req<W: AsyncWrite + Unpin>(
    req: &DapRequest,
    args: Option<&Value>,
    st: &mut NodeBridgeState,
    ws: &mut InspectorWs,
    dap_w: &mut DapWriter<W>,
) -> io::Result<()> {
    if req.command == "variables" {
        let vref = args
            .and_then(|a| a.get("variablesReference"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if let Some(oid) = st.obj_refs.get(&vref).cloned() {
            let cid = st.alloc_cdp();
            st.pending_cdp
                .insert(cid, (req.seq, "variables".into(), String::new()));
            ws.send_json(&json!({
                "id": cid,
                "method": "Runtime.getProperties",
                "params": { "objectId": oid, "ownProperties": true, "generatePreview": true }
            }))
            .await?;
        } else {
            dap_w
                .send_response(req.seq, "variables", Ok(Some(json!({ "variables": [] }))))
                .await?;
        }
        return Ok(());
    }

    let expr = args
        .and_then(|a| a.get("expression"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let fid = args
        .and_then(|a| a.get("frameId"))
        .and_then(Value::as_i64)
        .unwrap_or(1);
    let idx = (fid.saturating_sub(1)) as usize;
    let cid = st.alloc_cdp();
    st.pending_cdp
        .insert(cid, (req.seq, "evaluate".into(), String::new()));
    if let Some(cf_id) = st
        .frames
        .get(idx)
        .and_then(|f| f.get("callFrameId"))
        .and_then(Value::as_str)
    {
        ws.send_json(&json!({
            "id": cid,
            "method": "Debugger.evaluateOnCallFrame",
            "params": { "callFrameId": cf_id, "expression": expr, "generatePreview": true }
        }))
        .await
    } else {
        ws.send_json(&json!({
            "id": cid,
            "method": "Runtime.evaluate",
            "params": { "expression": expr, "generatePreview": true }
        }))
        .await
    }
}
