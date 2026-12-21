//! Multiplexed DAP wire client and per-session state entry (`SessionEntry`).

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, SystemTime};

use dashmap::DashMap;
use otto_core::{Error, Result};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, mpsc, oneshot, watch, Notify};

use super::session::{DapStartContext, MAX_DEBUG_OUTPUT, MAX_DEBUG_OUTPUT_BYTES};
use super::session_inspect::{
    language_family, session_root, sync_breakpoints_everywhere, BpStopKey,
};
use super::session_transport::evict_terminated_sessions;
use super::start_error::classify_start_error;
use super::wire::{DapEvent, DapMessage, DapReadItem, DapReader, DapResponse, DapWriter};
use super::BridgeGuard;
use crate::types::{
    IdeDebugOutputEntry, IdeDebugSessionSnapshot, IdeDebugState, IdeDebugStepState,
    IdeStartDebugReq, IdeTargetKind,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long debuggee output gathers before watchers get one snapshot of it: a
/// snapshot carries the whole output ring (up to 256 KiB), so one per line
/// cost a full clone + JSON encode per line per watcher.
pub(super) const OUTPUT_COALESCE: Duration = Duration::from_millis(100);
pub(super) const MAX_OUTPUT_INGRESS_BYTES: usize = 512 * 1024;
pub(super) const MAX_SOURCE_CACHE_FILES: usize = 16;
pub(super) const MAX_SOURCE_CACHE_BYTES: usize = 4 * 1024 * 1024;

pub(super) type BoxRead = Box<dyn AsyncRead + Send + Unpin>;
pub(super) type BoxWrite = Box<dyn AsyncWrite + Send + Unpin>;
pub(super) type LocalSourceStamp = (Option<SystemTime>, u64);

#[derive(Default)]
struct OutputIngressBuf {
    entries: VecDeque<(String, String)>,
    total_bytes: usize,
    truncated: bool,
}

/// Byte-bounded coalescing ingress queue for lossy adapter `"output"` events,
/// separating high-volume stdout/stderr bursts from ordered DAP events/replies.
pub(super) struct OutputIngress {
    buf: Mutex<OutputIngressBuf>,
    notify: Notify,
    closed: AtomicBool,
}

impl OutputIngress {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            buf: Mutex::new(OutputIngressBuf::default()),
            notify: Notify::new(),
            closed: AtomicBool::new(false),
        })
    }

    pub(super) fn push(&self, category: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        let (chunk, clipped_single) = if text.len() > MAX_OUTPUT_INGRESS_BYTES {
            let end = text.floor_char_boundary(MAX_OUTPUT_INGRESS_BYTES);
            (&text[..end], true)
        } else {
            (text, false)
        };
        {
            let mut buf = self.buf.lock().unwrap_or_else(|e| e.into_inner());
            if clipped_single {
                buf.truncated = true;
            }
            while buf.total_bytes.saturating_add(chunk.len()) > MAX_OUTPUT_INGRESS_BYTES {
                let Some((_, removed)) = buf.entries.pop_front() else {
                    break;
                };
                buf.total_bytes = buf.total_bytes.saturating_sub(removed.len());
                buf.truncated = true;
            }
            if let Some((last_cat, last_text)) = buf.entries.back_mut() {
                if last_cat == category && last_text.len().saturating_add(chunk.len()) <= 16_384 {
                    last_text.push_str(chunk);
                    buf.total_bytes = buf.total_bytes.saturating_add(chunk.len());
                } else {
                    buf.total_bytes = buf.total_bytes.saturating_add(chunk.len());
                    buf.entries
                        .push_back((category.to_string(), chunk.to_string()));
                }
            } else {
                buf.total_bytes = buf.total_bytes.saturating_add(chunk.len());
                buf.entries
                    .push_back((category.to_string(), chunk.to_string()));
            }
        }
        self.notify.notify_one();
    }

    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    pub(super) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(super) fn notified(&self) -> impl std::future::Future<Output = ()> + Send + '_ {
        self.notify.notified()
    }

    pub(super) fn drain_into(&self, entry: &Arc<SessionEntry>) {
        let (entries, truncated) = {
            let mut buf = self.buf.lock().unwrap_or_else(|e| e.into_inner());
            if buf.entries.is_empty() && !buf.truncated {
                return;
            }
            buf.total_bytes = 0;
            let truncated = std::mem::take(&mut buf.truncated);
            let entries = std::mem::take(&mut buf.entries);
            (entries, truncated)
        };
        if truncated {
            entry.append_output("console", "[output truncated]\n".to_string());
        }
        for (cat, text) in entries {
            entry.append_output(&cat, text);
        }
    }
}

/// Multiplexed async DAP request/response client decoupled from event streaming.
pub(super) struct DapWireClient {
    writer: tokio::sync::Mutex<DapWriter<BoxWrite>>,
    pending: Mutex<HashMap<i64, oneshot::Sender<DapResponse>>>,
    retired: AtomicBool,
    supports_variable_paging: AtomicBool,
    output_ingress: Option<Arc<OutputIngress>>,
    /// This connection's adapter `breakpoint.id` -> `(display_path, current_1based_line)`,
    /// so asynchronous `breakpoint` changed events that relocate an initially unbound
    /// breakpoint update the matching entry in `snapshot.breakpoints` (BUG3-10). Ids
    /// are per connection: each js-debug child numbers its own.
    pub(super) bp_ids: Mutex<HashMap<i64, (String, u32)>>,
    /// The files this connection last sent breakpoints for, so a file that lost
    /// its last one gets an empty `setBreakpoints` on every connection.
    pub(super) bp_files: Mutex<BTreeSet<String>>,
}

