//! Direct Binary JDWP-to-DAP Bridge (`java -agentlib:jdwp=transport=dt_socket,server=y,suspend=y`).
//!
//! Connects directly to the JVM's binary JDWP loopback socket without `jdb`, supporting
//! single `.java` files, Maven, Gradle, and multi-repo workspaces (`service-app` + `toolkit`),
//! pre-launch & live mid-run breakpoints, `ClassPrepare` deferred binding, stack frames,
//! local variables + `this` + object/array child expansion, expression evaluation, stepping,
//! stdout/stderr streaming, and clean process teardown.

pub(crate) mod hotswap;
pub(crate) mod jdwp;

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use otto_core::{Error, Result};
use otto_ssh::SshTunnel;
use serde_json::{json, Value};
use tokio::io::{AsyncWrite, DuplexStream};
use tokio::sync::mpsc;

use self::jdwp::{
    JdwpBuf, JdwpClient, JdwpCursor, JdwpEvent, JdwpLocation, EVENT_BREAKPOINT,
    EVENT_CLASS_PREPARE, EVENT_SINGLE_STEP, STEP_DEPTH_INTO, STEP_DEPTH_OUT, STEP_DEPTH_OVER,
    SUSPEND_ALL,
};
use super::wire::{DapMessage, DapReader, DapRequest, DapWriter};
use super::{spawn_target_process, ssh_tunnel_config, BridgeGuard};
use crate::types::{IdeSshSpec, IdeTargetKind, IdeTargetSpec};

/// Launch/attach parameters for the built-in binary JDWP-to-DAP bridge.
#[derive(Clone)]
pub struct JavaJdwpBridgeSpec {
    pub java_bin: String,
    pub jvm_flags: Vec<String>,
    pub classpath: String,
    pub main_class: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    pub attach_port: Option<u16>,
    pub source_roots: Vec<String>,
    pub source_map: HashMap<String, String>,
    /// The build that started the JVM this attaches to (Kotest Debug): its output goes to
    /// the console and it lives as long as the session.
    pub companion: Option<Arc<BridgeGuard>>,
    /// How the Debug start built the program, so "Apply code changes" can build it again
    /// (`None`: an attach or a build Otto did not run; HotSwap is not offered).
    pub hot_swap: Option<Box<hotswap::JavaRebuild>>,
}

/// Infer the fully qualified Java or Kotlin JVM class name for `path`.
///
/// For Kotlin `.kt` files:
/// - Respects `@file:JvmName("Custom")` when present.
/// - Top-level `fun main` (without a class matching the file stem) resolves to `<pkg>.<Stem>Kt`.
/// - Package statements in Kotlin do not require a trailing `;`.
pub(crate) async fn infer_java_fqcn(target: &IdeTargetSpec, path: &str) -> String {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Main");
    let is_kt = path.ends_with(".kt") || path.ends_with(".kts");
    if target.kind == IdeTargetKind::Local {
        if let Ok(txt) = tokio::fs::read_to_string(path).await {
            let pkg = txt.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("package ")
                    .map(|r| r.trim_end_matches(';').trim().to_string())
            });
            let cls = if is_kt {
                infer_kotlin_class_stem(stem, &txt)
            } else {
                stem.to_string()
            };
            if let Some(p) = pkg.filter(|p| !p.is_empty()) {
                return format!("{p}.{cls}");
            }
            return cls;
        }
    }
    for marker in [
        "/src/main/java/",
        "/src/test/java/",
        "/src/main/kotlin/",
        "/src/test/kotlin/",
        "/src/",
    ] {
        if let Some((_, rel)) = path.split_once(marker) {
            let without_ext = rel
                .strip_suffix(".java")
                .or_else(|| rel.strip_suffix(".kt"))
                .or_else(|| rel.strip_suffix(".kts"))
                .unwrap_or(rel);
            let dotted = without_ext.replace('/', ".");
            if !dotted.is_empty() {
                return dotted;
            }
        }
    }
    stem.to_string()
}

