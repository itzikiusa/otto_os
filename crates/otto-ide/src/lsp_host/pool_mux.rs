//! Multiplexing JSON-RPC actor (`Mux` + `run_actor`) for pooled LSP servers.
//!
//! Scopes `workspaceFolders` and `rootUri` strictly to the server's single
//! module root (`self.key.root`) so multi-repository projects never ask one
//! language server to index dozens of sibling repositories.

#[path = "pool_mux_rpc.rs"]
mod pool_mux_rpc;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::extract::ws::Utf8Bytes;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::pool::{
    Ctl, Data, EvictReason, LspPool, PoolKey, ServerIo, POST_DOC_IDLE_GRACE, SERVER_CAPACITY,
};
#[cfg(unix)]
use super::pool_spawn::{kill_process_group_sync, terminate_process_group};

/// Maximum unread stdout bytes buffered between the reader task and the mux actor (`I20`).
const STDOUT_QUEUE_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Maximum unread server→client bytes queued per attached WebSocket before detaching (`I20`).
const CLIENT_QUEUE_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Minimum interval between global RSS sweeps across all active LSP mux actors (`I19`).
const RSS_SWEEP_MIN_GAP: Duration = Duration::from_secs(14);

static RSS_SWEEP_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn last_rss_sweep() -> &'static Mutex<Option<std::time::Instant>> {
    static LAST: OnceLock<Mutex<Option<std::time::Instant>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(None))
}

struct RssSweepGuard;
impl Drop for RssSweepGuard {
    fn drop(&mut self) {
        RSS_SWEEP_IN_FLIGHT.store(false, Ordering::Release);
    }
}

/// Coalesce global RSS budget checks across all mux actors and run off-actor so
/// no server's JSON-RPC dispatch loop pauses during process RSS sampling (`I19`).
fn maybe_spawn_rss_sweep(pool: &Arc<LspPool>, protect: Option<PoolKey>) {
    {
        let mut last = last_rss_sweep().lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < RSS_SWEEP_MIN_GAP) {
            return;
        }
        if RSS_SWEEP_IN_FLIGHT
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let pool_cl = Arc::clone(pool);
    tokio::task::spawn_blocking(move || {
        let _guard = RssSweepGuard;
        pool_cl.enforce_rss_budget(protect.as_ref());
    });
}

#[cfg(unix)]
struct PgidDropGuard(Option<u32>);