impl DapWireClient {
    pub(super) fn spawn(
        reader_io: BoxRead,
        writer_io: BoxWrite,
        event_tx: mpsc::UnboundedSender<DapEvent>,
    ) -> Arc<Self> {
        Self::spawn_with_output(reader_io, writer_io, event_tx, None)
    }

    pub(super) fn spawn_with_output(
        reader_io: BoxRead,
        writer_io: BoxWrite,
        event_tx: mpsc::UnboundedSender<DapEvent>,
        output_ingress: Option<Arc<OutputIngress>>,
    ) -> Arc<Self> {
        let client = Arc::new(Self {
            writer: tokio::sync::Mutex::new(DapWriter::new(writer_io)),
            pending: Mutex::new(HashMap::new()),
            retired: AtomicBool::new(false),
            supports_variable_paging: AtomicBool::new(false),
            output_ingress,
            bp_ids: Mutex::new(HashMap::new()),
            bp_files: Mutex::new(BTreeSet::new()),
        });
        let client_ref = client.clone();
        tokio::spawn(async move {
            let mut reader = DapReader::new(reader_io);
            loop {
                let msg = match reader.next_item().await {
                    Ok(Some(DapReadItem::Message(msg))) => msg,
                    // One unreadable or oversized reply (a huge `variables`
                    // body) fails the request it answered, not the session.
                    Ok(Some(DapReadItem::Skipped {
                        len,
                        request_seq,
                        reason,
                    })) => {
                        tracing::warn!(len, reason = %reason, "DAP: skipped an adapter message");
                        let tx = request_seq.and_then(|seq| {
                            client_ref
                                .pending
                                .lock()
                                .ok()
                                .and_then(|mut map| map.remove(&seq))
                                .map(|tx| (seq, tx))
                        });
                        if let Some((seq, tx)) = tx {
                            let _ = tx.send(DapResponse {
                                seq: 0,
                                request_seq: seq,
                                success: false,
                                command: String::new(),
                                message: Some(format!(
                                    "the debug adapter's reply could not be used ({reason})"
                                )),
                                body: None,
                            });
                        }
                        continue;
                    }
                    Ok(None) | Err(_) => break,
                };
                match msg {
                    DapMessage::Response(resp) => {
                        let tx = client_ref
                            .pending
                            .lock()
                            .ok()
                            .and_then(|mut map| map.remove(&resp.request_seq));
                        if let Some(tx) = tx {
                            let _ = tx.send(resp);
                        }
                    }
                    DapMessage::Event(ev) => {
                        if !client_ref.retired.load(Ordering::SeqCst) {
                            if ev.event == "output" {
                                if let Some(ref ingress) = client_ref.output_ingress {
                                    if let Some(body) = ev.body.as_ref() {
                                        let cat = body
                                            .get("category")
                                            .and_then(Value::as_str)
                                            .unwrap_or("stdout");
                                        if cat != "telemetry" {
                                            if let Some(txt) =
                                                body.get("output").and_then(Value::as_str)
                                            {
                                                ingress.push(cat, txt);
                                            }
                                        }
                                    }
                                    continue;
                                }
                            }
                            let _ = event_tx.send(ev);
                        }
                    }
                    // js-debug announces each process it debugs with `startDebugging`;
                    // the event driver attaches it and answers. Nothing else is supported
                    // (`runInTerminal` never comes: Otto uses the internal console).
                    DapMessage::Request(rev_req) if rev_req.command == "startDebugging" => {
                        if !client_ref.retired.load(Ordering::SeqCst) {
                            let _ = event_tx.send(DapEvent::new(
                                rev_req.seq,
                                "__startDebugging__",
                                rev_req.arguments,
                            ));
                        }
                    }
                    DapMessage::Request(rev_req) => {
                        let _ = client_ref
                            .respond(rev_req.seq, &rev_req.command, Err("not supported".into()))
                            .await;
                    }
                }
            }
            if let Ok(mut map) = client_ref.pending.lock() {
                map.clear();
            }
            if let Some(ref ingress) = client_ref.output_ingress {
                ingress.close();
            }
            if !client_ref.retired.load(Ordering::SeqCst) {
                let _ = event_tx.send(DapEvent::new(0, "__eof__", None));
            }
        });
        client
    }

    pub(super) fn set_supports_variable_paging(&self, supported: bool) {
        self.supports_variable_paging
            .store(supported, Ordering::Release);
    }

    pub(super) fn supports_variable_paging(&self) -> bool {
        self.supports_variable_paging.load(Ordering::Acquire)
    }

    pub(super) fn retire(&self) {
        self.retired.store(true, Ordering::SeqCst);
        if let Some(ref ingress) = self.output_ingress {
            ingress.close();
        }
    }

    /// Answer a reverse (adapter-to-client) request.
    pub(super) async fn respond(
        &self,
        request_seq: i64,
        command: &str,
        result: std::result::Result<Option<Value>, String>,
    ) -> Result<()> {
        let mut w = self.writer.lock().await;
        w.send_response(request_seq, command, result)
            .await
            .map(drop)
            .map_err(|e| Error::Upstream(format!("DAP write '{command}' response failed: {e}")))
    }

    pub(super) fn is_retired(&self) -> bool {
        self.retired.load(Ordering::SeqCst)
    }

    pub(super) fn abort_pending(&self) {
        if let Ok(mut map) = self.pending.lock() {
            map.clear();
        }
    }