pub(crate) fn infer_kotlin_class_stem(file_stem: &str, src: &str) -> String {
    // Check `@file:JvmName("CustomMain")`
    for line in src.lines().take(24) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("@file:JvmName(") {
            if let Some(inner) = rest.strip_suffix(')') {
                let unquoted = inner.trim().trim_matches('"');
                if !unquoted.is_empty() {
                    return unquoted.to_string();
                }
            }
        }
    }
    if kotlin_has_top_level_main(src) {
        let mut chars = file_stem.chars();
        let cap = match chars.next() {
            Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
            None => "Main".into(),
        };
        format!("{cap}Kt")
    } else {
        file_stem.to_string()
    }
}

/// Whether `src` declares a top-level `fun main(` (`suspend` / visibility modifiers
/// allowed), reading tokens from the shared Kotlin lexer so braces in strings, templates,
/// comments and char literals never shift the depth.
fn kotlin_has_top_level_main(src: &str) -> bool {
    use crate::gutter::kotlin_lex::{lex, Tok};
    let t = lex(src);
    let mut depth = 0usize;
    t.iter().enumerate().any(|(i, tok)| {
        match tok.tok {
            Tok::LBrace => depth += 1,
            Tok::RBrace => depth = depth.saturating_sub(1),
            _ => {}
        }
        let is = |k: usize, want: &Tok| t.get(k).is_some_and(|x| &x.tok == want);
        depth == 0
            && is(i, &Tok::Ident("fun".into()))
            && is(i + 1, &Tok::Ident("main".into()))
            && is(i + 2, &Tok::LParen)
    })
}

pub(crate) async fn spawn_java_jdwp_bridge(
    target: &IdeTargetSpec,
    ssh: Option<&IdeSshSpec>,
    spec: JavaJdwpBridgeSpec,
) -> Result<(DuplexStream, Arc<BridgeGuard>)> {
    let guard = BridgeGuard::new();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(String, String)>();

    if let Some(companion) = &spec.companion {
        if let Some(mut lines) = companion.take_output() {
            let tx = out_tx.clone();
            tokio::spawn(async move {
                while let Some(l) = lines.recv().await {
                    let _ = tx.send(("stdout".into(), format!("{l}\n")));
                }
            });
        }
        guard.push_companion(Arc::clone(companion));
    }
    let remote_port = if let Some(port) = spec.attach_port {
        port
    } else {
        spawn_jdwp_jvm(target, ssh, &spec, &guard, &out_tx).await?
    };
    let connect_port = if target.kind == IdeTargetKind::Ssh {
        let ssh_spec = ssh.ok_or_else(|| Error::Invalid("missing SSH spec".into()))?;
        let tunnel =
            SshTunnel::open(&ssh_tunnel_config(ssh_spec)?, "127.0.0.1", remote_port).await?;
        let lp = tunnel.local_port();
        guard.push_tunnel(tunnel);
        lp
    } else {
        remote_port
    };

    let (client, mut jdwp_rx) = JdwpClient::connect(connect_port).await?;
    let (client_io, server_io) = tokio::io::duplex(65536);
    let target_clone = target.clone();
    let guard_task = guard.clone();
    tokio::spawn(async move {
        let _ = run_jdwp_bridge_loop(
            server_io,
            client,
            &mut jdwp_rx,
            &mut out_rx,
            target_clone,
            spec,
            guard_task,
        )
        .await;
    });
    Ok((client_io, guard))
}