#[cfg(unix)]
impl Drop for PgidDropGuard {
    fn drop(&mut self) {
        if let Some(pgid) = self.0 {
            kill_process_group_sync(pgid);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_actor(
    pool: Arc<LspPool>,
    key: PoolKey,
    gen: u64,
    io: ServerIo,
    mut ctl_rx: mpsc::UnboundedReceiver<Ctl>,
    mut data_rx: mpsc::Receiver<Data>,
    ingress_bytes: Arc<AtomicUsize>,
    ingress_drained: Arc<tokio::sync::Notify>,
    open_docs: Arc<AtomicUsize>,
    _active_clients: Arc<AtomicUsize>,
    last_active: Arc<AtomicU64>,
    owner_is_root: bool,
    go_build_tags: Vec<String>,
    vue_tsdk: Option<String>,
) {
    let ServerIo {
        reader,
        writer,
        child,
    } = io;
    #[cfg(unix)]
    let child_pgid = child.as_ref().and_then(tokio::process::Child::id);
    #[cfg(unix)]
    let _pgid_guard = PgidDropGuard(child_pgid);

    let (w_tx, mut w_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let backlog = Arc::new(AtomicUsize::new(0));
    let drained = Arc::new(tokio::sync::Notify::new());
    let writer_task = {
        let (backlog, drained) = (Arc::clone(&backlog), Arc::clone(&drained));
        tokio::spawn(async move {
            let mut writer = writer;
            while let Some(body) = w_rx.recv().await {
                let mut res =
                    crate::jsonrpc_framing::write_frame_bytes_no_flush(&mut writer, &body).await;
                backlog.fetch_sub(body.len(), Ordering::AcqRel);
                drained.notify_one();
                if res.is_ok() {
                    // Drain any already-queued frames into the buffered writer before flushing once.
                    let mut batch = 1usize;
                    while batch < 64 {
                        match w_rx.try_recv() {
                            Ok(next) => {
                                let n = next.len();
                                res = crate::jsonrpc_framing::write_frame_bytes_no_flush(
                                    &mut writer,
                                    &next,
                                )
                                .await;
                                backlog.fetch_sub(n, Ordering::AcqRel);
                                drained.notify_one();
                                if res.is_err() {
                                    break;
                                }
                                batch += 1;
                            }
                            Err(_) => break,
                        }
                    }
                }
                if res.is_ok() {
                    res = writer.flush().await;
                }
                if let Err(e) = res {
                    tracing::debug!("lsp: stdin write closed: {e}");
                    break;
                }
            }
        })
    };
    let (r_tx, mut r_rx) = mpsc::channel::<Vec<u8>>(SERVER_CAPACITY);
    let stdout_backlog = Arc::new(AtomicUsize::new(0));
    let stdout_drained = Arc::new(tokio::sync::Notify::new());
    let reader_task = {
        let stdout_backlog = Arc::clone(&stdout_backlog);
        let stdout_drained = Arc::clone(&stdout_drained);
        tokio::spawn(async move {
            let mut reader = reader;
            loop {
                // Enforce byte budget on the stdout→actor channel (`I20`), while always
                // allowing at least one frame through when backlog == 0 so a large frame
                // cannot deadlock.
                while stdout_backlog.load(Ordering::Acquire) >= STDOUT_QUEUE_MAX_BYTES {
                    stdout_drained.notified().await;
                }
                match crate::jsonrpc_framing::read_frame_or_skip(&mut reader).await {
                    Ok(Some(crate::jsonrpc_framing::Frame::Body(body))) => {
                        let n = body.len();
                        stdout_backlog.fetch_add(n, Ordering::AcqRel);
                        if r_tx.send(body).await.is_err() {
                            stdout_backlog.fetch_sub(n, Ordering::AcqRel);
                            break;
                        }
                    }
                    // One response over the 16 MiB cap fails that request for its
                    // editor; the shared server keeps serving every other socket.
                    Ok(Some(crate::jsonrpc_framing::Frame::Oversized { len, head })) => {
                        tracing::warn!(len, "lsp: skipped an oversized server message");
                        if let Some(err) = oversized_response_error(&head, len) {
                            let n = err.len();
                            stdout_backlog.fetch_add(n, Ordering::AcqRel);
                            if r_tx.send(err).await.is_err() {
                                stdout_backlog.fetch_sub(n, Ordering::AcqRel);
                                break;
                            }
                        }
                    }
                    Ok(None) => {
                        tracing::debug!("lsp: server stdout closed");
                        break;
                    }
                    Err(e) => {
                        tracing::warn!("lsp: stdout framing error: {e}");
                        break;
                    }
                }
            }
        })
    };

    let mut mux = Mux::new(
        key.clone(),
        w_tx,
        Arc::clone(&backlog),
        open_docs,
        last_active,
        Arc::clone(&pool.activity_seq),
        owner_is_root,
        go_build_tags,
        vue_tsdk,
    );
    let write_cap = pool.write_cap;
    let mut idle_at: Option<Instant> = if _active_clients.load(Ordering::Acquire) == 0 {
        Some(Instant::now() + pool.idle.min(POST_DOC_IDLE_GRACE))
    } else {
        None
    };
    let mut evicted: Option<EvictReason> = None;
    let mut rss_tick = tokio::time::interval(Duration::from_secs(15));
    rss_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let _ = rss_tick.tick().await;

    loop {
        let has_room = backlog.load(Ordering::Acquire) < write_cap;
        tokio::select! {
            biased;
            c = ctl_rx.recv() => match c {
                Some(Ctl::Attach { client, tx }) => mux.attach(client, tx),
                Some(Ctl::Detach { client }) => mux.detach(client),
                Some(Ctl::WatchedFile { uri, change_type }) => mux.on_watched_file(&uri, change_type),
                Some(Ctl::WatchedFiles(changes)) => mux.on_watched_files(&changes),
                Some(Ctl::Evict(reason)) => {
                    evicted = Some(reason);
                    break;
                }
                None => break,
            },
            d = data_rx.recv(), if has_room => match d {
                Some(Data { client, text, reserved_bytes }) => {
                    if reserved_bytes > 0 {
                        ingress_bytes.fetch_sub(reserved_bytes, Ordering::AcqRel);
                        ingress_drained.notify_waiters();
                    }
                    mux.on_client(client, &text);
                }
                None => break,
            },
            _ = drained.notified(), if !has_room => {}
            s = r_rx.recv() => match s {
                Some(body) => {
                    let n = body.len();
                    stdout_backlog.fetch_sub(n, Ordering::AcqRel);
                    stdout_drained.notify_one();
                    if !mux.on_server(&body) {
                        break;
                    }
                }
                None => break,
            },
            _ = rss_tick.tick() => {
                let protect = (!mux.clients.is_empty()).then(|| key.clone());
                maybe_spawn_rss_sweep(&pool, protect);
            }
            _ = tokio::time::sleep_until(idle_at.unwrap_or_else(Instant::now)), if idle_at.is_some() => {
                let mut entries = pool.lock();
                if mux.clients.is_empty() && ctl_rx.is_empty() {
                    if entries.get(&key).is_some_and(|e| e.gen == gen) {
                        entries.remove(&key);
                    }
                    ctl_rx.close();
                    tracing::debug!(lang = key.lang.as_str(), root = key.root.as_str(), "lsp: idle server reaped");
                    break;
                }
                idle_at = None;
                continue;
            }
        }
        if mux.clients.is_empty() {
            let delay = if mux.docs.is_empty() {
                pool.idle.min(POST_DOC_IDLE_GRACE)
            } else {
                pool.idle
            };
            idle_at.get_or_insert_with(|| Instant::now() + delay);
        } else {
            idle_at = None;
        }
    }

    data_rx.close();
    while let Ok(d) = data_rx.try_recv() {
        if d.reserved_bytes > 0 {
            ingress_bytes.fetch_sub(d.reserved_bytes, Ordering::AcqRel);
        }
    }
    ingress_drained.notify_waiters();

    pool.remove_if(&key, gen);
    if let Some(reason) = evicted {
        mux.notify_evicted(reason);
    }
    mux.clients.clear();
    reader_task.abort();
    if evicted.is_some() {
        writer_task.abort();
        drop(mux);
        if let Some(mut child) = child {
            #[cfg(unix)]
            if let Some(pgid) = child_pgid {
                kill_process_group_sync(pgid);
            }
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(150), child.wait()).await;
        }
        return;
    }
    mux.to_server(&json!({"jsonrpc": "2.0", "id": "otto-pool-shutdown", "method": "shutdown"}));
    mux.to_server(&json!({"jsonrpc": "2.0", "method": "exit"}));
    drop(mux);
    let _ = tokio::time::timeout(Duration::from_millis(150), writer_task).await;
    if let Some(mut child) = child {
        if tokio::time::timeout(Duration::from_millis(150), child.wait())
            .await
            .is_err()
        {
            #[cfg(unix)]
            if let Some(pgid) = child_pgid {
                terminate_process_group(pgid);
            }
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(150), child.wait()).await;
        } else {
            #[cfg(unix)]
            if let Some(pgid) = child_pgid {
                terminate_process_group(pgid);
            }
        }
    }
}

/// A JSON-RPC error response standing in for a response too large to forward,
/// when the head of the skipped body names its (pool-assigned) id: `id` must
/// be the first member, or follow `"jsonrpc":"2.0"`, so a nested `id` inside a
/// `result` is never mistaken for it.
fn oversized_response_error(head: &[u8], len: usize) -> Option<Vec<u8>> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r#"^\s*\{\s*(?:"jsonrpc"\s*:\s*"2\.0"\s*,\s*)?"id"\s*:\s*(-?\d+|"(?:[^"\\]|\\.)*")\s*,\s*"(?:result|error)""#,
        )
        .expect("static LSP response id regex")
    });
    let text = String::from_utf8_lossy(head);
    let id: Value = serde_json::from_str(re.captures(&text)?.get(1)?.as_str()).ok()?;
    serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32603,
            "message": format!("language server response too large ({len} bytes, over the 16 MiB cap)"),
        },
    }))
    .ok()
}