    pub(super) async fn send_request_nowait(
        &self,
        command: &str,
        arguments: Option<Value>,
    ) -> Result<oneshot::Receiver<DapResponse>> {
        let (tx, rx) = oneshot::channel();
        let mut w = self.writer.lock().await;
        let seq = w.alloc_seq();
        if let Ok(mut map) = self.pending.lock() {
            map.insert(seq, tx);
        }
        let msg = DapMessage::Request(super::wire::DapRequest::new(seq, command, arguments));
        if let Err(e) = w.write_message(&msg).await {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&seq);
            }
            return Err(Error::Upstream(format!(
                "DAP write '{command}' failed: {e}"
            )));
        }
        Ok(rx)
    }

    pub(super) async fn request(
        &self,
        command: &str,
        arguments: Option<Value>,
    ) -> Result<DapResponse> {
        self.request_within(command, arguments, REQUEST_TIMEOUT)
            .await
    }

    /// [`Self::request`] for a request that may take longer (HotSwap runs a build).
    pub(super) async fn request_within(
        &self,
        command: &str,
        arguments: Option<Value>,
        timeout: Duration,
    ) -> Result<DapResponse> {
        let rx = self.send_request_nowait(command, arguments).await?;
        let resp = tokio::time::timeout(timeout, rx)
            .await
            .map_err(|_| Error::Upstream(format!("DAP '{command}' timed out")))?
            .map_err(|_| Error::Upstream(format!("DAP adapter closed during '{command}'")))?;
        if !resp.success {
            let reason = resp
                .message
                .unwrap_or_else(|| format!("DAP '{command}' failed"));
            return Err(Error::Invalid(reason));
        }
        Ok(resp)
    }
}

pub(super) struct ActiveConnection {
    pub(super) wire: Arc<DapWireClient>,
    pub(super) guard: Arc<BridgeGuard>,
    pub(super) supports_terminate: bool,
    pub(super) supports_set_variable: bool,
    pub(super) exception_filters: Vec<String>,
    /// Booted with DAP `attach`: Stop detaches and never ends a debuggee Otto
    /// did not start (the guard still kills Otto's own adapter and companions).
    pub(super) attached: bool,
}

impl ActiveConnection {
    pub(super) fn shutdown_immediately(&self) {
        self.wire.retire();
        self.wire.abort_pending();
        self.guard.kill_all();
    }
}

/// A session that ends (Stop, an error) ends its Debug All run: the live and
/// the pending steps are `skipped`.
fn skip_unfinished_steps(snap: &mut IdeDebugSessionSnapshot) {
    for s in &mut snap.steps {
        if matches!(
            s.state,
            IdeDebugStepState::Pending | IdeDebugStepState::Running
        ) {
            s.state = IdeDebugStepState::Skipped;
        }
    }
    snap.current_step = None;
}

pub(super) struct OutputBuffer {
    entries: VecDeque<IdeDebugOutputEntry>,
    total_bytes: usize,
    last_flushed_seq: u64,
}

struct CachedSourceEntry {
    source_revision: u64,
    local_stamp: Option<LocalSourceStamp>,
    text: Arc<String>,
    last_used: u64,
}

#[derive(Default)]
pub(super) struct SourceCache {
    entries: HashMap<String, CachedSourceEntry>,
    total_bytes: usize,
    use_tick: u64,
}

pub(super) struct SessionEntry {
    self_weak: Weak<Self>,
    pub(super) created_seq: u64,
    pub(super) owner_user_id: String,
    /// Its project folder (`session_root`) and language family: shared
    /// breakpoints are routed by both, against the other live sessions'.
    pub(super) bp_root: String,
    pub(super) bp_family: Option<&'static str>,
    /// The manager's sessions (set on registration).
    pub(super) peers: std::sync::OnceLock<Weak<DashMap<String, Arc<SessionEntry>>>>,
    pub(super) orig_req: RwLock<IdeStartDebugReq>,
    pub(super) orig_ctx: RwLock<DapStartContext>,
    pub(super) snapshot: RwLock<IdeDebugSessionSnapshot>,
    pub(super) output_buf: Mutex<OutputBuffer>,
    pub(super) temp_run_to_cursor: Mutex<Option<(String, u32)>>,
    /// The last breakpoint stop: where it was and its instruction pointer
    /// (see `is_same_line_relocation`).
    pub(super) last_bp_stop: Mutex<Option<(BpStopKey, u64)>>,
    pub(super) break_on_exceptions: Mutex<bool>,
    pub(super) conn: RwLock<Option<Arc<ActiveConnection>>>,
    pub(super) events_tx: broadcast::Sender<IdeDebugSessionSnapshot>,
    pub(super) delta_events_tx: broadcast::Sender<Arc<IdeDebugSessionSnapshot>>,
    /// The latest stop / end, apart from `events_tx`: a `watch` never lags
    /// behind output chunks and coalesces rapid stops (the DB Watch engine).
    pub(super) stops_tx: watch::Sender<super::session::DapStopSignal>,
    pub(super) initialized_notify: Arc<Notify>,
    pub(super) halted_notify: Arc<Notify>,
    pub(super) suppress_transient_pause: AtomicBool,
    pub(super) restarting: AtomicBool,
    pub(super) boot_generation: AtomicU64,
    /// Mirrors `boot_generation` so an in-flight boot (build, adapter start,
    /// handshake) can be cancelled the moment Stop or Restart supersedes it.
    boot_gen_tx: watch::Sender<u64>,
    pub(super) lifecycle_lock: tokio::sync::Mutex<()>,
    /// A coalesced output snapshot is scheduled for watchers.
    output_flush_pending: AtomicBool,
    /// Bumped ONLY on debugger state changes (`mutate_and_broadcast`), never on output-only appends.
    state_version: AtomicU64,
    /// Last `seq` handed to an output entry (monotonic for the session's life).
    output_seq: AtomicU64,
    /// Revision of debuggee source files (bumped on `Restart` / `HotSwap`).
    source_revision: AtomicU64,
    /// Per-session bounded cache of source bodies for inline ghost values.
    source_cache: Mutex<SourceCache>,
    /// Build-artifact / source-revision binding state for stale breakpoint & frame detection (OT-17.02).
    pub(super) source_binding: RwLock<super::source_binding::SessionSourceBindingState>,
    /// A Debug All run's remaining plan and live step (`None` for one process).
    pub(super) steps: Mutex<Option<super::session_steps::StepRun>>,
    /// js-debug's child targets (one per debugged process) and which is in focus.
    pub(super) targets: super::session_children::ChildTargets,
}