async fn spawn_jdwp_jvm(
    target: &IdeTargetSpec,
    ssh: Option<&IdeSshSpec>,
    spec: &JavaJdwpBridgeSpec,
    guard: &BridgeGuard,
    out_tx: &mpsc::UnboundedSender<(String, String)>,
) -> Result<u16> {
    let mut jvm_args = vec![
        "-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:0".to_string(),
    ];
    jvm_args.extend(spec.jvm_flags.clone());
    jvm_args.push("-cp".to_string());
    jvm_args.push(spec.classpath.clone());
    jvm_args.push(spec.main_class.clone());
    jvm_args.extend(spec.args.clone());

    let mut jvm =
        spawn_target_process(target, ssh, &spec.java_bin, &jvm_args, &spec.cwd, &spec.env).await?;
    let jvm_out = jvm
        .stdout
        .take()
        .ok_or_else(|| Error::Internal("missing java stdout".into()))?;
    let mut err_diag = Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(jvm_err) = jvm.stderr.take() {
        let tx = out_tx.clone();
        let diag_ref = Arc::clone(&err_diag);
        crate::line_reader::spawn_line_drain(
            jvm_err,
            crate::line_reader::MAX_OUTPUT_LINE_BYTES,
            move |l| {
                if let Ok(mut d) = diag_ref.lock() {
                    if d.len() < 2048 {
                        d.push_str(&l);
                        d.push('\n');
                    }
                }
                let _ = tx.send(("stderr".into(), format!("{l}\n")));
            },
        );
    }
    let mut out_lines =
        crate::line_reader::LossyLines::new(jvm_out, crate::line_reader::MAX_OUTPUT_LINE_BYTES);
    let mut bound_port: Option<u16> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(3), out_lines.next_line()).await {
            Ok(Some(line)) => {
                if let Some(rest) = line.split("address:").nth(1) {
                    let p_str = rest.trim().rsplit(':').next().unwrap_or(rest.trim());
                    if let Ok(p) = p_str.parse::<u16>() {
                        bound_port = Some(p);
                        break;
                    }
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
    }
    let Some(p) = bound_port else {
        let _ = jvm.start_kill();
        let stderr_msg = std::mem::take(&mut err_diag)
            .lock()
            .map(|g| g.trim().to_string())
            .unwrap_or_default();
        return Err(Error::Upstream(format!(
            "JVM JDWP agent failed to report listening port{}",
            if stderr_msg.is_empty() {
                String::new()
            } else {
                format!(": {stderr_msg}")
            }
        )));
    };
    let tx = out_tx.clone();
    tokio::spawn(async move {
        while let Some(l) = out_lines.next_line().await {
            let _ = tx.send(("stdout".into(), format!("{l}\n")));
        }
    });
    guard.push_child(jvm);
    Ok(p)
}

#[derive(Clone)]
struct JavaBpSpec {
    path: String,
    fqcn: String,
    line: u32,
    condition: Option<String>,
    hit_condition: Option<u32>,
    log_message: Option<String>,
    hits: u32,
}

#[derive(Clone)]
struct CachedFrame {
    thread_id: u64,
    jdwp_frame_id: u64,
    loc: JdwpLocation,
    class_sig: String,
}

#[derive(Clone)]
enum VarExpansion {
    FrameLocals(i64),
    ObjectFields(u64),
    ArrayItems(u64),
}

struct JdwpBridgeState {
    target: IdeTargetSpec,
    source_roots: Vec<String>,
    source_map: HashMap<String, String>,
    bps_by_file: HashMap<String, Vec<JavaBpSpec>>,
    file_req_ids: HashMap<String, Vec<(u8, i32)>>,
    req_to_bp: HashMap<i32, (String, u32)>,
    step_req_id: Option<i32>,
    hot_swap: Option<hotswap::HotSwapState>,
    /// The class-file snapshot still being read (off the start path); the first Apply waits.
    hot_swap_snapshot: Option<tokio::task::JoinHandle<hotswap::HotSwapState>>,
    vm_started: bool,
    config_done: bool,
    initial_resumed: bool,
    is_attach: bool,
    /// The JVM waits in its VMStart event (`suspend=y`): an attach must resume it too.
    start_suspended: bool,
    frames: HashMap<i64, CachedFrame>,
    ordered_frames: Vec<Value>,
    var_refs: HashMap<i64, VarExpansion>,
    next_ref: i64,
}

impl JdwpBridgeState {
    fn new(target: IdeTargetSpec, spec: &JavaJdwpBridgeSpec) -> Self {
        let is_attach = spec.attach_port.is_some();
        Self {
            target,
            source_roots: spec.source_roots.clone(),
            source_map: spec.source_map.clone(),
            bps_by_file: HashMap::new(),
            file_req_ids: HashMap::new(),
            req_to_bp: HashMap::new(),
            step_req_id: None,
            hot_swap: None,
            hot_swap_snapshot: None,
            vm_started: is_attach,
            config_done: false,
            initial_resumed: false,
            is_attach,
            start_suspended: false,
            frames: HashMap::new(),
            ordered_frames: Vec::new(),
            var_refs: HashMap::new(),
            next_ref: 2000,
        }
    }

    fn alloc_ref(&mut self, exp: VarExpansion) -> i64 {
        self.next_ref += 1;
        self.var_refs.insert(self.next_ref, exp);
        self.next_ref
    }

    fn resolve_source_path(&self, class_sig: &str, source_file: Option<&str>) -> Option<String> {
        let internal = class_sig
            .strip_prefix('L')
            .and_then(|s| s.strip_suffix(';'))
            .unwrap_or(class_sig);
        let top_internal = internal.split('$').next().unwrap_or(internal);
        let rel_java = if let Some(sf) = source_file.filter(|s| !s.is_empty()) {
            match top_internal.rsplit_once('/') {
                Some((pkg_dir, _)) => format!("{pkg_dir}/{sf}"),
                None => sf.to_string(),
            }
        } else {
            format!("{top_internal}.java")
        };
        for root in &self.source_roots {
            let cand = Path::new(root).join(&rel_java);
            if cand.is_file() {
                return Some(
                    std::fs::canonicalize(&cand)
                        .unwrap_or(cand)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
        if let Some(sf) = source_file {
            if let Some(mapped) = self.source_map.get(sf) {
                return Some(mapped.clone());
            }
        }
        let base = Path::new(&rel_java).file_name()?.to_str()?;
        self.source_map.get(base).cloned()
    }
}

async fn run_jdwp_bridge_loop(
    server_io: DuplexStream,
    client: Arc<JdwpClient>,
    jdwp_rx: &mut mpsc::Receiver<Option<Vec<u8>>>,
    out_rx: &mut mpsc::UnboundedReceiver<(String, String)>,
    target: IdeTargetSpec,
    spec: JavaJdwpBridgeSpec,
    guard: Arc<BridgeGuard>,
) -> io::Result<()> {
    let (r, w) = tokio::io::split(server_io);
    let mut dap_rx = DapReader::new(r).into_channel();
    let mut dap_w = DapWriter::new(w);
    let mut st = JdwpBridgeState::new(target, &spec);
    // The class files the JVM starts from, read beside the start (nothing rebuilds them
    // meanwhile); the first Apply waits for it.
    if let Some(rebuild) = spec.hot_swap.clone() {
        let cp = spec.classpath.clone();
        st.hot_swap_snapshot = Some(tokio::task::spawn_blocking(move || {
            hotswap::HotSwapState::take(*rebuild, &cp)
        }));
    }

    loop {
        tokio::select! {
            Some((cat, text)) = out_rx.recv() => {
                dap_w.send_event("output", Some(json!({ "category": cat, "output": text }))).await?;
            }
            maybe_pkt = jdwp_rx.recv() => {
                while let Ok((cat, text)) = out_rx.try_recv() {
                    dap_w.send_event("output", Some(json!({ "category": cat, "output": text }))).await?;
                }
                // The VM died (or its socket closed): its last output may still be on the
                // way through the pipes, which close as the JVM exits; hand it on first.
                let ended = match maybe_pkt {
                    Some(Some(pkt)) => handle_jdwp_composite(&pkt, &client, &mut st, &mut dap_w).await?,
                    _ => true,
                };
                if ended {
                    // A child process holding the pipes open is cut off after 2 s.
                    let until = tokio::time::Instant::now() + Duration::from_secs(2);
                    while let Ok(Some((cat, text))) = tokio::time::timeout_at(until, out_rx.recv()).await {
                        let _ = dap_w.send_event("output", Some(json!({ "category": cat, "output": text }))).await;
                    }
                    if let Err(e) = dap_w.send_event("terminated", Some(json!({}))).await {
                tracing::debug!(error = %e, "java DAP: send terminated event failed");
            }
                    break;
                }
            }
            dap_msg = dap_rx.recv() => {
                let Some(DapMessage::Request(req)) = dap_msg.unwrap_or(Ok(None))? else { break; };
                if handle_dap_request(&req, &client, &mut st, &mut dap_w, &guard).await? {
                    break;
                }
            }
        }
    }
    guard.kill_all();
    Ok(())
}

async fn handle_jdwp_composite<W: AsyncWrite + Unpin>(
    pkt: &[u8],
    client: &JdwpClient,
    st: &mut JdwpBridgeState,
    dap_w: &mut DapWriter<W>,
) -> io::Result<bool> {
    let Ok((policy, events)) = client.parse_composite(pkt) else {
        return Ok(false);
    };
    let mut stop_info: Option<(&'static str, u64, Option<i32>)> = None;
    let mut saw_class_prepare = false;

    for ev in events {
        match ev {
            JdwpEvent::VmStart => {
                st.vm_started = true;
                st.start_suspended |= policy == SUSPEND_ALL;
                if st.config_done && !st.initial_resumed && (!st.is_attach || st.start_suspended) {
                    st.initial_resumed = true;
                    let _ = client.vm_resume().await;
                }
            }
            JdwpEvent::VmDeath => return Ok(true),
            JdwpEvent::ClassPrepare {
                ref_type_tag,
                type_id,
                signature,
            } => {
                saw_class_prepare = true;
                bind_prepared_class_bps(client, st, ref_type_tag, type_id, &signature, dap_w)
                    .await?;
            }
            JdwpEvent::Breakpoint {
                request_id, thread, ..
            } => {
                stop_info = Some(("breakpoint", thread, Some(request_id)));
            }
            JdwpEvent::SingleStep {
                request_id, thread, ..
            } => {
                client.clear_event(EVENT_SINGLE_STEP, request_id).await;
                if st.step_req_id == Some(request_id) {
                    st.step_req_id = None;
                }
                if stop_info.is_none() {
                    stop_info = Some(("step", thread, None));
                }
            }
            JdwpEvent::Exception { thread, .. } => {
                if stop_info.is_none() {
                    stop_info = Some(("exception", thread, None));
                }
            }
        }
    }

    if let Some((reason, tid, bp_req_id)) = stop_info {
        if let Some(prev_step) = st.step_req_id.take() {
            client.clear_event(EVENT_SINGLE_STEP, prev_step).await;
        }
        populate_stopped_frames(client, st, tid).await;
        if let Some(rid) = bp_req_id {
            if should_auto_resume_bp(client, st, rid, dap_w).await? {
                let _ = client.vm_resume().await;
                return Ok(false);
            }
        }
        dap_w
            .send_event(
                "stopped",
                Some(json!({
                    "reason": reason,
                    "threadId": tid as i64,
                    "allThreadsStopped": true
                })),
            )
            .await?;
    } else if saw_class_prepare {
        let _ = client.vm_resume().await;
    }
    Ok(false)
}

async fn bind_prepared_class_bps<W: AsyncWrite + Unpin>(
    client: &JdwpClient,
    st: &mut JdwpBridgeState,
    ref_type_tag: u8,
    class_id: u64,
    signature: &str,
    dap_w: &mut DapWriter<W>,
) -> io::Result<()> {
    let fqcn = signature
        .strip_prefix('L')
        .and_then(|s| s.strip_suffix(';'))
        .unwrap_or(signature)
        .replace('/', ".");
    let outer_fqcn = fqcn.split('$').next().unwrap_or(&fqcn);

    let matching_files: Vec<(String, Vec<u32>)> = st
        .bps_by_file
        .iter()
        .filter_map(|(file, bps)| {
            let lines: Vec<u32> = bps
                .iter()
                .filter(|b| b.fqcn == fqcn || b.fqcn == outer_fqcn)
                .map(|b| b.line)
                .collect();
            (!lines.is_empty()).then(|| (file.clone(), lines))
        })
        .collect();

    if matching_files.is_empty() {
        return Ok(());
    }
    let methods = client.methods(class_id).await.unwrap_or_default();
    for (file, lines) in matching_files {
        for want_ln in lines {
            if let Some((mid, code_idx, resolved_ln)) =
                find_line_in_methods(client, class_id, &methods, want_ln).await
            {
                let loc = JdwpLocation {
                    type_tag: ref_type_tag,
                    class_id,
                    method_id: mid,
                    index: code_idx,
                };
                if let Some(req_id) = set_location_breakpoint(client, &loc).await {
                    st.file_req_ids
                        .entry(file.clone())
                        .or_default()
                        .push((EVENT_BREAKPOINT, req_id));
                    st.req_to_bp.insert(req_id, (file.clone(), want_ln));
                    dap_w
                        .send_event(
                            "breakpoint",
                            Some(json!({
                                "reason": "changed",
                                "breakpoint": {
                                    "verified": true,
                                    "line": resolved_ln,
                                    "source": { "path": file }
                                }
                            })),
                        )
                        .await?;
                }
            }
        }
    }
    Ok(())
}

async fn find_line_in_methods(
    client: &JdwpClient,
    class_id: u64,
    methods: &[jdwp::JdwpMethodInfo],
    want_line: u32,
) -> Option<(u64, u64, u32)> {
    for m in methods {
        let table = client.line_table(class_id, m.method_id).await.ok()?;
        if let Some((idx, ln)) = table
            .iter()
            .filter(|(_, ln)| *ln == want_line)
            .min_by_key(|(idx, _)| *idx)
            .copied()
        {
            return Some((m.method_id, idx, ln));
        }
    }
    None
}

async fn set_location_breakpoint(client: &JdwpClient, loc: &JdwpLocation) -> Option<i32> {
    let mut b = JdwpBuf::new();
    b.put_u8(EVENT_BREAKPOINT);
    b.put_u8(SUSPEND_ALL);
    b.put_i32(1);
    b.put_u8(7); // ModKind::LocationOnly
    b.put_location(loc, &client.sizes);
    let (ec, data) = client.cmd(15, 1, &b.into_vec()).await.ok()?;
    (ec == 0)
        .then(|| JdwpCursor::new(&data).i32().ok())
        .flatten()
}

async fn set_class_prepare_filter(client: &JdwpClient, pattern: &str) -> Option<i32> {
    let mut b = JdwpBuf::new();
    b.put_u8(EVENT_CLASS_PREPARE);
    b.put_u8(SUSPEND_ALL);
    b.put_i32(1);
    b.put_u8(5); // ModKind::ClassMatch
    b.put_str(pattern);
    let (ec, data) = client.cmd(15, 1, &b.into_vec()).await.ok()?;
    (ec == 0)
        .then(|| JdwpCursor::new(&data).i32().ok())
        .flatten()
}

async fn handle_dap_request<W: AsyncWrite + Unpin>(
    req: &DapRequest,
    client: &JdwpClient,
    st: &mut JdwpBridgeState,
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
                        "supportsHitConditionalBreakpoints": true,
                        "supportsLogPoints": true,
                        "supportsTerminateRequest": true,
                        "supportsEvaluateForHovers": true,
                        "supportsOttoHotSwap": st.hot_swap_snapshot.is_some() || st.hot_swap.is_some(),
                    }))),
                )
                .await?;
        }
        "launch" | "attach" => {
            dap_w
                .send_response(req.seq, &req.command, Ok(Some(json!({}))))
                .await?;
            dap_w.send_event("initialized", Some(json!({}))).await?;
        }
        "setBreakpoints" => {
            apply_java_breakpoints(req.seq, args, client, st, dap_w).await?;
        }
        "setExceptionBreakpoints" => {
            dap_w
                .send_response(req.seq, "setExceptionBreakpoints", Ok(Some(json!({}))))
                .await?;
        }
        "ottoHotSwap" => {
            hotswap::apply_hot_swap(req.seq, client, st, dap_w, guard.killed_flag()).await?
        }
        "configurationDone" => {
            st.config_done = true;
            if st.vm_started && !st.initial_resumed && (!st.is_attach || st.start_suspended) {
                st.initial_resumed = true;
                let _ = client.vm_resume().await;
            }
            dap_w
                .send_response(req.seq, "configurationDone", Ok(Some(json!({}))))
                .await?;
        }
        "threads" => {
            let thrs = list_jdwp_threads(client).await;
            dap_w
                .send_response(req.seq, "threads", Ok(Some(json!({ "threads": thrs }))))
                .await?;
        }
        "stackTrace" => {
            let tid = args
                .and_then(|a| a.get("threadId"))
                .and_then(Value::as_i64)
                .unwrap_or(1) as u64;
            if st.ordered_frames.is_empty() {
                populate_stopped_frames(client, st, tid).await;
            }
            dap_w
                .send_response(
                    req.seq,
                    "stackTrace",
                    Ok(Some(json!({
                        "stackFrames": st.ordered_frames,
                        "totalFrames": st.ordered_frames.len()
                    }))),
                )
                .await?;
        }
        "scopes" => {
            let fid = args
                .and_then(|a| a.get("frameId"))
                .and_then(Value::as_i64)
                .unwrap_or(1);
            let vref = st.alloc_ref(VarExpansion::FrameLocals(fid));
            dap_w
                .send_response(
                    req.seq,
                    "scopes",
                    Ok(Some(json!({
                        "scopes": [{ "name": "Locals", "variablesReference": vref, "expensive": false }]
                    }))),
                )
                .await?;
        }
        "variables" => {
            let vref = args
                .and_then(|a| a.get("variablesReference"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let vars = resolve_variables(client, st, vref).await;
            dap_w
                .send_response(req.seq, "variables", Ok(Some(json!({ "variables": vars }))))
                .await?;
        }
        "evaluate" => {
            let expr = args
                .and_then(|a| a.get("expression"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let fid = args
                .and_then(|a| a.get("frameId"))
                .and_then(Value::as_i64)
                .unwrap_or(1);
            match evaluate_java_expr(client, st, fid, expr).await {
                Some((res, vt, cref)) => {
                    dap_w
                        .send_response(
                            req.seq,
                            "evaluate",
                            Ok(Some(json!({
                                "result": res,
                                "type": vt,
                                "variablesReference": cref
                            }))),
                        )
                        .await?;
                }
                None => {
                    dap_w
                        .send_response(
                            req.seq,
                            "evaluate",
                            Err(format!("cannot evaluate '{expr}' in current Java frame")),
                        )
                        .await?;
                }
            }
        }
        "continue" => {
            if let Some(prev) = st.step_req_id.take() {
                client.clear_event(EVENT_SINGLE_STEP, prev).await;
            }
            if let Err(e) = client.vm_resume().await {
                tracing::warn!(error = %e, "java DAP: JDWP vm_resume failed on continue");
            }
            dap_w
                .send_response(
                    req.seq,
                    "continue",
                    Ok(Some(json!({ "allThreadsContinued": true }))),
                )
                .await?;
        }
        "next" | "stepIn" | "stepOut" => {
            let tid = args
                .and_then(|a| a.get("threadId"))
                .and_then(Value::as_i64)
                .unwrap_or(1) as u64;
            let depth = match req.command.as_str() {
                "next" => STEP_DEPTH_OVER,
                "stepIn" => STEP_DEPTH_INTO,
                _ => STEP_DEPTH_OUT,
            };
            if let Some(prev) = st.step_req_id.take() {
                client.clear_event(EVENT_SINGLE_STEP, prev).await;
            }
            st.step_req_id = register_step_request(client, tid, depth).await;
            if let Err(e) = client.vm_resume().await {
                tracing::warn!(error = %e, "java DAP: JDWP vm_resume failed on step");
            }
            dap_w
                .send_response(req.seq, &req.command, Ok(Some(json!({}))))
                .await?;
        }
        "pause" => {
            if let Err(e) = client.vm_suspend().await {
                tracing::warn!(error = %e, "java DAP: JDWP vm_suspend failed on pause");
            }
            let thrs = list_jdwp_threads(client).await;
            let tid = thrs
                .first()
                .and_then(|t| t.get("id"))
                .and_then(Value::as_i64)
                .unwrap_or(1) as u64;
            populate_stopped_frames(client, st, tid).await;
            dap_w
                .send_response(req.seq, "pause", Ok(Some(json!({}))))
                .await?;
            dap_w
                .send_event(
                    "stopped",
                    Some(json!({
                        "reason": "pause",
                        "threadId": tid as i64,
                        "allThreadsStopped": true
                    })),
                )
                .await?;
        }
        "disconnect" | "terminate" => {
            // An attached JVM is not Otto's: detach (Dispose) and leave it running.
            if st.is_attach {
                client.vm_dispose().await;
            } else {
                client.vm_exit(0).await;
            }
            guard.kill_all();
            dap_w
                .send_response(req.seq, &req.command, Ok(Some(json!({}))))
                .await?;
            if let Err(e) = dap_w.send_event("terminated", Some(json!({}))).await {
                tracing::debug!(error = %e, "java DAP: send terminated event failed");
            }
            return Ok(true);
        }
        other => {
            dap_w
                .send_response(req.seq, other, Ok(Some(json!({}))))
                .await?;
        }
    }
    Ok(false)
}

#[path = "eval.rs"]
mod eval;
#[path = "inspect.rs"]
mod inspect;
use eval::{evaluate_java_expr, register_step_request, should_auto_resume_bp};
use inspect::{
    apply_java_breakpoints, list_jdwp_threads, populate_stopped_frames, resolve_variables,
};

#[cfg(test)]
mod tests {
    use super::*;

    /// The JVM reports its own exit (VMDeath) before its last output line has come
    /// through the stdout pipe: that line still reaches the console before "terminated".
    #[cfg(unix)]
    #[tokio::test]
    async fn output_still_in_transit_at_vm_death_reaches_the_console() {
        use std::os::unix::fs::PermissionsExt;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let tmp = tempfile::tempdir().unwrap();
        let mark = tmp.path().join("vm-died");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        // The "JVM": announces the JDWP port, then prints its last line only once the
        // VM death has been reported (as a pipe slower than the socket would).
        let java = tmp.path().join("java");
        std::fs::write(
            &java,
            format!(
                "#!/bin/sh\necho 'Listening for transport dt_socket at address: {port}'\nwhile [ ! -f '{}' ]; do /bin/sleep 0.05; done\necho 'LAST LINE'\n",
                mark.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut hs = [0u8; 14];
            sock.read_exact(&mut hs).await.unwrap();
            sock.write_all(b"JDWP-Handshake").await.unwrap();
            let mut died = false;
            loop {
                let mut hdr = [0u8; 11];
                if sock.read_exact(&mut hdr).await.is_err() {
                    return;
                }
                let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                let mut body = vec![0u8; len - 11];
                sock.read_exact(&mut body).await.unwrap();
                let data: Vec<u8> = if (hdr[9], hdr[10]) == (1, 7) {
                    [8i32; 5].iter().flat_map(|n| n.to_be_bytes()).collect()
                } else {
                    Vec::new()
                };
                let mut reply = ((11 + data.len()) as u32).to_be_bytes().to_vec();
                reply.extend_from_slice(&hdr[4..8]);
                reply.extend([0x80, 0, 0]);
                reply.extend(data);
                sock.write_all(&reply).await.unwrap();
                if !died {
                    died = true;
                    // Composite event: suspend none, one VM_DEATH (request 0).
                    let mut ev = 21u32.to_be_bytes().to_vec();
                    ev.extend([0, 0, 0, 1, 0, 64, 100, 0, 0, 0, 0, 1, 99, 0, 0, 0, 0]);
                    sock.write_all(&ev).await.unwrap();
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    std::fs::write(&mark, b"").unwrap();
                }
            }
        });
        let spec = JavaJdwpBridgeSpec {
            java_bin: java.to_string_lossy().into_owned(),
            jvm_flags: Vec::new(),
            classpath: String::new(),
            main_class: "App".into(),
            args: Vec::new(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            env: BTreeMap::new(),
            attach_port: None,
            source_roots: Vec::new(),
            source_map: HashMap::new(),
            companion: None,
            hot_swap: None,
        };
        let target = IdeTargetSpec::local(tmp.path().to_string_lossy().as_ref());
        let (io, _guard) = spawn_java_jdwp_bridge(&target, None, spec).await.unwrap();
        let (r, _w) = tokio::io::split(io);
        let mut rx = DapReader::new(r).into_channel();
        let mut out = String::new();
        let ended = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(Ok(Some(DapMessage::Event(ev)))) = rx.recv().await {
                match ev.event.as_str() {
                    "terminated" => return true,
                    "output" => out.push_str(
                        ev.body
                            .as_ref()
                            .and_then(|b| b["output"].as_str())
                            .unwrap_or(""),
                    ),
                    _ => {}
                }
            }
            false
        })
        .await;
        assert_eq!(ended, Ok(true), "no terminated event; output: {out:?}");
        assert!(
            out.contains("LAST LINE"),
            "the last line was dropped: {out:?}"
        );
    }
}