struct Client {
    tx: mpsc::Sender<Utf8Bytes>,
    open: HashSet<String>,
    /// FIFO sizes of frames currently queued in `tx`, pruned against live
    /// channel occupancy (`max_capacity - capacity`) to enforce `CLIENT_QUEUE_MAX_BYTES` (`I20`).
    frame_sizes: VecDeque<usize>,
    queued_bytes: usize,
}

impl Client {
    fn sync_occupancy(&mut self) -> usize {
        let in_channel = self.tx.max_capacity().saturating_sub(self.tx.capacity());
        while self.frame_sizes.len() > in_channel {
            if let Some(old) = self.frame_sizes.pop_front() {
                self.queued_bytes = self.queued_bytes.saturating_sub(old);
            }
        }
        in_channel
    }

    fn can_enqueue(&mut self, len: usize) -> bool {
        if self.tx.capacity() == 0 {
            return false;
        }
        let in_channel = self.sync_occupancy();
        // Allow at least 1 frame through even if larger than the budget, then enforce cap.
        !(in_channel > 0 && self.queued_bytes.saturating_add(len) > CLIENT_QUEUE_MAX_BYTES)
    }

    fn push_checked(&mut self, frame: Utf8Bytes, len: usize) -> bool {
        if self.tx.try_send(frame).is_err() {
            return false;
        }
        self.frame_sizes.push_back(len);
        self.queued_bytes = self.queued_bytes.saturating_add(len);
        true
    }