impl SessionEntry {
    pub(super) fn new(
        created_seq: u64,
        (id, title, language, adapter): (String, String, String, String),
        initial_output: Vec<IdeDebugOutputEntry>,
        req: IdeStartDebugReq,
        ctx: DapStartContext,
    ) -> Arc<Self> {
        let owner_user_id = ctx.owner_user_id.clone();
        let (events_tx, _) = broadcast::channel(128);
        let (delta_events_tx, _) = broadcast::channel(128);
        let mut entries: VecDeque<IdeDebugOutputEntry> =
            VecDeque::with_capacity(initial_output.len().min(MAX_DEBUG_OUTPUT));
        let mut total_bytes = 0usize;
        let mut last_seq = 0u64;
        for mut item in initial_output {
            if entries.len() >= MAX_DEBUG_OUTPUT {
                if let Some(removed) = entries.pop_front() {
                    total_bytes = total_bytes.saturating_sub(removed.text.len());
                }
            }
            last_seq += 1;
            item.seq = last_seq;
            total_bytes = total_bytes.saturating_add(item.text.len());
            entries.push_back(item);
        }
        let output_buf = OutputBuffer {
            entries,
            total_bytes,
            last_flushed_seq: last_seq,
        };
        let (bp_root, bp_family) = (session_root(&req), language_family(&language));
        let initial_snap = IdeDebugSessionSnapshot {
            id,
            revision: 1,
            state_version: 1,
            output_seq: last_seq,
            output_delta: false,
            output_omitted: false,
            title,
            language,
            adapter,
            config_id: req.config_id.clone(),
            launch: Some(req.launch.clone()),
            state: IdeDebugState::Starting,
            stop_seq: 0,
            stopped_reason: None,
            active_thread_id: None,
            active_frame_id: None,
            paused_file: None,
            paused_line: None,
            selected_frame_file: None,
            selected_frame_line: None,
            threads: Vec::new(),
            stack_frames: Vec::new(),
            scopes: Vec::new(),
            inline_values: Vec::new(),
            breakpoints: req.breakpoints.clone(),
            output: Vec::new(),
            error: None,
            error_kind: None,
            error_ecosystem: None,
            target_root: Some(req.target.root.clone()).filter(|r| !r.is_empty()),
            supports_set_variable: false,
            supports_hot_swap: false,
            supports_read_memory: false,
            supports_disassemble: false,
            steps: Vec::new(),
            current_step: None,
            targets: Vec::new(),
        };
        let initial_break_exc = req.break_on_exceptions;
        let is_attach = req.launch.attach_pid.is_some()
            || req.launch.attach_port.is_some()
            || req.launch.attach_process_name.is_some();
        let initial_fingerprint = super::source_binding::initial_fingerprint_for_target(
            &req.target,
            &req.launch.program,
            is_attach,
        );
        Arc::new_cyclic(|weak| Self {
            self_weak: weak.clone(),
            created_seq,
            owner_user_id,
            bp_root,
            bp_family,
            peers: std::sync::OnceLock::new(),
            orig_req: RwLock::new(req),
            orig_ctx: RwLock::new(ctx),
            snapshot: RwLock::new(initial_snap),
            output_buf: Mutex::new(output_buf),
            temp_run_to_cursor: Mutex::new(None),
            last_bp_stop: Mutex::new(None),
            break_on_exceptions: Mutex::new(initial_break_exc),
            conn: RwLock::new(None),
            events_tx,
            delta_events_tx,
            stops_tx: watch::channel(super::session::DapStopSignal::default()).0,
            initialized_notify: Arc::new(Notify::new()),
            halted_notify: Arc::new(Notify::new()),
            suppress_transient_pause: AtomicBool::new(false),
            restarting: AtomicBool::new(false),
            boot_generation: AtomicU64::new(1),
            boot_gen_tx: watch::channel(1).0,
            lifecycle_lock: tokio::sync::Mutex::new(()),
            output_flush_pending: AtomicBool::new(false),
            state_version: AtomicU64::new(1),
            output_seq: AtomicU64::new(last_seq),
            source_revision: AtomicU64::new(1),
            source_cache: Mutex::new(SourceCache::default()),
            source_binding: RwLock::new(super::source_binding::SessionSourceBindingState {
                fingerprint: initial_fingerprint,
                latest_report: None,
                verified_at_stop_seq: None,
                acknowledged_at_stop_seq: None,
                last_warned_files: Vec::new(),
            }),
            steps: Mutex::new(None),
            targets: Default::default(),
        })
    }

    pub(super) fn upgrade(&self) -> Option<Arc<Self>> {
        self.self_weak.upgrade()
    }

    pub(super) fn is_ssh_target(&self) -> bool {
        let is_ssh_kind = self
            .orig_req
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .target
            .kind
            == IdeTargetKind::Ssh;
        if is_ssh_kind {
            return true;
        }
        self.orig_ctx
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .ssh
            .is_some()
    }

    pub(super) fn source_revision(&self) -> u64 {
        self.source_revision.load(Ordering::Acquire)
    }