    fn try_enqueue(&mut self, frame: Utf8Bytes) -> bool {
        let len = frame.len();
        self.can_enqueue(len) && self.push_checked(frame, len)
    }
}

enum Init {
    NotStarted,
    Pending {
        pool_id: u64,
        waiters: Vec<(u64, Value)>,
    },
    Done(Value),
}

struct Mux {
    key: PoolKey,
    canon_root: Option<PathBuf>,
    to_server_tx: mpsc::UnboundedSender<Vec<u8>>,
    backlog: Arc<AtomicUsize>,
    open_docs: Arc<AtomicUsize>,
    last_active: Arc<AtomicU64>,
    activity_seq: Arc<AtomicU64>,
    owner_is_root: bool,
    go_build_tags: Vec<String>,
    vue_tsdk: Option<String>,
    /// A root owner's rust-analyzer settings (the editor's `initializationOptions`, then
    /// each `workspace/didChangeConfiguration`): the answer to the server's
    /// `workspace/configuration`, which is how rust-analyzer reads a changed setting.
    rust_settings: Value,
    /// Last `workspace/didChangeConfiguration` payload sent to the server, used to
    /// deduplicate identical configuration pushes so `gopls` never reloads snapshots unnecessarily.
    last_sent_config: Option<Value>,
    /// Last opened `(version, sha256(text))` per open document URI, used to skip redundant
    /// synthetic `didClose`+`didOpen` reloads when the same client sends an identical `didOpen`.
    doc_fingerprints: HashMap<String, (Option<i64>, [u8; 32])>,
    clients: BTreeMap<u64, Client>,
    pending: HashMap<u64, (u64, Value)>,
    server_reqs: HashMap<String, (u64, Value)>,
    /// The client whose `workspace/executeCommand` went out last: the command's edit is its.
    exec_client: Option<u64>,
    init: Init,
    initialized_sent: bool,
    docs: HashMap<String, usize>,
    next_id: u64,
}

impl Mux {
    #[allow(clippy::too_many_arguments)]
    fn new(
        key: PoolKey,
        to_server_tx: mpsc::UnboundedSender<Vec<u8>>,
        backlog: Arc<AtomicUsize>,
        open_docs: Arc<AtomicUsize>,
        last_active: Arc<AtomicU64>,
        activity_seq: Arc<AtomicU64>,
        owner_is_root: bool,
        go_build_tags: Vec<String>,
        vue_tsdk: Option<String>,
    ) -> Self {
        #[allow(clippy::disallowed_methods)]
        let canon_root = key
            .ssh
            .is_none()
            .then(|| {
                std::fs::canonicalize(&key.root).ok().or_else(|| {
                    otto_core::secret_paths::canonicalize_prospective(std::path::Path::new(
                        &key.root,
                    ))
                })
            })
            .flatten();
        Self {
            key,
            canon_root,
            to_server_tx,
            backlog,
            open_docs,
            last_active,
            activity_seq,
            owner_is_root,
            go_build_tags,
            vue_tsdk,
            rust_settings: Value::Null,
            last_sent_config: None,
            doc_fingerprints: HashMap::new(),
            clients: BTreeMap::new(),
            pending: HashMap::new(),
            server_reqs: HashMap::new(),
            exec_client: None,
            init: Init::NotStarted,
            initialized_sent: false,
            docs: HashMap::new(),
            next_id: 1,
        }
    }