    pub(super) fn bump_source_revision(&self) -> u64 {
        let rev = self.source_revision.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut cache) = self.source_cache.lock() {
            cache.entries.clear();
            cache.total_bytes = 0;
        }
        if let Ok(mut binding) = self.source_binding.write() {
            let req = self.orig_req.read().unwrap_or_else(|e| e.into_inner());
            let is_attach = req.launch.attach_pid.is_some()
                || req.launch.attach_port.is_some()
                || req.launch.attach_process_name.is_some();
            if let Some(refreshed) = super::source_binding::initial_fingerprint_for_target(
                &req.target,
                &req.launch.program,
                is_attach,
            ) {
                binding.fingerprint = Some(refreshed);
            }
            binding.latest_report = None;
            binding.verified_at_stop_seq = None;
            binding.acknowledged_at_stop_seq = None;
            binding.last_warned_files.clear();
        }
        rev
    }

    pub(super) fn get_cached_source(
        &self,
        path: &str,
        expected_local_stamp: Option<LocalSourceStamp>,
    ) -> Option<Arc<String>> {
        let rev = self.source_revision.load(Ordering::Acquire);
        let mut cache = self.source_cache.lock().ok()?;
        let next_tick = cache.use_tick.wrapping_add(1);
        cache.use_tick = next_tick;
        let hit = cache.entries.get_mut(path)?;
        if hit.source_revision != rev || hit.local_stamp != expected_local_stamp {
            return None;
        }
        hit.last_used = next_tick;
        Some(Arc::clone(&hit.text))
    }

    pub(super) fn insert_cached_source(
        &self,
        path: String,
        expected_rev: u64,
        local_stamp: Option<LocalSourceStamp>,
        text: Arc<String>,
    ) {
        if self.source_revision.load(Ordering::Acquire) != expected_rev
            || text.len() > MAX_SOURCE_CACHE_BYTES
        {
            return;
        }
        let Ok(mut cache) = self.source_cache.lock() else {
            return;
        };
        if self.source_revision.load(Ordering::Acquire) != expected_rev {
            return;
        }
        if let Some(old) = cache.entries.remove(&path) {
            cache.total_bytes = cache.total_bytes.saturating_sub(old.text.len());
        }
        while cache.entries.len() >= MAX_SOURCE_CACHE_FILES
            || cache.total_bytes.saturating_add(text.len()) > MAX_SOURCE_CACHE_BYTES
        {
            let Some(evict_key) = cache
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = cache.entries.remove(&evict_key) {
                cache.total_bytes = cache.total_bytes.saturating_sub(removed.text.len());
            }
        }
        let tick = cache.use_tick.wrapping_add(1);
        cache.use_tick = tick;
        cache.total_bytes = cache.total_bytes.saturating_add(text.len());
        cache.entries.insert(
            path,
            CachedSourceEntry {
                source_revision: expected_rev,
                local_stamp,
                text,
                last_used: tick,
            },
        );
    }

    fn snapshot_output(&self) -> Vec<IdeDebugOutputEntry> {
        self.output_buf
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .iter()
            .cloned()
            .collect()
    }

    /// Supersede any boot in flight (Stop, Restart) and return the new generation.
    pub(super) fn bump_generation(&self) -> u64 {
        let gen = self.boot_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.boot_gen_tx.send_replace(gen);
        gen
    }

    /// Resolves once Stop or Restart has moved the session past `my_gen`.
    pub(super) async fn superseded(&self, my_gen: u64) {
        let mut rx = self.boot_gen_tx.subscribe();
        if rx.wait_for(|g| *g != my_gen).await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    /// Run a boot step unless the boot is superseded first; the step future is
    /// then dropped, which kills its build's process group and releases the
    /// lifecycle lock instead of making Stop wait out a 15 s adapter timeout.
    pub(super) async fn unless_superseded<T>(
        &self,
        my_gen: u64,
        step: impl std::future::Future<Output = T>,
    ) -> Option<T> {
        if self.boot_generation.load(Ordering::SeqCst) != my_gen {
            return None;
        }
        tokio::select! {
            v = step => Some(v),
            _ = self.superseded(my_gen) => None,
        }
    }

    /// This person's live sessions, this one included (only itself before
    /// registration).
    fn live_peers(&self) -> Vec<Arc<SessionEntry>> {
        let Some(map) = self.peers.get().and_then(Weak::upgrade) else {
            return self.self_weak.upgrade().into_iter().collect();
        };
        let all: Vec<Arc<SessionEntry>> = map.iter().map(|e| Arc::clone(e.value())).collect();
        all.into_iter()
            .filter(|e| e.owner_user_id == self.owner_user_id && !e.is_terminal())
            .collect()
    }

    /// Family and project folder of each live session of this person.
    pub(super) fn peer_roots(&self) -> Vec<(Option<&'static str>, String)> {
        self.live_peers()
            .iter()
            .map(|e| (e.bp_family, e.bp_root.clone()))
            .collect()
    }

    /// A session that starts or ends changes which files the others take:
    /// send theirs again (unchanged files are not resent).
    pub(super) fn resync_peers(&self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        for peer in self.live_peers() {
            if !std::ptr::eq(Arc::as_ptr(&peer), self) {
                rt.spawn(async move {
                    let _ = sync_breakpoints_everywhere(&peer).await;
                });
            }
        }
    }

    pub(super) fn is_terminal(&self) -> bool {
        let state = self
            .snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .state;
        matches!(state, IdeDebugState::Terminated | IdeDebugState::Error)
    }

    fn release_active_netbridge(&self) {
        let mut ctx_guard = self.orig_ctx.write().unwrap_or_else(|e| e.into_inner());
        if let Some(lease) = ctx_guard.netbridge.take() {
            if ctx_guard.dormant_netbridge.is_none() {
                ctx_guard.dormant_netbridge = Some(lease.dormant_handle());
            }
        }
    }

    pub(super) fn disconnect_and_kill(&self) {
        if self.restarting.load(Ordering::SeqCst) {
            return;
        }
        self.release_active_netbridge();
        self.targets.clear();
        if let Some(conn) = self.conn.write().unwrap_or_else(|e| e.into_inner()).take() {
            conn.shutdown_immediately();
        }
    }

    pub(super) fn mark_terminated(&self) {
        if self.restarting.load(Ordering::SeqCst) {
            return;
        }
        self.release_active_netbridge();
        self.mutate_and_broadcast(|snap| {
            if snap.state != IdeDebugState::Error {
                snap.state = IdeDebugState::Terminated;
            }
            skip_unfinished_steps(snap);
            snap.stopped_reason = None;
            snap.paused_line = None;
            snap.selected_frame_file = None;
            snap.selected_frame_line = None;
            snap.threads.clear();
            snap.stack_frames.clear();
            snap.scopes.clear();
            snap.inline_values.clear();
        });
        self.resync_peers();
    }

    pub(super) fn fail_and_evict(
        &self,
        sessions: &DashMap<String, Arc<SessionEntry>>,
        msg: String,
    ) {
        self.fail_with(sessions, msg, None, None);
    }

    /// Fail a session whose start (adapter lookup, build, handshake) errored,
    /// with a machine-readable `error_kind` next to the message so the UI can
    /// offer the next step (install the debugger, open SDKs, show the build).
    pub(super) fn fail_start(&self, sessions: &DashMap<String, Arc<SessionEntry>>, err: &Error) {
        let language = self
            .snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .language
            .clone();
        let failure = classify_start_error(err, &language);
        self.fail_with(
            sessions,
            failure.message,
            failure.kind.map(String::from),
            failure.ecosystem.map(String::from),
        );
    }

    fn fail_with(
        &self,
        sessions: &DashMap<String, Arc<SessionEntry>>,
        msg: String,
        kind: Option<String>,
        ecosystem: Option<String>,
    ) {
        let session_id = self
            .snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .id
            .clone();
        tracing::warn!(
            session_id = %session_id,
            error = %msg,
            "IDE debug session failed"
        );
        self.disconnect_and_kill();
        self.mutate_and_broadcast(|snap| {
            snap.state = IdeDebugState::Error;
            skip_unfinished_steps(snap);
            snap.threads.clear();
            snap.stack_frames.clear();
            snap.scopes.clear();
            snap.inline_values.clear();
            snap.error = Some(msg);
            snap.error_kind = kind;
            snap.error_ecosystem = ecosystem;
        });
        self.resync_peers();
        evict_terminated_sessions(sessions);
    }

    pub(super) fn read_snapshot(&self) -> IdeDebugSessionSnapshot {
        let mut snap = self
            .snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        snap.output = self.snapshot_output();
        snap.state_version = self.state_version.load(Ordering::Acquire);
        snap.output_seq = snap.output.last().map_or(0, |entry| entry.seq);
        snap.output_delta = false;
        snap.output_omitted = false;
        snap
    }

    pub(super) fn mutate_and_broadcast(
        &self,
        f: impl FnOnce(&mut IdeDebugSessionSnapshot),
    ) -> IdeDebugSessionSnapshot {
        self.mutate_and_broadcast_if(|snap| {
            f(snap);
            true
        })
        .unwrap_or_else(|| self.read_snapshot())
    }

    pub(super) fn mutate_and_broadcast_if(
        &self,
        f: impl FnOnce(&mut IdeDebugSessionSnapshot) -> bool,
    ) -> Option<IdeDebugSessionSnapshot> {
        let base = {
            let mut snap = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
            if !f(&mut snap) {
                return None;
            }
            snap.revision = snap.revision.saturating_add(1);
            let new_sv = self.state_version.fetch_add(1, Ordering::SeqCst) + 1;
            snap.state_version = new_sv;
            snap.output_seq = self.output_seq.load(Ordering::Acquire);
            snap.output_delta = false;
            snap.output_omitted = false;
            snap.clone()
        };
        let signal = super::session::DapStopSignal {
            stop_seq: base.stop_seq,
            ended: matches!(base.state, IdeDebugState::Terminated | IdeDebugState::Error),
        };
        self.stops_tx
            .send_if_modified(|s| std::mem::replace(s, signal) != signal);
        let mut updated = base;
        updated.output = self.snapshot_output();
        updated.output_seq = updated.output.last().map_or(0, |entry| entry.seq);
        if self.delta_events_tx.receiver_count() > 0 {
            let mut delta = updated.clone();
            // The SSE stream closes on this frame. Include the final output
            // even if a coalesced delta is still waiting to flush.
            if !signal.ended {
                delta.output.clear();
                delta.output_omitted = true;
            }
            let _ = self.delta_events_tx.send(Arc::new(delta));
        }
        if self.events_tx.receiver_count() > 0 {
            let _ = self.events_tx.send(updated.clone());
        }
        Some(updated)
    }

    pub(super) fn append_output(self: &Arc<Self>, category: &str, text: String) {
        if text.is_empty() {
            return;
        }
        let clipped = if text.len() > 16_384 {
            let end = text.floor_char_boundary(16_384);
            format!("{}…\n", &text[..end])
        } else {
            text
        };
        if let Some(run) = self
            .steps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            super::session_steps::capture_step_output(run, &clipped);
        }
        let seq = {
            let mut buf = self.output_buf.lock().unwrap_or_else(|e| e.into_inner());
            if buf.entries.len() >= MAX_DEBUG_OUTPUT {
                if let Some(removed) = buf.entries.pop_front() {
                    buf.total_bytes = buf.total_bytes.saturating_sub(removed.text.len());
                }
            }
            // Assigned under the buffer lock so ring order and `seq` order agree.
            let seq = self.output_seq.fetch_add(1, Ordering::SeqCst) + 1;
            buf.total_bytes = buf.total_bytes.saturating_add(clipped.len());
            buf.entries.push_back(IdeDebugOutputEntry {
                category: category.to_string(),
                text: clipped,
                seq,
            });
            while buf.total_bytes > MAX_DEBUG_OUTPUT_BYTES && buf.entries.len() > 1 {
                if let Some(removed) = buf.entries.pop_front() {
                    buf.total_bytes = buf.total_bytes.saturating_sub(removed.text.len());
                }
            }
            if self.delta_events_tx.receiver_count() == 0
                && !self.output_flush_pending.load(Ordering::Acquire)
            {
                buf.last_flushed_seq = seq;
            }
            seq
        };
        {
            let mut snap = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
            snap.revision = snap.revision.saturating_add(1);
            snap.output_seq = seq;
        }
        self.schedule_output_flush();
    }

    fn take_output_delta(&self) -> (Vec<IdeDebugOutputEntry>, u64) {
        let mut buf = self.output_buf.lock().unwrap_or_else(|e| e.into_inner());
        let prev = buf.last_flushed_seq;
        let tail: Vec<IdeDebugOutputEntry> = buf
            .entries
            .iter()
            .filter(|e| e.seq > prev)
            .cloned()
            .collect();
        let max_seq = tail.last().map_or(prev, |e| e.seq);
        if max_seq > prev {
            buf.last_flushed_seq = max_seq;
        }
        (tail, max_seq)
    }

    fn flush_output_to_watchers(&self) {
        if self.events_tx.receiver_count() > 0 {
            let _ = self.events_tx.send(self.read_snapshot());
        }
        if self.delta_events_tx.receiver_count() > 0 {
            let (tail, max_seq) = self.take_output_delta();
            if !tail.is_empty() {
                let mut delta = self
                    .snapshot
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                delta.output = tail;
                delta.state_version = self.state_version.load(Ordering::Acquire);
                delta.output_seq = max_seq;
                delta.output_delta = true;
                delta.output_omitted = false;
                let _ = self.delta_events_tx.send(Arc::new(delta));
            }
        }
    }

    /// Broadcast at most one snapshot per [`OUTPUT_COALESCE`] for a burst of
    /// output lines, and nothing at all while no one is watching.
    fn schedule_output_flush(self: &Arc<Self>) {
        if (self.events_tx.receiver_count() == 0 && self.delta_events_tx.receiver_count() == 0)
            || self.output_flush_pending.swap(true, Ordering::AcqRel)
        {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            self.output_flush_pending.store(false, Ordering::Release);
            self.flush_output_to_watchers();
            return;
        };
        let me = Arc::clone(self);
        rt.spawn(async move {
            tokio::time::sleep(OUTPUT_COALESCE).await;
            // Clear first: a line appended after this schedules the next flush.
            me.output_flush_pending.store(false, Ordering::Release);
            me.flush_output_to_watchers();
        });
    }

    /// The connection commands and inspection use: the js-debug child target in
    /// focus, else the session's own connection.
    pub(super) fn active_conn(&self) -> Result<Arc<ActiveConnection>> {
        match self.targets.focused() {
            Some(conn) => Ok(conn),
            None => self.active_root(),
        }
    }

    /// The session's own connection (for js-debug, the parent of every child target).
    pub(super) fn active_root(&self) -> Result<Arc<ActiveConnection>> {
        self.conn
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| Error::Conflict("debug session is no longer connected".into()))
    }
}

#[cfg(test)]
mod perf_tests {
    use super::*;
    use crate::dap::session::DapManager;
    use crate::dap::wire::{DapMessage, DapReader, DapWriter};
    use crate::types::{IdeDebugLaunchSpec, IdeTargetSpec};
    use serde_json::json;

    fn test_entry(id: &str) -> Arc<SessionEntry> {
        let req = IdeStartDebugReq {
            target: IdeTargetSpec::local("/tmp"),
            language: "go".into(),
            launch: IdeDebugLaunchSpec {
                program: "/tmp/main.go".into(),
                ..IdeDebugLaunchSpec::default()
            },
            ..IdeStartDebugReq::default()
        };
        let meta = (id.to_string(), "T".into(), "go".into(), "dlv".into());
        SessionEntry::new(1, meta, Vec::new(), req, DapStartContext::new())
    }

    #[test]
    fn output_ingress_bounds_bytes_and_emits_single_truncation_line() {
        let entry = test_entry("dbg_ingress_cap");
        let ingress = OutputIngress::new();
        let make_chunk = |prefix: &str, fill: char| {
            let mut s = String::with_capacity(250 * 1024);
            s.push_str(prefix);
            while s.len() < 250 * 1024 {
                s.push(fill);
            }
            s
        };
        ingress.push("stdout", &make_chunk("chunk-1-", 'a'));
        ingress.push("stdout", &make_chunk("chunk-2-", 'b'));
        ingress.push("stdout", &make_chunk("chunk-3-", 'c'));
        {
            let buf = ingress.buf.lock().unwrap();
            assert!(buf.total_bytes <= MAX_OUTPUT_INGRESS_BYTES);
            assert!(buf.truncated);
        }
        ingress.drain_into(&entry);
        let snap = entry.read_snapshot();
        let trunc_count = snap
            .output
            .iter()
            .filter(|o| o.category == "console" && o.text == "[output truncated]\n")
            .count();
        assert_eq!(trunc_count, 1);
        assert!(!snap.output.iter().any(|o| o.text.starts_with("chunk-1-")));
        assert!(snap.output.iter().any(|o| o.text.starts_with("chunk-2-")));
        assert!(snap.output.iter().any(|o| o.text.starts_with("chunk-3-")));
    }