    fn touch(&self) {
        let tick = self.activity_seq.fetch_add(1, Ordering::Relaxed);
        self.last_active.store(tick, Ordering::Release);
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn to_server(&self, v: &Value) {
        if let Ok(bytes) = serde_json::to_vec(v) {
            self.queue_write(bytes);
        }
    }

    fn to_server_raw(&self, text: &str) {
        self.queue_write(text.as_bytes().to_vec());
    }

    fn queue_write(&self, bytes: Vec<u8>) {
        let n = bytes.len();
        self.backlog.fetch_add(n, Ordering::AcqRel);
        if self.to_server_tx.send(bytes).is_err() {
            self.backlog.fetch_sub(n, Ordering::AcqRel);
        }
    }

    fn send_client(&mut self, client: u64, frame: impl Into<Utf8Bytes>) {
        let ok = match self.clients.get_mut(&client) {
            Some(c) => c.try_enqueue(frame.into()),
            None => true,
        };
        if !ok {
            tracing::warn!(client, "lsp: socket fell behind; detaching it");
            self.detach(client);
        }
    }

    /// Share one immutable refcounted [`Utf8Bytes`] notification frame across
    /// multiple subscribers (`I20`), checking capacity before cloning and
    /// detaching any subscriber that exceeds the byte or frame budget.
    pub(super) fn broadcast_shared(&mut self, targets: &[u64], frame: Utf8Bytes) {
        if targets.is_empty() {
            return;
        }
        let len = frame.len();
        let mut shared = Some(frame);
        for (idx, &client) in targets.iter().enumerate() {
            let is_last = idx + 1 == targets.len();
            let ok = match self.clients.get_mut(&client) {
                Some(c) => {
                    if c.can_enqueue(len) {
                        let msg = if is_last {
                            shared.take()
                        } else {
                            shared.clone()
                        };
                        msg.is_some_and(|m| c.push_checked(m, len))
                    } else {
                        false
                    }
                }
                None => true,
            };
            if !ok {
                tracing::warn!(client, "lsp: socket fell behind; detaching it");
                self.detach(client);
            }
        }
    }

    fn attach(&mut self, client: u64, tx: mpsc::Sender<Utf8Bytes>) {
        self.touch();
        self.clients.insert(
            client,
            Client {
                tx,
                open: HashSet::new(),
                frame_sizes: VecDeque::new(),
                queued_bytes: 0,
            },
        );
    }

    fn detach(&mut self, client: u64) {
        let Some(c) = self.clients.remove(&client) else {
            return;
        };
        self.touch();
        for uri in c.open {
            self.release_doc(&uri);
        }
        let orphaned: Vec<String> = self
            .server_reqs
            .iter()
            .filter(|(_, (c, _))| *c == client)
            .map(|(k, _)| k.clone())
            .collect();
        for k in orphaned {
            if let Some((_, id)) = self.server_reqs.remove(&k) {
                self.to_server(&json!({"jsonrpc": "2.0", "id": id, "result": null}));
            }
        }
        let stale: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, (c, _))| *c == client)
            .map(|(pid, _)| *pid)
            .collect();
        for pid in stale {
            self.pending.remove(&pid);
            self.to_server(
                &json!({"jsonrpc": "2.0", "method": "$/cancelRequest", "params": {"id": pid}}),
            );
        }
        if let Init::Pending { waiters, .. } = &mut self.init {
            waiters.retain(|(c, _)| *c != client);
        }
    }

    fn release_doc(&mut self, uri: &str) {
        let Some(n) = self.docs.get_mut(uri) else {
            return;
        };
        *n -= 1;
        if *n == 0 {
            self.docs.remove(uri);
            self.doc_fingerprints.remove(uri);
            self.open_docs.store(self.docs.len(), Ordering::Release);
            self.to_server(&json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didClose",
                "params": {"textDocument": {"uri": uri}},
            }));
        }
    }

    /// Tell every attached socket why its server is going away, so the editor
    /// can reattach (and say so) instead of silently losing intelligence.
    fn notify_evicted(&mut self, reason: EvictReason) {
        let notice = Utf8Bytes::from(
            json!({
                "jsonrpc": "2.0",
                "method": "otto/lspEvicted",
                "params": {
                    "reason": reason.as_str(),
                    "lang": self.key.lang,
                    "root": self.key.root,
                },
            })
            .to_string(),
        );
        for c in self.clients.values() {
            let _ = c.tx.try_send(notice.clone());
        }
    }

    fn on_watched_file(&mut self, uri: &str, change_type: u8) {
        if !matches!(self.init, Init::Done(_)) {
            return;
        }
        self.to_server(&json!({
            "jsonrpc": "2.0",
            "method": "workspace/didChangeWatchedFiles",
            "params": {
                "changes": [{ "uri": uri, "type": change_type }]
            }
        }));
    }

    fn on_watched_files(&mut self, changes: &[(String, u8)]) {
        if changes.is_empty() || !matches!(self.init, Init::Done(_)) {
            return;
        }
        let arr: Vec<Value> = changes
            .iter()
            .map(|(uri, change_type)| json!({ "uri": uri, "type": change_type }))
            .collect();
        self.to_server(&json!({
            "jsonrpc": "2.0",
            "method": "workspace/didChangeWatchedFiles",
            "params": {
                "changes": arr
            }
        }));
    }
}

#[cfg(test)]
mod oversized_tests {
    use super::oversized_response_error;
    use serde_json::{json, Value};

    #[test]
    fn oversized_response_becomes_an_error_for_its_own_id_only() {
        let head = br#"{"jsonrpc":"2.0","id":42,"result":{"items":[{"id":7"#;
        let err: Value =
            serde_json::from_slice(&oversized_response_error(head, 20_000_000).unwrap()).unwrap();
        assert_eq!(err["id"], json!(42));
        assert_eq!(err["error"]["code"], json!(-32603));
        let s_id = br#"{"id":"r-9","result":[1,2,3"#;
        let err: Value =
            serde_json::from_slice(&oversized_response_error(s_id, 1).unwrap()).unwrap();
        assert_eq!(err["id"], json!("r-9"));
        // `result` first: the only `id` visible is nested, so nothing is guessed.
        assert!(oversized_response_error(br#"{"result":{"id":3},"id":1"#, 1).is_none());
        // A notification has no id to answer.
        assert!(
            oversized_response_error(br#"{"jsonrpc":"2.0","method":"x","params":{"#, 1).is_none()
        );
    }

    #[test]
    fn broadcast_shared_detaches_backlogged_subscriber_without_blocking_healthy_ones() {
        use axum::extract::ws::Utf8Bytes;
        use std::sync::atomic::{AtomicU64, AtomicUsize};
        use std::sync::Arc;
        use tokio::sync::mpsc;

        let (w_tx, _w_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let key = crate::lsp_host::pool::PoolKey {
            owner: "root".into(),
            lang: "typescript".into(),
            root: "/tmp/otto-mux-fanout".into(),
            ssh: None,
            go_build_tags: Vec::new(),
        };
        let mut mux = super::Mux::new(
            key,
            w_tx,
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            true,
            Vec::new(),
            None,
        );
        let (slow_tx, _slow_rx) = mpsc::channel::<Utf8Bytes>(1);
        let (fast_tx, mut fast_rx) = mpsc::channel::<Utf8Bytes>(4);
        mux.attach(1, slow_tx);
        mux.attach(2, fast_tx);

        let first = Utf8Bytes::from(r#"{"jsonrpc":"2.0","method":"n1"}"#);
        let second = Utf8Bytes::from(r#"{"jsonrpc":"2.0","method":"n2"}"#);
        mux.broadcast_shared(&[1, 2], first);
        // Client 1's channel (cap=1) is now full, so the second broadcast must detach it
        // cleanly while still delivering to client 2.
        mux.broadcast_shared(&[1, 2], second);
        assert!(!mux.clients.contains_key(&1));
        assert!(mux.clients.contains_key(&2));
        assert_eq!(
            fast_rx.try_recv().unwrap().as_str(),
            r#"{"jsonrpc":"2.0","method":"n1"}"#
        );
        assert_eq!(
            fast_rx.try_recv().unwrap().as_str(),
            r#"{"jsonrpc":"2.0","method":"n2"}"#
        );
    }
}