    #[tokio::test]
    async fn wire_routes_output_to_ingress_without_blocking_ordered_events_or_replies() {
        let entry = test_entry("dbg_wire_split");
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (cr, cw) = tokio::io::split(client_io);
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let ingress = OutputIngress::new();
        let wire = DapWireClient::spawn_with_output(
            Box::new(cr),
            Box::new(cw),
            ev_tx,
            Some(Arc::clone(&ingress)),
        );

        let srv = tokio::spawn(async move {
            let (sr, sw) = tokio::io::split(server_io);
            let mut r = DapReader::new(sr);
            let mut w = DapWriter::new(sw);
            w.send_event(
                "output",
                Some(json!({ "category": "telemetry", "output": "ignore-me\n" })),
            )
            .await
            .unwrap();
            w.send_event(
                "output",
                Some(json!({ "category": "stdout", "output": "hello-stdout\n" })),
            )
            .await
            .unwrap();
            w.send_event("stopped", Some(json!({ "reason": "step", "threadId": 1 })))
                .await
                .unwrap();
            if let Some(DapMessage::Request(req)) = r.next_message().await.unwrap() {
                w.send_response(
                    req.seq,
                    &req.command,
                    Ok(Some(json!({ "threads": [{ "id": 1, "name": "main" }] }))),
                )
                .await
                .unwrap();
            }
        });

        let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.event, "stopped");
        let resp = wire.request("threads", Some(json!({}))).await.unwrap();
        assert!(resp.success);
        ingress.drain_into(&entry);
        let snap = entry.read_snapshot();
        assert!(snap
            .output
            .iter()
            .any(|o| o.category == "stdout" && o.text == "hello-stdout\n"));
        assert!(!snap.output.iter().any(|o| o.text.contains("ignore-me")));
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn state_version_and_delta_output_tails_and_omitted_state_deltas() {
        let mgr = DapManager::new(std::env::temp_dir().join("otto-dap-delta-test"));
        let entry = test_entry("dbg_deltas");
        mgr.sessions.insert("dbg_deltas".into(), Arc::clone(&entry));

        let snap0 = entry.read_snapshot();
        assert_eq!(snap0.state_version, 1);
        assert_eq!(snap0.output_seq, 0);

        entry.append_output("stdout", "line-1\n".into());
        let snap1 = entry.read_snapshot();
        assert_eq!(snap1.state_version, 1);
        assert_eq!(snap1.output_seq, 1);

        let (initial, mut delta_rx) = mgr.subscribe_deltas("dbg_deltas").unwrap();
        assert_eq!(initial.output.len(), 1);
        assert_eq!(initial.output[0].text, "line-1\n");
        assert!(!initial.output_delta);
        assert!(!initial.output_omitted);

        entry.append_output("stdout", "line-2\n".into());
        entry.append_output("stdout", "line-3\n".into());

        let out_delta = tokio::time::timeout(Duration::from_secs(2), delta_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(out_delta.output_delta);
        assert!(!out_delta.output_omitted);
        assert_eq!(out_delta.state_version, 1);
        assert_eq!(out_delta.output_seq, 3);
        let texts: Vec<&str> = out_delta.output.iter().map(|o| o.text.as_str()).collect();
        assert_eq!(texts, vec!["line-2\n", "line-3\n"]);

        entry.mutate_and_broadcast(|s| s.state = IdeDebugState::Paused);
        let state_delta = tokio::time::timeout(Duration::from_secs(2), delta_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(state_delta.state, IdeDebugState::Paused);
        assert_eq!(state_delta.state_version, 2);
        assert_eq!(state_delta.output_seq, 3);
        assert!(state_delta.output.is_empty());
        assert!(state_delta.output_omitted);
        assert!(!state_delta.output_delta);
    }

    #[test]
    fn source_cache_caps_at_16_files_and_4_mib_and_invalidates_on_revision_bump() {
        let entry = test_entry("dbg_src_cache");
        for i in 0..18 {
            entry.insert_cached_source(format!("/f{i}.go"), 1, None, Arc::new(format!("file {i}")));
        }
        {
            let guard = entry.source_cache.lock().unwrap();
            assert_eq!(guard.entries.len(), MAX_SOURCE_CACHE_FILES);
        }
        assert!(entry.get_cached_source("/f0.go", None).is_none());
        assert!(entry.get_cached_source("/f17.go", None).is_some());

        let big_entry = test_entry("dbg_src_bytes");
        let big = Arc::new("x".repeat(1_800_000));
        big_entry.insert_cached_source("/a.go".into(), 1, None, Arc::clone(&big));
        big_entry.insert_cached_source("/b.go".into(), 1, None, Arc::clone(&big));
        big_entry.insert_cached_source("/c.go".into(), 1, None, Arc::clone(&big));
        {
            let guard = big_entry.source_cache.lock().unwrap();
            assert!(guard.total_bytes <= MAX_SOURCE_CACHE_BYTES);
            assert_eq!(guard.entries.len(), 2);
        }
        assert!(big_entry.get_cached_source("/a.go", None).is_none());
        assert!(big_entry.get_cached_source("/b.go", None).is_some());
        assert!(big_entry.get_cached_source("/c.go", None).is_some());

        let new_rev = big_entry.bump_source_revision();
        assert_eq!(new_rev, 2);
        assert!(big_entry.get_cached_source("/b.go", None).is_none());
        big_entry.insert_cached_source("/stale.go".into(), 1, None, Arc::new("stale".into()));
        assert!(big_entry.get_cached_source("/stale.go", None).is_none());
    }
}
