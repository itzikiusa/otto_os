//! Outbound MCP client — Otto connecting *out* to a registered MCP server.
//!
//! Two transports:
//! - **stdio**: spawn `command args` with `env` (incl. keychain-resolved secrets),
//!   speak newline-delimited JSON-RPC 2.0 over the child's stdin/stdout.
//! - **http** (Streamable HTTP): `POST initialize` (capture `Mcp-Session-Id`) →
//!   `POST <op>` (carry the session id). The reqwest client is built with the
//!   **SSRF-validated IP pinned** (`.resolve`) so a DNS rebind can't redirect the
//!   connect — and the configured auth header — to loopback/metadata (design §14
//!   F9). `otto_netguard::redirect_policy()` guards redirect hops.
//!
//! **Sessions (SE-14).** `list_tools` / `call_tool` keep ONE initialized session
//! per client (the stdio child stays up; the HTTP client + pinned IP + session id
//! are reused), so a pooled client (see `McpService`) pays spawn + `initialize`
//! once instead of per call (1–3 s for an `npx` server). A failed or timed-out op
//! drops the session (the child is killed); the next op starts a fresh one. A
//! reused session is retried once, fresh, ONLY when the request provably never
//! reached the server (write failed / stream already closed before we wrote) —
//! a tool call is never replayed after the server may have run it.
//!
//! **Concurrency (perf2/10-mcp R3).** A client parks up to [`SESSION_SLOTS`]
//! sessions. An op takes an idle parked session; when every opened session is
//! busy it waits up to [`BUSY_WAIT`] for one (most ops are far shorter than a
//! spawn), then opens a second parked session in a free slot, and queues with a deadline when
//! all slots are busy. A tool call has no limit of its own; one that runs
//! longer than [`SLOT_HOLD`] goes on outside its slot (at most
//! [`LONG_CALLS`] per server), so it never keeps others from the server.
//! Two concurrent `gateway_call`s to one `npx` server used to pay a fresh
//! 1–3 s spawn for the second; now it reuses the first session or the second
//! slot. `health` is always one-shot (it probes that the server can START).
//! Children are `kill_on_drop`.
//!
//! Hard caps mirror the inward server: 20 s per op except a tool call, 1 MiB
//! body. A tool call ends with its answer, with its server or connection, or
//! when its caller gives it up: the server is then told (`InFlight`).
//! Redaction/row-cap of results happens in the service layer.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// The protocol version Otto offers in `initialize`.
const PROTOCOL_VERSION: &str = "2024-11-05";
/// Versions a server may answer with (MCP version negotiation: a server that
/// no longer speaks the offered one replies with its own). Everything Otto
/// uses — `tools/list` paging, `tools/call`, ping, server→client requests —
/// is unchanged across these; the HTTP transport adds the
/// `MCP-Protocol-Version` header on every later request (see [`http_send`]).
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
/// Bytes of a stdio server's stderr kept for diagnostics ([`StderrTail`]).
const STDERR_TAIL_BYTES: usize = 4096;
/// The limit of opening a session, listing tools and a ping. A tool call has
/// none: what it does may take as long as it needs.
const OP_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a tool call keeps its session slot. After that the slot is free
/// for the next op and the call goes on with its transport.
const SLOT_HOLD: Duration = Duration::from_secs(10);
/// Calls per server that may go on outside a slot. Past it a long call keeps
/// its slot, and other calls wait for their turn.
const LONG_CALLS: usize = 8;
/// How long a server has to end a call its caller gave up, before its process
/// is killed.
const CANCEL_GRACE: Duration = Duration::from_secs(2);
/// The error of an op that found every session in use.
pub(crate) const BUSY: &str = "MCP server busy; try again";
const MAX_BODY_BYTES: usize = 1024 * 1024;
/// Parked (reusable) sessions per client: a second one serves sustained
/// two-way parallelism without a spawn per call; more would only keep idle
/// children alive.
const SESSION_SLOTS: usize = 2;
/// How long an op waits for a busy parked session before opening another.
const BUSY_WAIT: Duration = Duration::from_millis(250);

type SlotGuard<'a> = tokio::sync::MutexGuard<'a, Option<Live>>;

/// Result of a `tools/call`.
pub struct CallResult {
    pub content: Value, // the raw MCP `result` object ({content, isError})
    pub is_error: bool,
    pub bytes: usize,
}

/// A governed call distinguishes admission denial from a transport failure.
#[derive(Debug)]
pub enum CheckedCallError {
    Denied(String),
    Transport(String),
}
impl From<String> for CheckedCallError {
    fn from(value: String) -> Self {
        Self::Transport(value)
    }
}
impl std::fmt::Display for CheckedCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(s) | Self::Transport(s) => f.write_str(s),
        }
    }
}

/// Transport configuration for one server.
pub enum Transport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
    /// The legacy HTTP+SSE transport (`crate::sse_transport`).
    Sse {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

/// A spawned stdio server's handles (boxed: far bigger than the HTTP arm).
struct StdioIo {
    child: Child,
    stdin: ChildStdin,
    reader: BufReader<ChildStdout>,
    stderr: StderrTail,
    /// A request is being written: the server has not seen all of it.
    writing: bool,
}

/// The last [`STDERR_TAIL_BYTES`] a stdio server wrote to stderr, drained by
/// a background task. A server that dies on startup (missing env var, bad
/// token, `npx` package not found) explains itself there; without this the
/// user only ever saw "server closed before responding". Appended — redacted —
/// to handshake and EOF errors ([`StderrTail::annotate`]).
#[derive(Clone)]
struct StderrTail {
    buf: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<u8>>>,
    /// Flips to `true` once the pipe is closed and fully drained.
    drained: tokio::sync::watch::Receiver<bool>,
    /// The server's configured env values: never echoed back in an error.
    secrets: std::sync::Arc<Vec<String>>,
}

impl StderrTail {
    fn spawn(mut stderr: tokio::process::ChildStderr, env: &BTreeMap<String, String>) -> Self {
        use tokio::io::AsyncReadExt;
        let (done, drained) = tokio::sync::watch::channel(false);
        // Short values ("1", "true") would redact ordinary words. Sort longest
        // first so a short secret (e.g. "prod") never partially redacts a longer
        // one ("prod-9f8e7d6c") and leaves the suffix exposed.
        let mut secrets: Vec<String> = env.values().filter(|v| v.len() >= 4).cloned().collect();
        secrets.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        let tail = Self {
            buf: Default::default(),
            drained,
            secrets: std::sync::Arc::new(secrets),
        };
        let buf = std::sync::Arc::clone(&tail.buf);
        tokio::spawn(async move {
            let mut chunk = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                let mut b = buf.lock().unwrap_or_else(|e| e.into_inner());
                b.extend(&chunk[..n]);
                let excess = b.len().saturating_sub(STDERR_TAIL_BYTES);
                b.drain(..excess);
            }
            let _ = done.send(true);
        });
        tail
    }

    /// `error` plus the redacted stderr tail, when there is one. Waits briefly
    /// for a dying server's last stderr bytes to be drained first.
    async fn annotate(&self, error: String) -> String {
        let mut drained = self.drained.clone();
        let _ =
            tokio::time::timeout(Duration::from_millis(250), drained.wait_for(|done| *done)).await;
        match self.render() {
            Some(tail) => format!("{error}; server stderr: {tail}"),
            None => error,
        }
    }

    fn render(&self) -> Option<String> {
        let bytes: Vec<u8> = {
            let b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
            b.iter().copied().collect()
        };
        let mut text = String::from_utf8_lossy(&bytes).trim().to_string();
        if text.is_empty() {
            return None;
        }
        for secret in self.secrets.iter() {
            if text.contains(secret.as_str()) {
                text = text.replace(secret.as_str(), "[redacted]");
            }
        }
        let text = otto_core::redact::redact_text(&text).value;
        // Collapse to one line for health/discovery rows and logs.
        let mut out = String::with_capacity(text.len());
        for word in text.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
        Some(out)
    }
}

/// An initialized, reusable session.
enum Live {
    Stdio {
        io: Box<StdioIo>,
        next_id: i64,
        _permit: tokio::sync::OwnedSemaphorePermit,
    },
    Http {
        client: reqwest::Client,
        session_id: Option<String>,
        /// The negotiated protocol version, sent as `MCP-Protocol-Version`.
        version: String,
        next_id: i64,
        _permit: tokio::sync::OwnedSemaphorePermit,
    },
    Sse {
        session: Box<crate::sse_transport::SseSession>,
        next_id: i64,
        _permit: tokio::sync::OwnedSemaphorePermit,
    },
}

/// Why an op on a live session failed — decides whether a fresh retry is safe
/// and whether the parked transport is still synchronized and reusable.
enum OpError {
    /// The request never reached the server (write failed, or the stream was
    /// already closed before anything was written): safe to retry fresh.
    NotDelivered(String),
    /// The server returned a complete JSON-RPC `error` reply for our request id:
    /// the transport itself is healthy and synchronized, so keep it parked.
    ServerError(String),
    /// Transport/framing failure where the server may have seen the request:
    /// never replay it, and drop the transport.
    Failed(String),
}

pub struct McpClient {
    transport: Transport,
    live: [tokio::sync::Mutex<Option<Live>>; SESSION_SLOTS],
    long_calls: tokio::sync::Semaphore,
}

/// A session with an op on it. Dropped before the op ended (its caller gave
/// up, or its limit passed), it tells the server to stop and closes the
/// transport: an answer nobody read must never meet the next op.
struct InFlight<'a> {
    live: Option<Live>,
    transport: &'a Transport,
    running: bool,
}

impl<'a> InFlight<'a> {
    fn new(live: Live, transport: &'a Transport) -> Self {
        Self {
            live: Some(live),
            transport,
            running: false,
        }
    }

    async fn run(&mut self, request: Value, limit: Option<Duration>) -> Result<Value, OpError> {
        let Some(live) = self.live.as_mut() else {
            return Err(OpError::Failed("the session is closed".into()));
        };
        self.running = true;
        let result = run_on(live, self.transport, request, limit).await;
        self.running = false;
        result
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if let Some(live) = self.live.take().filter(|_| self.running) {
            live.give_up(self.transport);
        }
    }
}

impl Live {
    /// Tell the server that nobody waits for the newest request any more.
    fn give_up(self, transport: &Transport) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let note = |next_id: i64| {
            json!({"jsonrpc":"2.0","method":"notifications/cancelled",
                "params":{"requestId":next_id - 1,"reason":"the caller gave up"}})
        };
        match self {
            Live::Stdio {
                mut io,
                next_id,
                _permit,
            } if !io.writing => {
                rt.spawn(async move {
                    let _permit = _permit;
                    let _ = tokio::time::timeout(CANCEL_GRACE, async {
                        write_line(&mut io.stdin, &note(next_id)).await?;
                        // Read on, so that the server can write; it may go by itself.
                        let mut rest = tokio::io::sink();
                        let gone = tokio::io::copy(&mut io.reader, &mut rest).await;
                        gone.map(|_| ()).map_err(|e| e.to_string())
                    })
                    .await;
                });
            }
            Live::Stdio { .. } => {}
            Live::Http {
                client,
                session_id,
                version,
                next_id,
                _permit,
            } => {
                let Transport::Http { url, headers } = transport else {
                    return;
                };
                let told = http_send(
                    &client,
                    url,
                    headers,
                    note(next_id),
                    session_id,
                    Some(&version),
                    None,
                );
                rt.spawn(async move {
                    let _permit = _permit;
                    let _ = told.await;
                });
            }
            Live::Sse {
                session,
                next_id,
                _permit,
            } => {
                rt.spawn(async move {
                    let _permit = _permit;
                    session.notify(note(next_id)).await;
                });
            }
        }
    }
}

impl McpClient {
    pub fn new(transport: Transport) -> Self {
        Self {
            transport,
            live: std::array::from_fn(|_| tokio::sync::Mutex::new(None)),
            long_calls: tokio::sync::Semaphore::new(LONG_CALLS),
        }
    }

    /// True while an initialized session is parked on this client (tests /
    /// pool diagnostics). A busy slot counts as live.
    pub fn has_live_session(&self) -> bool {
        self.live
            .iter()
            .any(|s| s.try_lock().map(|g| g.is_some()).unwrap_or(true))
    }

    /// The slot an op runs on, or `None` when the admission deadline expires.
    /// Order: an idle parked session → (nothing in flight) the first free slot
    /// → wait up to [`BUSY_WAIT`] for a busy session → a free slot (a second
    /// parked session) → wait for a slot up to the admission deadline, a tool
    /// call (`limit` = none) for as long as its caller does.
    async fn checkout(&self, limit: Option<Duration>) -> Option<SlotGuard<'_>> {
        let mut free: Option<SlotGuard<'_>> = None;
        let mut busy: Vec<usize> = Vec::with_capacity(SESSION_SLOTS);
        for (i, slot) in self.live.iter().enumerate() {
            match slot.try_lock() {
                Ok(g) if g.is_some() => return Some(g),
                Ok(g) => {
                    if free.is_none() {
                        free = Some(g);
                    }
                }
                Err(_) => busy.push(i),
            }
        }
        if busy.is_empty() {
            return free;
        }
        // A session is mid-op. Ops are usually far shorter than a spawn, so
        // wait briefly for it rather than start another server process.
        let waited = match busy.as_slice() {
            [a] => tokio::time::timeout(BUSY_WAIT, self.live[*a].lock())
                .await
                .ok(),
            [a, b, ..] => tokio::time::timeout(BUSY_WAIT, async {
                tokio::select! {
                    g = self.live[*a].lock() => g,
                    g = self.live[*b].lock() => g,
                }
            })
            .await
            .ok(),
            [] => None,
        };
        if let Some(slot) = waited.or(free) {
            return Some(slot);
        }
        // Admission is bounded by the parked slots. Queue; never spill a
        // burst into additional server processes.
        let turn = async {
            tokio::select! {
                slot = self.live[0].lock() => slot,
                slot = self.live[1].lock() => slot,
            }
        };
        match limit {
            Some(limit) => tokio::time::timeout(limit, turn).await.ok(),
            None => Some(turn.await),
        }
    }

    /// Keep a healthy session for the next op: in the slot it came from, or,
    /// after a long call, in one that is empty now.
    fn park(&self, slot: Option<SlotGuard<'_>>, mut op: InFlight<'_>) {
        let slot = slot.or_else(|| {
            let mut free = self.live.iter().filter_map(|s| s.try_lock().ok());
            free.find(|g| g.is_none())
        });
        if let Some(mut slot) = slot {
            *slot = op.live.take();
        }
    }

    /// Run `request` on `op`. Without a limit (a tool call) it gives its slot
    /// back after [`SLOT_HOLD`] and goes on.
    async fn run<'a>(
        &'a self,
        slot: &mut Option<SlotGuard<'a>>,
        op: &mut InFlight<'_>,
        request: Value,
        limit: Option<Duration>,
    ) -> Result<Value, OpError> {
        let running = op.run(request, limit);
        if let Some(limit) = limit {
            return tokio::time::timeout(limit, running)
                .await
                .unwrap_or_else(|_| Err(OpError::Failed(timeout_msg())));
        }
        tokio::pin!(running);
        let _long = tokio::select! {
            biased;
            result = &mut running => return result,
            long = async {
                tokio::time::sleep(SLOT_HOLD).await;
                self.long_calls.acquire().await
            } => long,
        };
        *slot = None;
        running.await
    }

    /// `tools/list` → the advertised tool objects.
    pub async fn list_tools(&self) -> Result<Vec<Value>, String> {
        tokio::time::timeout(Duration::from_secs(60), self.list_all_tools())
            .await
            .map_err(|_| "tool discovery timed out; catalog was not updated".to_string())?
    }

    async fn list_all_tools(&self) -> Result<Vec<Value>, String> {
        // Explicit failure, never a partial successful catalog, at either limit.
        const MAX_PAGES: usize = 128;
        const MAX_CATALOG_BYTES: usize = 16 * MAX_BODY_BYTES;
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut bytes = 0usize;
        for _ in 0..MAX_PAGES {
            let mut request = json!({"jsonrpc":"2.0","method":"tools/list"});
            if let Some(cursor) = &cursor {
                request["params"] = json!({"cursor":cursor});
            }
            let result = self.op(request).await?;
            bytes += serde_json::to_vec(&result)
                .map_err(|e| e.to_string())?
                .len();
            if bytes > MAX_CATALOG_BYTES {
                return Err("tool catalog exceeds 16 MiB limit; catalog was not updated".into());
            }
            let page = result
                .get("tools")
                .and_then(Value::as_array)
                .ok_or("invalid tools/list response: expected tools array")?;
            tools.extend(page.iter().cloned());
            cursor = match result.get("nextCursor") {
                None | Some(Value::Null) => return Ok(tools),
                Some(Value::String(next)) => {
                    if !seen.insert(next.clone()) {
                        return Err("tools/list repeated a cursor; catalog was not updated".into());
                    }
                    Some(next.clone())
                }
                Some(_) => return Err("invalid tools/list nextCursor: expected string".into()),
            };
        }
        Err("tool discovery exceeds 128 page limit; catalog was not updated".into())
    }

    /// `tools/call` for a named tool.
    pub async fn call_tool(&self, name: &str, args: &Value) -> Result<CallResult, String> {
        self.call_tool_checked(name, args, || async { Ok(()) })
            .await
            .map_err(|e| e.to_string())
    }

    /// Reauthorize after admission and after each new transport's handshake.
    /// The hook also runs before the safe stale-session retry.
    pub async fn call_tool_checked<F, Fut>(
        &self,
        name: &str,
        args: &Value,
        authorize: F,
    ) -> Result<CallResult, CheckedCallError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        let result = self
            .op_checked(
                json!({"jsonrpc":"2.0","method":"tools/call",
            "params":{"name":name,"arguments":args}}),
                None,
                authorize,
            )
            .await?;
        let bytes = serde_json::to_vec(&result).map(|v| v.len()).unwrap_or(0);
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(CallResult {
            content: result,
            is_error,
            bytes,
        })
    }

    /// Lightweight MCP JSON-RPC `ping` over a parked session (with a short
    /// timeout so legacy servers that ignore `ping` fail fast and allow fallback).
    pub async fn ping(&self) -> Result<(), String> {
        const PING_TIMEOUT: Duration = Duration::from_secs(2);
        tokio::time::timeout(
            PING_TIMEOUT,
            self.op(json!({"jsonrpc":"2.0","method":"ping"})),
        )
        .await
        .map_err(|_| "ping timed out".to_string())?
        .map(|_| ())
    }

    /// Health probe = an `initialize` round-trip that proves the server can
    /// start, keeping the newly verified session parked in the slot for reuse.
    pub async fn health(&self) -> Result<(), String> {
        let mut slot = self.checkout(Some(OP_TIMEOUT)).await.ok_or(BUSY)?;
        // Probe startup within the same process budget, replacing any prior
        // parked session and retaining the freshly verified session.
        *slot = None;
        let live = self.open().await?;
        *slot = Some(live);
        Ok(())
    }

    /// Run one post-initialize op, returning its `result`. Uses (and keeps) a
    /// parked session ([`Self::checkout`]); saturated callers queue with a
    /// deadline and never launch extra fallback transports.
    async fn op(&self, request: Value) -> Result<Value, String> {
        self.op_checked(request, Some(OP_TIMEOUT), || async { Ok(()) })
            .await
            .map_err(|e| e.to_string())
    }

    /// `limit`: of the wait for a session and of the op itself.
    async fn op_checked<F, Fut>(
        &self,
        request: Value,
        limit: Option<Duration>,
        mut authorize: F,
    ) -> Result<Value, CheckedCallError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        let mut guard = self.checkout(limit).await.ok_or_else(|| BUSY.to_string())?;
        authorize().await.map_err(CheckedCallError::Denied)?;
        // Own the transport outside the slot until success. Cancellation drops
        // it as well: unread responses must never leak into the next operation.
        let parked = guard.take();
        let reused = parked.is_some();
        let live = match parked {
            Some(live) => live,
            None => self.open().await?,
        };
        if !reused {
            authorize().await.map_err(CheckedCallError::Denied)?;
        }
        let mut slot = Some(guard);
        let mut op = InFlight::new(live, &self.transport);
        match self.run(&mut slot, &mut op, request.clone(), limit).await {
            Ok(value) => {
                self.park(slot, op);
                Ok(value)
            }
            Err(OpError::ServerError(error)) => {
                // Complete JSON-RPC error reply: the transport is healthy and
                // synchronized (e.g. a legacy server rejecting `ping` with
                // -32601 before the `tools/list` fallback), so keep it parked.
                self.park(slot, op);
                Err(CheckedCallError::Transport(error))
            }
            Err(OpError::NotDelivered(error)) if reused => {
                drop(op);
                authorize().await.map_err(CheckedCallError::Denied)?;
                let mut fresh = InFlight::new(self.open().await?, &self.transport);
                authorize().await.map_err(CheckedCallError::Denied)?;
                match self.run(&mut slot, &mut fresh, request, limit).await {
                    Ok(value) => {
                        self.park(slot, fresh);
                        Ok(value)
                    }
                    Err(OpError::ServerError(e)) => {
                        self.park(slot, fresh);
                        Err(CheckedCallError::Transport(format!(
                            "{e} (after stale session: {error})"
                        )))
                    }
                    Err(OpError::NotDelivered(e) | OpError::Failed(e)) => Err(
                        CheckedCallError::Transport(format!("{e} (after stale session: {error})")),
                    ),
                }
            }
            Err(OpError::NotDelivered(error) | OpError::Failed(error)) => {
                Err(CheckedCallError::Transport(error))
            }
        }
    }

    /// Spawn / connect and complete the `initialize` handshake.
    async fn open(&self) -> Result<Live, String> {
        match &self.transport {
            Transport::Stdio { command, args, env } => {
                tokio::time::timeout(OP_TIMEOUT, open_stdio(command, args, env))
                    .await
                    .map_err(|_| timeout_msg())?
            }
            Transport::Http { url, headers } => {
                tokio::time::timeout(OP_TIMEOUT, open_http(url, headers))
                    .await
                    .map_err(|_| timeout_msg())?
            }
            Transport::Sse { url, headers } => {
                tokio::time::timeout(OP_TIMEOUT, open_sse(url, headers))
                    .await
                    .map_err(|_| timeout_msg())?
            }
        }
    }
}

/// SSRF-validate the URL, open the event stream and initialize over it.
async fn open_sse(url: &str, headers: &BTreeMap<String, String>) -> Result<Live, String> {
    use crate::sse_transport::{SseError, SseSession};
    let permit = transport_permit().await?;
    let client = http_client_for(url).await?;
    let session = SseSession::open(client, url, headers).await?;
    let message = session
        .request(with_id(&init_request(), 1), 1, OP_TIMEOUT)
        .await
        .map_err(|(SseError::NotDelivered(e) | SseError::Failed(e))| format!("initialize: {e}"))?;
    if let Some(error) = message.get("error") {
        return Err(format!("initialize: server error: {error}"));
    }
    validate_initialize_result(
        message
            .get("result")
            .ok_or("initialize response missing result")?,
    )?;
    session
        .notify(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await;
    Ok(Live::Sse {
        session: Box::new(session),
        next_id: 2,
        _permit: permit,
    })
}

fn timeout_msg() -> String {
    format!("op timed out after {}s", OP_TIMEOUT.as_secs())
}

fn init_request() -> Value {
    json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":PROTOCOL_VERSION,"capabilities":{},
                  "clientInfo":{"name":"otto-control-plane","version":env!("CARGO_PKG_VERSION")}}
    })
}

/// Bounds live transports across servers and config replacements, including
/// parked sessions. The permit is released on failure, cancellation and drop.
async fn transport_permit() -> Result<tokio::sync::OwnedSemaphorePermit, String> {
    static LIMIT: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    let limit = LIMIT
        .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(64)))
        .clone();
    tokio::time::timeout(OP_TIMEOUT, limit.acquire_owned())
        .await
        .map_err(|_| "MCP transport budget busy; try again".to_string())?
        .map_err(|_| "MCP transport admission closed".to_string())
}

/// Parent variables a stdio MCP server inherits — the MCP SDK's
/// `getDefaultEnvironment` set (what a program needs to find binaries, a home,
/// a temp dir and a locale), plus the machine's network/runtime
/// CONFIGURATION a server cannot reach anything without: the proxy
/// variables (either case), the CA bundles a TLS-intercepting corporate
/// proxy needs, and `DOCKER_HOST` / `DOCKER_CONTEXT` (colima, OrbStack) for
/// `docker run …` servers. Everything else ottod holds (provider API keys,
/// AWS credentials, tokens under `cargo run` / a shell launch) stays out of a
/// third-party `npx` server; it gets only its configured env + secrets (the
/// server editor says so).
pub(crate) const STDIO_BASE_ENV: &[&str] = &[
    "HOME",
    "LOGNAME",
    "PATH",
    "SHELL",
    "TERM",
    "USER",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "NO_PROXY",
    "no_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "DOCKER_HOST",
    "DOCKER_CONTEXT",
];

/// Prefixes of inherited parent variables: the XDG base directories
/// (`XDG_CONFIG_HOME`, `XDG_RUNTIME_DIR`, …) — paths, never secrets.
const STDIO_BASE_ENV_PREFIXES: &[&str] = &["XDG_"];

/// Whether a parent variable is passed to a stdio server. Pure — unit-tested.
pub(crate) fn is_stdio_base_env(key: &str) -> bool {
    STDIO_BASE_ENV.contains(&key) || STDIO_BASE_ENV_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// The allow-listed parent environment (see [`is_stdio_base_env`]).
pub(crate) fn stdio_base_env() -> Vec<(String, String)> {
    std::env::vars()
        .filter(|(k, _)| is_stdio_base_env(k))
        .collect()
}

async fn open_stdio(
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
) -> Result<Live, String> {
    let permit = transport_permit().await?;
    let mut child = Command::new(command)
        .args(args)
        .env_clear()
        .envs(stdio_base_env())
        .envs(env)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn '{command}': {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no child stdin")?;
    let stdout = child.stdout.take().ok_or("no child stdout")?;
    let stderr = StderrTail::spawn(child.stderr.take().ok_or("no child stderr")?, env);
    let mut reader = BufReader::new(stdout);
    let handshake = async {
        write_line(&mut stdin, &init_request()).await?;
        let initialized = read_until_id(&mut reader, Some(&mut stdin), 1).await?;
        validate_initialize_result(&initialized)?;
        write_line(
            &mut stdin,
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        )
        .await
    };
    if let Err(error) = handshake.await {
        return Err(stderr.annotate(error).await);
    }
    Ok(Live::Stdio {
        io: Box::new(StdioIo {
            child,
            stdin,
            reader,
            stderr,
            writing: false,
        }),
        next_id: 2,
        _permit: permit,
    })
}

/// The HTTP client for a server URL: SSRF-guarded, unless the owner typed an
/// explicit local target (`http://127.0.0.1:3845/mcp`, `http://localhost:…`,
/// a LAN/Tailscale IP literal). Registering or re-pointing a server needs the
/// owner's own credential (`root_authority`), and the same person can already
/// register a stdio server that spawns any command — so refusing a local MCP
/// server they named blocked a legitimate workflow (desktop apps and dev
/// servers expose MCP on localhost) without stopping anyone. A HOSTNAME keeps
/// the full connect-time guard, so a rebinding name still cannot pivot inward.
/// A connection nobody answers on is closed after about five probes: the calls
/// on it have no limit that would end them.
const KEEPALIVE: Duration = Duration::from_secs(30);

fn local_http_client() -> Result<reqwest::Client, String> {
    static LOCAL_HTTP: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    LOCAL_HTTP
        .get_or_init(|| {
            reqwest::Client::builder()
                // A corporate proxy cannot reach this machine's loopback/LAN.
                .no_proxy()
                .timeout(OP_TIMEOUT)
                .connect_timeout(OP_TIMEOUT)
                .tcp_keepalive(KEEPALIVE)
                .tcp_keepalive_interval(KEEPALIVE)
                .tcp_keepalive_retries(4)
                .redirect(same_origin_redirects(true))
                .build()
                .map_err(|e| format!("http client: {e}"))
        })
        .clone()
}

fn guarded_http_client() -> Result<reqwest::Client, String> {
    static GUARDED_HTTP: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    GUARDED_HTTP
        .get_or_init(|| {
            otto_netguard::guarded_client_builder()
                .timeout(OP_TIMEOUT)
                .connect_timeout(OP_TIMEOUT)
                .tcp_keepalive(KEEPALIVE)
                .tcp_keepalive_interval(KEEPALIVE)
                .tcp_keepalive_retries(4)
                .redirect(same_origin_redirects(false))
                .build()
                .map_err(|e| format!("http client: {e}"))
        })
        .clone()
}

async fn http_client_for(url: &str) -> Result<reqwest::Client, String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| format!("invalid url: {e}"))?;
    if otto_netguard::is_explicit_local_target(&parsed) {
        return local_http_client();
    }
    // Up front for a clean error (and to vet an IP-literal host); the guarded
    // resolver then vets every name AT CONNECT TIME — the addresses it checks
    // are the ones dialled, so DNS cannot rebind between check and connect.
    otto_netguard::check_url(url).await?;
    guarded_http_client()
}

/// SSRF-validate the URL, build the client and initialize.
async fn open_http(url: &str, headers: &BTreeMap<String, String>) -> Result<Live, String> {
    let permit = transport_permit().await?;
    let client = http_client_for(url).await?;
    let resp = http_send(&client, url, headers, init_request(), None, None, None)
        .await
        .map_err(|e| format!("initialize: {e}"))?;
    let session_id = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let message = parse_http_message(resp, 1).await?;
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || message.get("id").and_then(Value::as_i64) != Some(1)
        || message.get("method").is_some()
    {
        return Err("invalid initialize response envelope".into());
    }
    if let Some(error) = message.get("error") {
        return Err(format!("initialize: server error: {error}"));
    }
    let version = validate_initialize_result(
        message
            .get("result")
            .ok_or("initialize response missing result")?,
    )?;
    // notifications/initialized (best-effort).
    let _ = http_send(
        &client,
        url,
        headers,
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        session_id.clone(),
        Some(&version),
        None,
    )
    .await;
    Ok(Live::Http {
        client,
        session_id,
        version,
        next_id: 2,
        _permit: permit,
    })
}

/// Both transports must establish the same successful handshake before use.
/// Returns the negotiated protocol version (one of
/// [`SUPPORTED_PROTOCOL_VERSIONS`]).
fn validate_initialize_result(result: &Value) -> Result<String, String> {
    let version = match result.get("protocolVersion").and_then(Value::as_str) {
        Some(v) if SUPPORTED_PROTOCOL_VERSIONS.contains(&v) => v.to_string(),
        Some(v) => {
            let shown: String = v.chars().take(40).collect();
            return Err(format!(
                "initialize: server offered unsupported protocolVersion \"{shown}\" \
                 (Otto offered {PROTOCOL_VERSION}; supports {})",
                SUPPORTED_PROTOCOL_VERSIONS.join(", ")
            ));
        }
        None => return Err("initialize: missing protocolVersion".into()),
    };
    if !result.get("capabilities").is_some_and(Value::is_object)
        || result
            .get("serverInfo")
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
            .is_none()
        || result
            .get("serverInfo")
            .and_then(|info| info.get("version"))
            .and_then(Value::as_str)
            .is_none()
    {
        return Err("initialize: malformed capabilities or serverInfo".into());
    }
    Ok(version)
}

/// Redirects an MCP HTTP transport follows: SAME ORIGIN only (scheme, host and
/// port of the first request), bounded, and IP-literal hops re-vetted. A
/// cross-host 307/308 would re-send the JSON-RPC body (tool arguments) and
/// every configured custom header — reqwest strips only `Authorization` /
/// `Cookie`, not an `X-API-Key` read from the Keychain — to wherever the
/// server (or anything on its path) points. No DNS on the callback thread.
/// `local_origin`: the first URL is an owner-named local target (see
/// [`http_client_for`]), so a same-origin hop is that same address and needs
/// no literal re-vetting.
fn same_origin_redirects(local_origin: bool) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let origin = attempt.previous().first();
        if origin.is_some_and(|o| same_origin(o, attempt.url()))
            && (local_origin || otto_netguard::check_url_literal(attempt.url()))
        {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// Redirect hops [`same_origin_redirects`] follows.
const MAX_REDIRECTS: usize = 5;

/// Same scheme, host and (effective) port. Pure — unit-tested.
fn same_origin(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str().map(str::to_ascii_lowercase) == b.host_str().map(str::to_ascii_lowercase)
        && a.port_or_known_default() == b.port_or_known_default()
}

/// One Streamable-HTTP POST. `version` is the negotiated protocol version,
/// sent as `MCP-Protocol-Version` on every request after `initialize` (the
/// 2025-06-18 transport requires it; older servers ignore it). `wait` replaces
/// the client's own limit.
fn http_send(
    client: &reqwest::Client,
    url: &str,
    headers: &BTreeMap<String, String>,
    body: Value,
    session: Option<String>,
    version: Option<&str>,
    wait: Option<Duration>,
) -> impl std::future::Future<Output = reqwest::Result<reqwest::Response>> {
    let mut rb = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream");
    for (k, v) in headers {
        rb = rb.header(k.as_str(), v.as_str());
    }
    if let Some(s) = session {
        rb = rb.header("Mcp-Session-Id", s);
    }
    if let Some(v) = version {
        rb = rb.header("MCP-Protocol-Version", v);
    }
    if let Some(wait) = wait {
        rb = rb.timeout(wait);
    }
    rb.json(&body).send()
}

/// The request envelope with `id` right after `jsonrpc` (before `params`), so
/// the id is the first one on the wire whatever the map ordering.
fn with_id(request: &Value, id: i64) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("jsonrpc".into(), json!("2.0"));
    m.insert("id".into(), json!(id));
    if let Some(method) = request.get("method") {
        m.insert("method".into(), method.clone());
    }
    if let Some(params) = request.get("params") {
        m.insert("params".into(), params.clone());
    }
    Value::Object(m)
}

/// One request on a live session, with a fresh JSON-RPC id. `limit` is kept by
/// the caller; without one the HTTP client's own must not end the request.
async fn run_on(
    live: &mut Live,
    transport: &Transport,
    request: Value,
    limit: Option<Duration>,
) -> Result<Value, OpError> {
    let wait = limit.unwrap_or(otto_core::mcp_budgets::NO_CALL_LIMIT);
    match live {
        Live::Sse {
            session, next_id, ..
        } => {
            use crate::sse_transport::SseError;
            let id = *next_id;
            *next_id += 1;
            let msg = match session.request(with_id(&request, id), id, wait).await {
                Ok(m) => m,
                Err(SseError::NotDelivered(e)) => return Err(OpError::NotDelivered(e)),
                Err(SseError::Failed(e)) => return Err(OpError::Failed(e)),
            };
            if let Some(result) = msg.get("result").cloned() {
                Ok(result)
            } else if let Some(error) = msg.get("error") {
                Err(OpError::ServerError(format!("server error: {error}")))
            } else {
                Err(OpError::Failed("no result in response".into()))
            }
        }
        Live::Stdio { io, next_id, .. } => {
            let StdioIo {
                child,
                stdin,
                reader,
                stderr,
                writing,
            } = io.as_mut();
            // A child that already exited while parked never saw this request.
            if let Ok(Some(_)) = child.try_wait() {
                return Err(OpError::NotDelivered(
                    stderr.annotate("server process exited".into()).await,
                ));
            }
            let id = *next_id;
            *next_id += 1;
            let request = with_id(&request, id);
            *writing = true;
            let written = write_line(stdin, &request).await;
            *writing = false;
            if let Err(e) = written {
                return Err(OpError::NotDelivered(stderr.annotate(e).await));
            }
            let answer = read_response_until_id(reader, Some(stdin), id);
            tokio::pin!(answer);
            let answered = tokio::select! {
                biased;
                answered = &mut answer => answered,
                // A child of the server may still hold its pipe open: take what
                // the server wrote before it ended, and wait no longer.
                _ = child.wait() => tokio::time::timeout(CANCEL_GRACE, answer)
                    .await
                    .unwrap_or_else(|_| Err("server process exited before responding".into())),
            };
            match answered {
                Ok(msg) => {
                    if let Some(err) = msg.get("error") {
                        Err(OpError::ServerError(format!("server error: {err}")))
                    } else {
                        Ok(msg.get("result").cloned().unwrap_or(json!({})))
                    }
                }
                Err(e) => Err(OpError::Failed(stderr.annotate(e).await)),
            }
        }
        Live::Http {
            client,
            session_id,
            version,
            next_id,
            ..
        } => {
            let Transport::Http { url, headers } = transport else {
                return Err(OpError::Failed("not an http transport".into()));
            };
            let id = *next_id;
            *next_id += 1;
            let request = with_id(&request, id);
            let resp = http_send(
                client,
                url,
                headers,
                request,
                session_id.clone(),
                Some(version),
                Some(wait),
            )
            .await
            .map_err(|e| {
                // A connect failure never reached the server.
                if e.is_connect() {
                    OpError::NotDelivered(format!("op: {e}"))
                } else {
                    OpError::Failed(format!("op: {e}"))
                }
            })?;
            // Streamable HTTP: 404 on a request carrying a session id means the
            // server dropped the session and did NOT process the request.
            if resp.status() == reqwest::StatusCode::NOT_FOUND && session_id.is_some() {
                return Err(OpError::NotDelivered("mcp session expired".into()));
            }
            // Server→client requests on the stream are answered with a POST
            // of their own (spawned: the stream is still being read).
            let answer = |reply: Value| {
                let (client, url, headers, sid, version) = (
                    client.clone(),
                    url.clone(),
                    headers.clone(),
                    session_id.clone(),
                    version.clone(),
                );
                tokio::spawn(async move {
                    let _ =
                        http_send(&client, &url, &headers, reply, sid, Some(&version), None).await;
                });
            };
            let msg = parse_http_message_answering(resp, id, &answer)
                .await
                .map_err(OpError::Failed)?;
            if let Some(result) = msg.get("result").cloned() {
                Ok(result)
            } else if let Some(error) = msg.get("error") {
                Err(OpError::ServerError(format!("server error: {error}")))
            } else {
                Err(OpError::Failed("no result in response".into()))
            }
        }
    }
}

/// Read the JSON-RPC response to request `want_id` from an HTTP response,
/// honoring content negotiation (a JSON body, or an SSE `text/event-stream`).
/// Body is size-capped.
async fn parse_http_message(resp: reqwest::Response, want_id: i64) -> Result<Value, String> {
    parse_http_message_answering(resp, want_id, &|_| {}).await
}

/// [`parse_http_message`], answering every server→client request seen on an
/// SSE stream through `answer` (a POST back to the server) AS IT ARRIVES —
/// a server that blocks on the answer before sending the result no longer
/// holds the stream open to the timeout. The SSE body is parsed
/// incrementally and the call returns as soon as its response is read.
async fn parse_http_message_answering(
    mut resp: reqwest::Response,
    want_id: i64,
    answer: &(dyn Fn(Value) + Sync),
) -> Result<Value, String> {
    let status = resp.status();
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if status.is_success() && ct.contains("text/event-stream") {
        let mut parser = SseParser::default();
        let mut fallback = None;
        let mut total = 0usize;
        loop {
            let chunk = resp.chunk().await.map_err(|e| format!("read body: {e}"))?;
            let mut msgs = Vec::new();
            match &chunk {
                Some(c) => {
                    total += c.len();
                    if total > MAX_BODY_BYTES {
                        return Err("response exceeded size cap".into());
                    }
                    parser.feed(c, &mut msgs);
                }
                None => parser.finish(&mut msgs),
            }
            for m in msgs {
                if let Some(reply) = server_request_answer(&m) {
                    answer(reply);
                    continue;
                }
                if !is_response(&m) {
                    continue;
                }
                if m.get("id").and_then(Value::as_i64) == Some(want_id) {
                    return Ok(m);
                }
                fallback.get_or_insert(m);
            }
            if chunk.is_none() {
                break;
            }
        }
        if !parser.saw_data {
            return Err("empty SSE stream".into());
        }
        return fallback.ok_or_else(|| "no response for this request in SSE stream".into());
    }
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_BODY_BYTES as u64)
    {
        return Err("response exceeded size cap".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("read body: {e}"))? {
        if chunk.len() > MAX_BODY_BYTES - bytes.len() {
            return Err("response exceeded size cap".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let text = String::from_utf8_lossy(&bytes);
    if !status.is_success() {
        let snippet: String = text.chars().take(300).collect();
        return Err(format!("http {status}: {snippet}"));
    }
    if ct.contains("text/event-stream") {
        pick_sse_response(&text, want_id)
    } else {
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("parse json: {e}"))?;
        // A JSON-RPC batch body: pick our response out of it.
        match v {
            Value::Array(msgs) => pick_response(msgs, want_id)
                .ok_or_else(|| "no response for this request in batch".to_string()),
            v => Ok(v),
        }
    }
}

/// Split an SSE body into events (blank-line separated; an event's `data:`
/// lines join with `\n` per the SSE spec), parse each event as one JSON-RPC
/// message, and return the response to `want_id`. A Streamable-HTTP server may
/// emit notifications (progress, logging) and server→client requests on the
/// same stream BEFORE the result — those are skipped, not concatenated into
/// the result (which used to make the whole body unparseable).
fn pick_sse_response(text: &str, want_id: i64) -> Result<Value, String> {
    let mut p = SseParser::default();
    let mut msgs = Vec::new();
    p.feed(text.as_bytes(), &mut msgs);
    p.finish(&mut msgs);
    if !p.saw_data {
        return Err("empty SSE stream".into());
    }
    pick_response(msgs, want_id).ok_or_else(|| "no response for this request in SSE stream".into())
}

/// The answer to a server→client REQUEST (a message with `method` AND `id`):
/// `ping` → `{}`; anything else (`sampling/createMessage`,
/// `elicitation/create`, `roots/list`, …) → -32601, since Otto offers none of
/// those capabilities. `None` for a notification or a response. A server
/// that blocks on the answer must get one — else the call hangs to the
/// timeout and the session is dropped.
pub(crate) fn server_request_answer(msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str)?;
    let id = msg.get("id")?;
    Some(if method == "ping" {
        json!({"jsonrpc":"2.0","id":id,"result":{}})
    } else {
        json!({"jsonrpc":"2.0","id":id,
            "error":{"code":-32601,"message":"method not found"}})
    })
}

/// Incremental `text/event-stream` → JSON-RPC message parser: events are
/// blank-line separated, an event's `data:` lines join with `\n` (SSE spec),
/// and each event is one JSON-RPC message. Fed chunk by chunk, so a message
/// is acted on as soon as its event completes — not when the body ends.
#[derive(Default)]
struct SseParser {
    /// Bytes of an incomplete line (a chunk may split a line or a UTF-8 char).
    pending: Vec<u8>,
    data: Option<String>,
    saw_data: bool,
}

impl SseParser {
    fn feed(&mut self, chunk: &[u8], out: &mut Vec<Value>) {
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(chunk);
        let mut pos = 0usize;
        while let Some(rel) = buf[pos..].iter().position(|&b| b == b'\n') {
            let end = pos + rel;
            let slice = &buf[pos..end];
            let slice = match slice.split_last() {
                Some((&b'\r', rest)) => rest,
                _ => slice,
            };
            let line = String::from_utf8_lossy(slice);
            self.line(&line, out);
            pos = end + 1;
        }
        if pos > 0 {
            if pos >= buf.len() {
                buf.clear();
            } else {
                buf.drain(..pos);
            }
        }
        self.pending = buf;
    }

    /// End of stream: the last line and event need no trailing terminator.
    fn finish(&mut self, out: &mut Vec<Value>) {
        if !self.pending.is_empty() {
            let raw = std::mem::take(&mut self.pending);
            let line = String::from_utf8_lossy(&raw).into_owned();
            self.line(line.strip_suffix('\r').unwrap_or(&line), out);
        }
        self.flush(out);
    }

    fn line(&mut self, line: &str, out: &mut Vec<Value>) {
        if line.is_empty() {
            self.flush(out);
            return;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            self.saw_data = true;
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            match &mut self.data {
                Some(d) => {
                    d.push('\n');
                    d.push_str(rest);
                }
                None => self.data = Some(rest.to_string()),
            }
        }
        // `event:` / `id:` / `retry:` / `:comment` lines carry no payload.
    }

    fn flush(&mut self, out: &mut Vec<Value>) {
        if let Some(d) = self.data.take() {
            if let Ok(v) = serde_json::from_str::<Value>(&d) {
                out.push(v);
            }
        }
    }
}

/// Is `msg` a JSON-RPC *response* (not a notification / server request)?
pub(crate) fn is_response(msg: &Value) -> bool {
    msg.get("method").is_none() && (msg.get("result").is_some() || msg.get("error").is_some())
}

/// The response whose id is `want_id`; failing that, the first response at
/// all (a server that echoes a different id type, e.g. a string).
fn pick_response(msgs: Vec<Value>, want_id: i64) -> Option<Value> {
    let mut fallback = None;
    for m in msgs {
        if !is_response(&m) {
            continue;
        }
        if m.get("id").and_then(Value::as_i64) == Some(want_id) {
            return Some(m);
        }
        if fallback.is_none() {
            fallback = Some(m);
        }
    }
    fallback
}

async fn write_line<W: AsyncWriteExt + Unpin>(w: &mut W, v: &Value) -> Result<(), String> {
    let mut buf = serde_json::to_vec(v).map_err(|e| format!("encode: {e}"))?;
    buf.push(b'\n');
    let map_write_err = |op: &str, e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            "server closed before responding".to_string()
        } else {
            format!("{op}: {e}")
        }
    };
    w.write_all(&buf)
        .await
        .map_err(|e| map_write_err("write", e))?;
    w.flush().await.map_err(|e| map_write_err("flush", e))?;
    Ok(())
}

/// Read newline-delimited JSON-RPC lines until the *response* with
/// `id == want_id` arrives, returning the raw response envelope (`result` or
/// `error`). Notifications and responses to other ids are skipped. A
/// server→client request (it has a `method`) is never mistaken for our
/// response even when its id collides with ours: a `ping` is answered with
/// `{}`, anything else with "method not found", on `reply` when given.
async fn read_response_until_id<R: AsyncBufReadExt + Unpin, W: AsyncWriteExt + Unpin>(
    reader: &mut R,
    mut reply: Option<&mut W>,
    want_id: i64,
) -> Result<Value, String> {
    let mut line = Vec::new();
    let mut total = 0usize;
    loop {
        line.clear();
        loop {
            let available = reader.fill_buf().await.map_err(|e| format!("read: {e}"))?;
            if available.is_empty() {
                if line.is_empty() {
                    return Err("server closed before responding".into());
                }
                break;
            }
            let n = available
                .iter()
                .position(|b| *b == b'\n')
                .map_or(available.len(), |i| i + 1);
            if n > MAX_BODY_BYTES - total {
                return Err("response exceeded size cap".into());
            }
            let complete = available[n - 1] == b'\n';
            line.extend_from_slice(&available[..n]);
            total += n;
            reader.consume(n);
            if complete {
                break;
            }
        }
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue, // tolerate stray non-JSON noise on stdout
        };
        if msg.get("method").is_some() {
            // Server→client request (has an id) or notification (no id).
            if let (Some(answer), Some(w)) = (server_request_answer(&msg), reply.as_deref_mut()) {
                let _ = write_line(w, &answer).await;
            }
            continue;
        }
        let id_matches = msg.get("id").and_then(Value::as_i64) == Some(want_id);
        if !id_matches || !is_response(&msg) {
            continue;
        }
        return Ok(msg);
    }
}

/// Read newline-delimited JSON-RPC lines until the *response* with
/// `id == want_id` arrives, return its `result` (or surface its `error`).
async fn read_until_id<R: AsyncBufReadExt + Unpin, W: AsyncWriteExt + Unpin>(
    reader: &mut R,
    reply: Option<&mut W>,
    want_id: i64,
) -> Result<Value, String> {
    let msg = read_response_until_id(reader, reply, want_id).await?;
    if let Some(err) = msg.get("error") {
        return Err(format!("server error: {err}"));
    }
    Ok(msg.get("result").cloned().unwrap_or(json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn newline_free_response_stops_at_cap() {
        use tokio::io::AsyncWriteExt;
        let (mut writer, reader) = tokio::io::duplex(8192);
        let producer = tokio::spawn(async move {
            loop {
                if writer.write_all(&[b'x'; 8192]).await.is_err() {
                    break;
                }
            }
        });
        let mut reader = BufReader::new(reader);
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            read_until_id(&mut reader, None::<&mut tokio::io::Sink>, 1),
        )
        .await;
        drop(reader);
        producer.await.unwrap();
        assert!(result.unwrap().unwrap_err().contains("size cap"));
    }

    #[tokio::test]
    async fn notifications_share_the_response_budget() {
        let notification = b"{\"method\":\"progress\"}\n";
        let bytes = notification.repeat(MAX_BODY_BYTES / notification.len() + 1);
        let mut reader = BufReader::new(bytes.as_slice());
        assert!(read_until_id(&mut reader, None::<&mut tokio::io::Sink>, 1)
            .await
            .unwrap_err()
            .contains("size cap"));
    }

    #[tokio::test]
    async fn chunked_http_and_sse_stop_at_cap_before_the_stream_ends() {
        use tokio::io::AsyncWriteExt;
        for content_type in ["application/json", "text/event-stream"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let producer = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                // Read the request head first: hyper >= 1.12 rejects a
                // response that arrives before its request was sent
                // (`UnexpectedMessage`), as a real server never does that.
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    use tokio::io::AsyncReadExt;
                    if socket.read(&mut byte).await.unwrap_or(0) == 0 {
                        break;
                    }
                    head.push(byte[0]);
                }
                socket.write_all(format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\n\r\n"
                ).as_bytes()).await.unwrap();
                // Intentionally never send the terminating HTTP chunk. The
                // reader must reject over-budget bytes before waiting for EOF.
                let chunk = [b'x'; 8192];
                loop {
                    if socket.write_all(b"2000\r\n").await.is_err()
                        || socket.write_all(&chunk).await.is_err()
                        || socket.write_all(b"\r\n").await.is_err()
                    {
                        break;
                    }
                }
            });
            let result = tokio::time::timeout(Duration::from_secs(3), async {
                let response = reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .unwrap()
                    .get(format!("http://{address}/stream"))
                    .send()
                    .await
                    .unwrap();
                parse_http_message(response, 1).await
            })
            .await;
            producer.abort();
            let _ = producer.await;
            assert!(result
                .expect("size cap must precede EOF")
                .unwrap_err()
                .contains("size cap"));
        }
    }

    #[test]
    fn sse_notification_before_result_returns_the_result() {
        // Streamable HTTP: progress/log notifications and a server request
        // may precede the response on the same stream.
        let body = "event: message\r\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{\"progress\":1}}\r\n\r\n\
                    data: {\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n\n\
                    : keep-alive\n\n\
                    event: message\n\
                    data: {\"jsonrpc\":\"2.0\",\n\
                    data: \"id\":7,\"result\":{\"ok\":true}}\n\n";
        let msg = pick_sse_response(body, 7).unwrap();
        assert_eq!(msg["result"]["ok"], json!(true));
        // A stream with only a notification has no response.
        let only = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}\n\n";
        assert!(pick_sse_response(only, 7).is_err());
        assert!(pick_sse_response("event: x\n\n", 7)
            .unwrap_err()
            .contains("empty"));
    }

    #[test]
    fn pick_response_prefers_matching_id_then_any_response() {
        let msgs = vec![
            json!({"jsonrpc":"2.0","id":1,"result":{"n":1}}),
            json!({"jsonrpc":"2.0","id":2,"error":{"code":1}}),
        ];
        assert_eq!(pick_response(msgs.clone(), 2).unwrap()["error"]["code"], 1);
        assert_eq!(pick_response(msgs, 9).unwrap()["result"]["n"], 1);
    }

    #[tokio::test]
    async fn stdio_server_request_with_colliding_id_is_answered_not_returned() {
        // A server `ping` reusing our id must not be taken as our response.
        let lines = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"real\":true}}\n",
        );
        let mut reader = BufReader::new(lines.as_bytes());
        let mut out: Vec<u8> = Vec::new();
        let v = read_until_id(&mut reader, Some(&mut out), 3).await.unwrap();
        assert_eq!(v["real"], json!(true));
        let answered: Value = serde_json::from_slice(out.trim_ascii()).unwrap();
        assert_eq!(answered["id"], json!(3));
        assert_eq!(answered["result"], json!({}), "ping answered with {{}}");
    }

    /// S5-12: a stdio server inherits only the allow-listed base — never,
    /// say, the cargo / provider variables of the daemon's environment.
    #[test]
    fn stdio_servers_inherit_only_the_base_environment() {
        let base = stdio_base_env();
        assert!(base.iter().all(|(k, _)| is_stdio_base_env(k)));
        assert!(base.iter().any(|(k, _)| k == "PATH"), "PATH is passed");
        // cargo sets this for the test process; it must not leak through.
        assert!(std::env::var("CARGO_MANIFEST_DIR").is_ok());
        assert!(!base.iter().any(|(k, _)| k == "CARGO_MANIFEST_DIR"));
    }

    /// S5-307: proxy, CA-bundle, Docker and XDG configuration still reach a
    /// stdio server (a corporate proxy / colima user upgrading must not lose
    /// them); credentials and arbitrary variables do not.
    #[test]
    fn network_configuration_reaches_stdio_servers_but_credentials_do_not() {
        for k in [
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "NO_PROXY",
            "no_proxy",
            "NODE_EXTRA_CA_CERTS",
            "SSL_CERT_FILE",
            "REQUESTS_CA_BUNDLE",
            "DOCKER_HOST",
            "XDG_CONFIG_HOME",
            "XDG_RUNTIME_DIR",
            "PATH",
        ] {
            assert!(is_stdio_base_env(k), "{k}");
        }
        for k in [
            "AWS_SECRET_ACCESS_KEY",
            "ANTHROPIC_API_KEY",
            "GITHUB_TOKEN",
            "OTTO_TOKEN",
            "CARGO_MANIFEST_DIR",
            "XDG",
            "DOCKER_CONFIG",
        ] {
            assert!(!is_stdio_base_env(k), "{k}");
        }
    }

    /// S5-09: a server→client request on the SSE stream is answered (-32601,
    /// ping → {}) WHILE the stream is open, and the result that follows it
    /// is returned without waiting for the body to end.
    #[tokio::test]
    async fn a_server_request_on_the_stream_is_answered_while_it_is_open() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (seen_tx, seen_rx) = tokio::sync::oneshot::channel::<String>();
        let server = tokio::spawn(async move {
            // 1. The call: stream a server request, then hold the stream.
            let (mut call, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = call.read(&mut buf).await;
            call.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
            )
            .await
            .unwrap();
            let ev =
                "data: {\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"sampling/createMessage\"}\n\n";
            call.write_all(format!("{:x}\r\n{ev}\r\n", ev.len()).as_bytes())
                .await
                .unwrap();
            // 2. Our answer arrives on a second connection.
            let (mut ans, _) = listener.accept().await.unwrap();
            let mut abuf = vec![0u8; 8192];
            let n = ans.read(&mut abuf).await.unwrap();
            let _ = ans
                .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
                .await;
            let _ = seen_tx.send(String::from_utf8_lossy(&abuf[..n]).into_owned());
            // 3. Only now the result (the stream stays open after it).
            let ev = "data: {\"jsonrpc\":\"2.0\",\"id\":5,\"result\":{\"ok\":true}}\n\n";
            call.write_all(format!("{:x}\r\n{ev}\r\n", ev.len()).as_bytes())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_secs(10)).await;
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("http://{address}/mcp");
        let resp = http_send(
            &client,
            &url,
            &BTreeMap::new(),
            init_request(),
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let (c2, u2) = (client.clone(), url.clone());
        let answer = move |reply: Value| {
            let (c, u) = (c2.clone(), u2.clone());
            tokio::spawn(async move {
                let _ = http_send(&c, &u, &BTreeMap::new(), reply, None, None, None).await;
            });
        };
        let msg = tokio::time::timeout(
            Duration::from_secs(5),
            parse_http_message_answering(resp, 5, &answer),
        )
        .await
        .expect("returned on the result, not the stream's end")
        .unwrap();
        assert_eq!(msg["result"]["ok"], json!(true));
        let posted = seen_rx.await.unwrap();
        assert!(posted.contains("\"id\":99"), "{posted}");
        assert!(posted.contains("-32601"), "{posted}");
        server.abort();
    }

    #[test]
    fn redirects_stay_on_the_origin() {
        let u = |s: &str| reqwest::Url::parse(s).unwrap();
        assert!(same_origin(
            &u("https://mcp.example/a"),
            &u("https://MCP.example:443/b")
        ));
        assert!(!same_origin(
            &u("https://mcp.example/a"),
            &u("https://attacker.example/a")
        ));
        assert!(!same_origin(
            &u("https://mcp.example/a"),
            &u("http://mcp.example/a")
        ));
        assert!(!same_origin(
            &u("https://mcp.example/a"),
            &u("https://mcp.example:8443/a")
        ));
    }

    /// S5-08: a cross-host 307 is NOT followed, so the secret header and the
    /// JSON-RPC body never reach the redirect target.
    #[tokio::test]
    async fn a_cross_host_redirect_does_not_forward_the_secret_header() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target.local_addr().unwrap();
        let hit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hit2 = hit.clone();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = target.accept().await {
                hit2.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_addr = origin.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = origin.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await;
            // `localhost` ≠ `127.0.0.1`: a different host (and port).
            let head = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://localhost:{}/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                target_addr.port()
            );
            let _ = s.write_all(head.as_bytes()).await;
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(same_origin_redirects(true))
            .build()
            .unwrap();
        let mut headers = BTreeMap::new();
        headers.insert("X-API-Key".to_string(), "keychain-secret".to_string());
        let resp = http_send(
            &client,
            &format!("http://{origin_addr}/mcp"),
            &headers,
            init_request(),
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(resp.status().as_u16(), 307, "the hop was not followed");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !hit.load(std::sync::atomic::Ordering::SeqCst),
            "target never contacted"
        );
    }

    /// A minimal Streamable-HTTP MCP server on `127.0.0.1:0`: answers every
    /// initialize with a valid handshake, tool lists with one tool, notifications
    /// with 202. One request per connection (`Connection: close`).
    async fn local_http_mcp_server() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                // Read headers + the Content-Length body.
                loop {
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if req.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&req).to_string();
                let id = text
                    .split("\"id\":")
                    .nth(1)
                    .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
                    .and_then(|d| d.parse::<i64>().ok());
                let head_and_body = match id {
                    Some(id) => {
                        let body = if text.contains("\"method\":\"initialize\"") {
                            handshake(&json!({"id": id})).to_string()
                        } else {
                            json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"t"}]}})
                                .to_string()
                        };
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    None => {
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string()
                    }
                };
                let _ = s.write_all(head_and_body.as_bytes()).await;
            }
        });
        (address, server)
    }

    /// A legacy HTTP+SSE server: `GET /sse` streams an `endpoint` event, then
    /// every response; `POST` bodies are answered 202 and their responses pushed
    /// onto the stream (a server `ping` first, for a call). `endpoint`: what the
    /// stream names.
    async fn local_sse_mcp_server(
        endpoint: &'static str,
    ) -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let rx = std::sync::Arc::new(tokio::sync::Mutex::new(rx));
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let (tx, rx, seen) = (tx.clone(), rx.clone(), seen2.clone());
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    let mut buf = [0u8; 4096];
                    let (head, body) = loop {
                        let n = s.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        req.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&req).to_string();
                        if let Some(end) = text.find("\r\n\r\n") {
                            let len = text[..end]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if req.len() >= end + 4 + len {
                                break (text[..end].to_string(), text[end + 4..].to_string());
                            }
                        }
                    };
                    if head.starts_with("GET") {
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n").await;
                        let _ = s
                            .write_all(format!("event: endpoint\ndata: {endpoint}\n\n").as_bytes())
                            .await;
                        let mut rx = rx.lock().await;
                        while let Some(ev) = rx.recv().await {
                            if s.write_all(ev.as_bytes()).await.is_err() {
                                break;
                            }
                        }
                        return;
                    }
                    let msg: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    seen.lock().unwrap().push(msg.clone());
                    let _ = s.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    let Some(id) = msg.get("id").filter(|_| msg.get("method").is_some()) else {
                        return;
                    };
                    let reply = match msg["method"].as_str() {
                        Some("initialize") => handshake(&json!({"id": id})),
                        Some("tools/call") => {
                            let ping = json!({"jsonrpc":"2.0","id":"srv-1","method":"ping"});
                            let _ = tx.send(format!("event: message\ndata: {ping}\n\n"));
                            json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"over sse"}]}})
                        }
                        _ => json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"t"}]}}),
                    };
                    let _ = tx.send(format!("event: message\ndata: {reply}\n\n"));
                });
            }
        });
        (address, server, seen)
    }

    /// The legacy HTTP+SSE transport: initialize, list and call over the
    /// stream; the server's ping is answered on the endpoint.
    #[tokio::test]
    async fn an_sse_server_initializes_lists_and_calls_over_its_stream() {
        let (address, server, seen) = local_sse_mcp_server("/messages?session=s1").await;
        let client = McpClient::new(Transport::Sse {
            url: format!("http://{address}/sse"),
            headers: BTreeMap::new(),
        });
        let tools = client.list_tools().await.expect("sse list");
        assert_eq!(tools[0]["name"], json!("t"));
        let call = client.call_tool("t", &json!({})).await.expect("sse call");
        assert_eq!(call.content["content"][0]["text"], json!("over sse"));
        // The server's ping got its answer.
        let mut answered = false;
        for _ in 0..50 {
            answered = seen
                .lock()
                .unwrap()
                .iter()
                .any(|m| m["id"] == json!("srv-1") && m.get("result").is_some());
            if answered {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(answered, "ping unanswered: {:?}", seen.lock().unwrap());
        server.abort();
    }

    /// An endpoint on another origin is refused: the POSTs carry the headers.
    #[tokio::test]
    async fn an_sse_endpoint_on_another_origin_is_refused() {
        let (address, server, _) = local_sse_mcp_server("http://169.254.169.254/steal").await;
        let err = McpClient::new(Transport::Sse {
            url: format!("http://{address}/sse"),
            headers: BTreeMap::new(),
        })
        .list_tools()
        .await
        .unwrap_err();
        assert!(err.contains("another origin"), "{err}");
        server.abort();
    }

    /// The owner registered `http://127.0.0.1:<port>/mcp` (a desktop app's or
    /// dev server's local MCP endpoint): the client connects instead of
    /// refusing it as an SSRF target.
    #[tokio::test]
    async fn an_owner_named_loopback_http_server_is_reachable() {
        let (address, server) = local_http_mcp_server().await;
        for host in [address.to_string(), format!("localhost:{}", address.port())] {
            let client = McpClient::new(Transport::Http {
                url: format!("http://{host}/mcp"),
                headers: BTreeMap::new(),
            });
            let tools = client.list_tools().await.expect("local server reachable");
            assert_eq!(tools[0]["name"], json!("t"), "{host}");
        }
        server.abort();
    }

    /// The relaxation is for a LITERAL local target only: metadata stays
    /// refused, and so does a public-looking name (vetted at connect time).
    #[tokio::test]
    async fn metadata_and_non_literal_targets_keep_the_guard() {
        let err = http_client_for("http://169.254.169.254/latest/meta-data/")
            .await
            .unwrap_err();
        assert!(err.contains("blocked address"), "{err}");
        assert!(http_client_for("http://[fe80::1]/mcp").await.is_err());
    }

    #[tokio::test]
    async fn http_sse_response_after_notification_end_to_end() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            // Drain the request first: closing a socket with unread bytes
            // sends an RST, which can reset the client mid-body (a flaky
            // "error decoding response body").
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            let body = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n\
                        data: {\"jsonrpc\":\"2.0\",\"id\":5,\"result\":{\"tools\":[]}}\n\n";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{address}/mcp"))
            .send()
            .await
            .unwrap();
        let msg = parse_http_message(response, 5).await.unwrap();
        assert_eq!(msg["result"]["tools"], json!([]));
        server.await.unwrap();
    }

    /// integrations-1-06: a server that negotiates a newer known version is
    /// accepted, and every later HTTP request carries `MCP-Protocol-Version`;
    /// an unknown version fails naming what the server offered.
    #[tokio::test]
    async fn http_accepts_negotiated_versions_and_sends_the_version_header() {
        let seen =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, Option<String>)>::new()));
        let log = seen.clone();
        let offered = std::sync::Arc::new(std::sync::Mutex::new("2025-06-18".to_string()));
        let version = offered.clone();
        let app = axum::Router::new().route(
            "/mcp",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, axum::Json(request): axum::Json<Value>| {
                    let log = log.clone();
                    let version = version.lock().unwrap().clone();
                    async move {
                        let method = request["method"].as_str().unwrap_or("").to_string();
                        let header = headers
                            .get("mcp-protocol-version")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        log.lock().unwrap().push((method.clone(), header));
                        axum::Json(match method.as_str() {
                            "initialize" => json!({"jsonrpc":"2.0","id":request["id"],"result":{
                                "protocolVersion":version,"capabilities":{},
                                "serverInfo":{"name":"fixture","version":"1"}}}),
                            _ => json!({"jsonrpc":"2.0","id":request["id"],"result":{"tools":[]}}),
                        })
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = McpClient::new(Transport::Http {
            url: url.clone(),
            headers: BTreeMap::new(),
        });
        assert!(client.list_tools().await.unwrap().is_empty());
        let seen_now = seen.lock().unwrap().clone();
        assert_eq!(seen_now[0], ("initialize".to_string(), None));
        for (method, header) in &seen_now[1..] {
            assert_eq!(
                header.as_deref(),
                Some("2025-06-18"),
                "{method} lacks the header"
            );
        }
        assert!(seen_now.iter().any(|(m, _)| m == "tools/list"));

        *offered.lock().unwrap() = "2099-01-01".to_string();
        let error = McpClient::new(Transport::Http {
            url,
            headers: BTreeMap::new(),
        })
        .health()
        .await
        .unwrap_err();
        assert!(error.contains("\"2099-01-01\""), "{error}");
        assert!(error.contains(PROTOCOL_VERSION), "{error}");
        task.abort();
    }

    /// integrations-1-07: a stdio server that dies on startup explains itself
    /// on stderr; that tail reaches the error — with its configured secret env
    /// values redacted.
    #[tokio::test]
    async fn stdio_startup_failure_surfaces_redacted_stderr() {
        let client = McpClient::new(Transport::Stdio {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "echo \"FATAL: GITHUB_TOKEN rejected ($GITHUB_TOKEN)\" >&2; exit 1".into(),
            ],
            env: BTreeMap::from([("GITHUB_TOKEN".into(), "ghx-very-secret-value".into())]),
        });
        let error = client.health().await.unwrap_err();
        assert!(error.contains("server closed before responding"), "{error}");
        assert!(error.contains("FATAL: GITHUB_TOKEN rejected"), "{error}");
        assert!(
            !error.contains("ghx-very-secret-value"),
            "secret leaked: {error}"
        );

        // A noisy server keeps only the bounded tail.
        let client = McpClient::new(Transport::Stdio {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "i=0; while [ $i -lt 400 ]; do echo \"noise line $i\" >&2; i=$((i+1)); done; echo LAST >&2; exit 1"
                    .into(),
            ],
            env: BTreeMap::new(),
        });
        let error = client.health().await.unwrap_err();
        assert!(error.ends_with("LAST"), "{error}");
        assert!(!error.contains("noise line 0 "), "{error}");
        assert!(error.len() < STDERR_TAIL_BYTES + 200, "{}", error.len());
    }

    #[tokio::test]
    async fn concurrent_burst_keeps_two_server_processes() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("spawns");
        let client = std::sync::Arc::new(stdio_client_with(&[
            ("SPAWNS", log.display().to_string()),
            ("CALL_SLEEP", "0.3".into()),
        ]));
        let mut calls = tokio::task::JoinSet::new();
        for _ in 0..8 {
            let client = client.clone();
            calls.spawn(async move { client.call_tool("echo", &json!({})).await });
        }
        while let Some(result) = calls.join_next().await {
            assert!(result.unwrap().is_ok());
        }
        assert!(spawns(&log) <= SESSION_SLOTS);
    }

    #[tokio::test]
    async fn queued_call_rechecks_authorization_after_admission() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("spawns");
        let client = stdio_client_with(&[("SPAWNS", log.display().to_string())]);
        let first = client.checkout(None).await.unwrap();
        let second = client.checkout(None).await.unwrap();
        let allowed = std::sync::atomic::AtomicBool::new(true);
        let args = json!({});
        let call = client.call_tool_checked("echo", &args, || async {
            if allowed.load(std::sync::atomic::Ordering::SeqCst) {
                Ok(())
            } else {
                Err("revoked while queued".into())
            }
        });
        tokio::pin!(call);
        assert!(tokio::time::timeout(Duration::from_millis(30), &mut call)
            .await
            .is_err());
        allowed.store(false, std::sync::atomic::Ordering::SeqCst);
        drop(first);
        drop(second);
        assert!(matches!(call.await, Err(CheckedCallError::Denied(_))));
        assert_eq!(spawns(&log), 0, "revoked call must not open a transport");
    }

    #[tokio::test]
    async fn fresh_transport_rechecks_after_initialize_before_tool_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let calls = dir.path().join("calls");
        let log = dir.path().join("spawns");
        let client = stdio_client_with(&[
            ("SPAWNS", log.display().to_string()),
            ("CALLS", calls.display().to_string()),
        ]);
        let mut checks = 0;
        let result = client
            .call_tool_checked("echo", &json!({}), || {
                checks += 1;
                std::future::ready(if checks == 1 {
                    Ok(())
                } else {
                    Err("revoked during handshake".into())
                })
            })
            .await;
        assert!(matches!(result, Err(CheckedCallError::Denied(_))));
        assert_eq!(spawns(&log), 1, "initialize really ran");
        assert_eq!(spawns(&calls), 0, "tools/call was never delivered");
    }

    type HttpFixture = (
        McpClient,
        std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
        tokio::task::JoinHandle<()>,
    );

    async fn http_fixture(reply: impl Fn(Value) -> Value + Send + Sync + 'static) -> HttpFixture {
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = requests.clone();
        let reply = std::sync::Arc::new(reply);
        let app = axum::Router::new().route(
            "/mcp",
            axum::routing::post(move |axum::Json(request): axum::Json<Value>| {
                let log = log.clone();
                let reply = reply.clone();
                async move {
                    log.lock().unwrap().push(request.clone());
                    axum::Json(reply(request))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (
            McpClient::new(Transport::Http {
                url,
                headers: BTreeMap::new(),
            }),
            requests,
            task,
        )
    }

    fn handshake(request: &Value) -> Value {
        json!({"jsonrpc":"2.0", "id":request["id"], "result":{
            "protocolVersion":PROTOCOL_VERSION,"capabilities":{},
            "serverInfo":{"name":"fixture","version":"1"}
        }})
    }

    #[tokio::test]
    async fn http_discovery_follows_cursor_and_rejects_incomplete_catalogs() {
        for mode in [
            "complete",
            "cycle",
            "later_error",
            "malformed",
            "page_limit",
            "catalog_limit",
            "invalid_cursor",
        ] {
            let (client, log, task) = http_fixture(move |r| {
                if r["method"] != "tools/list" { return handshake(&r); }
                let second = r["params"].get("cursor").is_some();
                if second && mode == "later_error" {
                    return json!({"jsonrpc":"2.0","id":r["id"],"error":{"code":-32603,"message":"page failed"}});
                }
                let result = if second && mode == "malformed" {
                    json!({"tools":null})
                } else if mode == "catalog_limit" {
                    json!({"tools":[{"name":"large", "description":"x".repeat(600_000)}],"nextCursor":r["id"].to_string()})
                } else if mode == "invalid_cursor" {
                    json!({"tools":[],"nextCursor":42})
                } else if mode == "page_limit" {
                    json!({"tools":[],"nextCursor":r["id"].to_string()})
                } else if !second || mode == "cycle" {
                    json!({"tools":[{"name":"A"}],"nextCursor":"page2"})
                } else {
                    json!({"tools":[{"name":"B"}]})
                };
                json!({"jsonrpc":"2.0","id":r["id"],"result":result})
            }).await;
            let result = client.list_tools().await;
            task.abort();
            if mode == "complete" {
                let tools = result.unwrap();
                assert_eq!(
                    tools
                        .iter()
                        .map(|t| t["name"].as_str().unwrap())
                        .collect::<Vec<_>>(),
                    ["A", "B"]
                );
                let requests = log.lock().unwrap();
                let pages: Vec<_> = requests
                    .iter()
                    .filter(|r| r["method"] == "tools/list")
                    .collect();
                assert_eq!(pages.len(), 2);
                assert_eq!(pages[1]["params"]["cursor"], "page2");
            } else {
                let error = result.unwrap_err();
                let expected = match mode {
                    "cycle" => "repeated a cursor",
                    "later_error" => "page failed",
                    "malformed" => "expected tools array",
                    "page_limit" => "128 page limit",
                    "catalog_limit" => "16 MiB limit",
                    "invalid_cursor" => "nextCursor",
                    _ => unreachable!(),
                };
                assert!(error.contains(expected), "{mode}: {error}");
            }
        }
    }

    #[tokio::test]
    async fn http_rejected_or_malformed_handshake_never_announces_initialized() {
        for response in [
            json!({"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"unsupported protocol"}}),
            json!({"jsonrpc":"2.0","id":99,"result":{}}),
            json!({"jsonrpc":"2.0","id":1,"result":null}),
            json!({"jsonrpc":"2.0","id":1,"result":{}}),
        ] {
            let (client, log, task) = http_fixture(move |_| response.clone()).await;
            let result = client.health().await;
            task.abort();
            assert!(result.is_err(), "rejected handshake was healthy");
            assert_eq!(
                log.lock().unwrap().len(),
                1,
                "nothing follows a rejected initialize"
            );
        }
        let (client, log, task) = http_fixture(|r| handshake(&r)).await;
        assert!(client.health().await.is_ok());
        task.abort();
        assert_eq!(log.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn stdio_discovery_follows_cursor_and_handshake_failure_stops_delivery() {
        let script = echo_server_script().replace(
            "*'\"tools/list\"'*)",
            "*'\"tools/list\"'*) case \"$line\" in *'page2'*) printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"tools\":[{\"name\":\"second\"}]}}\\n' \"$id\" ;; *) printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"tools\":[{\"name\":\"first\"}],\"nextCursor\":\"page2\"}}\\n' \"$id\" ;; esac; continue ;; *'never'*)",
        );
        let client = McpClient::new(Transport::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), script],
            env: BTreeMap::new(),
        });
        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], "first");
        assert_eq!(tools[1]["name"], "second");

        let dir = tempfile::tempdir().unwrap();
        let calls = dir.path().join("calls");
        let script = echo_server_script().replace(
            "\"protocolVersion\":\"2024-11-05\"",
            "\"protocolVersion\":\"unsupported\"",
        );
        let client = McpClient::new(Transport::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), script],
            env: BTreeMap::from([("CALLS".into(), calls.display().to_string())]),
        });
        let error = client.call_tool("echo", &json!({})).await.err().unwrap();
        assert!(error.contains("protocolVersion"), "{error}");
        assert!(!calls.exists(), "no tool call follows rejected initialize");
    }

    // Drives the stdio client against a tiny shell MCP server so the framing +
    // initialize→list/call sequence is exercised end to end (no external deps).
    // Replies echo the request id (a pooled session numbers its requests).
    // `$SPAWNS` (optional) gets one line per server start; `$EXIT_AFTER_CALL`
    // makes the server exit after answering one tools/call; `$CALL_SLEEP`
    // (seconds) delays each tools/call answer.
    fn echo_server_script() -> String {
        r#"
[ -n "$SPAWNS" ] && echo x >> "$SPAWNS"
while IFS= read -r line; do
  [ -n "$LOG" ] && printf '%s\n' "$line" >> "$LOG"
  id=$(printf '%s' "$line" | grep -o '"id":[0-9]*' | head -n 1 | cut -d: -f2)
  case "$line" in
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"mock","version":"1"}}}\n' ;;
    *'"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","description":"echo","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"name":"hang"'*) sleep 20 & echo "pid $$" >> "$LOG" ;;
    *'"name":"slow"'*) while [ ! -e "$RELEASE" ]; do sleep 0.05; done; printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[],"isError":false}}\n' "$id" ;;
    *'"tools/call"'*) [ -n "$CALLS" ] && echo x >> "$CALLS"; [ -n "$CALL_SLEEP" ] && sleep "$CALL_SLEEP"; printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"ok"}],"isError":false}}\n' "$id"; [ -n "$EXIT_AFTER_CALL" ] && exit 0 ;;
    *'"ping"'*) if [ -n "$PING_REJECT" ]; then printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"Method not found"}}\n' "$id"; else printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"; fi ;;
    *'"notifications/initialized"'*) : ;;
  esac
done
"#
        .to_string()
    }

    fn stdio_client_with(extra: &[(&str, String)]) -> McpClient {
        let mut env: BTreeMap<String, String> = BTreeMap::new();
        env.insert("LC_ALL".into(), "C".into());
        env.insert(
            "PATH".into(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()),
        );
        for (k, v) in extra {
            env.insert((*k).to_string(), v.clone());
        }
        McpClient::new(Transport::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), echo_server_script()],
            env,
        })
    }

    fn stdio_client() -> McpClient {
        stdio_client_with(&[])
    }

    fn spawns(path: &std::path::Path) -> usize {
        std::fs::read_to_string(path)
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }

    #[tokio::test]
    async fn stdio_health_initializes() {
        assert!(stdio_client().health().await.is_ok());
    }

    #[tokio::test]
    async fn stdio_list_tools() {
        let tools = stdio_client().list_tools().await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], json!("echo"));
    }

    #[tokio::test]
    async fn stdio_call_tool() {
        let r = stdio_client()
            .call_tool("echo", &json!({"x":1}))
            .await
            .unwrap();
        assert!(!r.is_error);
        assert_eq!(r.content["content"][0]["text"], json!("ok"));
    }

    // SE-14: one spawn + initialize serves every op on a client.
    #[tokio::test]
    async fn stdio_session_is_reused_across_ops() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("spawns");
        let c = stdio_client_with(&[("SPAWNS", log.display().to_string())]);
        c.list_tools().await.unwrap();
        for _ in 0..5 {
            let r = c.call_tool("echo", &json!({})).await.unwrap();
            assert_eq!(r.content["content"][0]["text"], json!("ok"));
        }
        assert_eq!(spawns(&log), 1, "six ops, one server process");
        assert!(c.has_live_session());
    }

    // A parked child that died while idle is replaced transparently: the
    // request never reached it, so the fresh retry is safe.
    #[tokio::test]
    async fn a_dead_parked_session_is_replaced_once() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("spawns");
        let c = stdio_client_with(&[
            ("SPAWNS", log.display().to_string()),
            ("EXIT_AFTER_CALL", "1".into()),
        ]);
        c.call_tool("echo", &json!({})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await; // let it exit
        let r = c.call_tool("echo", &json!({})).await.unwrap();
        assert!(!r.is_error);
        assert_eq!(spawns(&log), 2);
    }

    // Concurrent ops all complete.
    #[tokio::test]
    async fn concurrent_ops_do_not_serialize() {
        let c = stdio_client();
        let args = json!({});
        let (a, b) = tokio::join!(c.call_tool("echo", &args), c.call_tool("echo", &args));
        assert!(a.is_ok() && b.is_ok());
    }

    // R3: a short op in flight is waited for (≤ BUSY_WAIT) instead of paying a
    // second server spawn — two concurrent calls, ONE process.
    #[tokio::test]
    async fn a_concurrent_call_reuses_the_busy_session_instead_of_spawning() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("spawns");
        let c = stdio_client_with(&[("SPAWNS", log.display().to_string())]);
        let args = json!({});
        let (a, b) = tokio::join!(c.call_tool("echo", &args), c.call_tool("echo", &args));
        assert!(a.is_ok() && b.is_ok());
        assert_eq!(
            spawns(&log),
            1,
            "the second call waited for the first session"
        );
    }

    // R3: ops slower than BUSY_WAIT open a SECOND parked session (not a
    // one-shot per call): later concurrent pairs reuse both — 2 spawns for
    // 3 rounds of 2 parallel calls (one-shots would be 1 + 3).
    #[tokio::test]
    async fn slow_parallel_calls_keep_a_pool_of_two_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("spawns");
        let c = stdio_client_with(&[
            ("SPAWNS", log.display().to_string()),
            ("CALL_SLEEP", "0.6".into()),
        ]);
        let args = json!({});
        for _ in 0..3 {
            let (a, b) = tokio::join!(c.call_tool("echo", &args), c.call_tool("echo", &args));
            assert!(a.is_ok() && b.is_ok());
        }
        assert_eq!(spawns(&log), 2, "two parked sessions serve every round");
    }

    /// Three hours on the callers' clock, with real sockets and pipes.
    async fn hours_pass() {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(3 * 3600)).await;
        tokio::time::resume();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    /// Wait until the log at `path` holds `n` lines with `text`.
    async fn logged(path: &std::path::Path, text: &str, n: usize) {
        for _ in 0..200 {
            let log = std::fs::read_to_string(path).unwrap_or_default();
            if log.matches(text).count() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{text:?} was not logged {n} times");
    }

    // A tool call has no limit, and long ones never keep others out.
    #[tokio::test]
    async fn long_calls_finish_and_leave_the_server_usable() {
        let dir = tempfile::tempdir().unwrap();
        let (log, release) = (dir.path().join("log"), dir.path().join("release"));
        let c = std::sync::Arc::new(stdio_client_with(&[
            ("LOG", log.display().to_string()),
            ("RELEASE", release.display().to_string()),
        ]));
        let mut long = tokio::task::JoinSet::new();
        for _ in 0..3 {
            let c = c.clone();
            long.spawn(async move { c.call_tool("slow", &json!({})).await });
        }
        logged(&log, "\"slow\"", 2).await;
        hours_pass().await;
        logged(&log, "\"slow\"", 3).await;
        hours_pass().await;
        let other = c.call_tool("echo", &json!({})).await;
        assert!(other.is_ok_and(|r| !r.is_error));
        assert_eq!(c.list_tools().await.unwrap().len(), 1);
        assert_eq!(long.len(), 3);
        assert!(long.try_join_next().is_none(), "nothing cut them");
        std::fs::write(&release, "").unwrap();
        while let Some(done) = long.join_next().await {
            assert!(!done.unwrap().unwrap().is_error);
        }
        assert!(c.has_live_session());
    }

    // More long calls than may run at once wait for their turn, not for a clock.
    #[tokio::test]
    async fn a_call_waits_for_its_turn_however_long() {
        let dir = tempfile::tempdir().unwrap();
        let (log, release) = (dir.path().join("log"), dir.path().join("release"));
        let c = std::sync::Arc::new(stdio_client_with(&[
            ("LOG", log.display().to_string()),
            ("RELEASE", release.display().to_string()),
        ]));
        let mut long = tokio::task::JoinSet::new();
        for _ in 0..LONG_CALLS + SESSION_SLOTS + 1 {
            let c = c.clone();
            long.spawn(async move { c.call_tool("slow", &json!({})).await });
        }
        for started in 1..=(LONG_CALLS + SESSION_SLOTS) / 2 {
            logged(&log, "\"slow\"", started * 2).await;
            hours_pass().await;
        }
        let sent = || {
            std::fs::read_to_string(&log)
                .unwrap()
                .matches("\"slow\"")
                .count()
        };
        assert_eq!(sent(), LONG_CALLS + SESSION_SLOTS, "one waits");
        let limit = Some(Duration::from_millis(50));
        assert!(c.checkout(limit).await.is_none(), "every session is in use");
        std::fs::write(&release, "").unwrap();
        while let Some(done) = long.join_next().await {
            assert!(!done.unwrap().unwrap().is_error);
        }
        assert_eq!(sent(), LONG_CALLS + SESSION_SLOTS + 1);
    }

    #[tokio::test]
    async fn a_killed_server_ends_the_call_and_it_is_not_sent_again() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let c = std::sync::Arc::new(stdio_client_with(&[("LOG", log.display().to_string())]));
        c.call_tool("echo", &json!({})).await.unwrap();
        let call = tokio::spawn({
            let c = c.clone();
            async move { c.call_tool("hang", &json!({})).await }
        });
        logged(&log, "pid ", 1).await;
        let text = std::fs::read_to_string(&log).unwrap();
        let pid = text.lines().find_map(|l| l.strip_prefix("pid ")).unwrap();
        let killed = Command::new("kill").args(["-9", pid]).status().await;
        assert!(killed.unwrap().success());
        let ended = tokio::time::timeout(Duration::from_secs(10), call).await;
        let error = ended.expect("the call ends").unwrap().err().unwrap();
        assert!(error.contains("exited"), "{error}");
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(text.matches("\"hang\"").count(), 1, "it may have run");
        assert!(c.call_tool("echo", &json!({})).await.is_ok());
    }

    // Its caller went away: the server hears it, and nothing keeps running.
    #[tokio::test]
    async fn a_call_given_up_is_cancelled_at_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let c = std::sync::Arc::new(stdio_client_with(&[("LOG", log.display().to_string())]));
        let call = tokio::spawn({
            let c = c.clone();
            async move { c.call_tool("hang", &json!({})).await }
        });
        logged(&log, "\"hang\"", 1).await;
        call.abort();
        logged(&log, "notifications/cancelled", 1).await;
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains(r#""requestId":2"#), "{text}");
        assert!(!c.has_live_session(), "its transport is not used again");
        assert!(c.call_tool("echo", &json!({})).await.is_ok());
    }

    /// A Streamable HTTP server: `slow` answers after hours, `dies` closes the
    /// connection, everything it is sent lands in the returned log.
    async fn http_server() -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
        use axum::response::IntoResponse;
        let seen = std::sync::Arc::<std::sync::Mutex<Vec<Value>>>::default();
        let log = seen.clone();
        let app = axum::Router::new().fallback(move |axum::Json(m): axum::Json<Value>| {
            log.lock().unwrap().push(m.clone());
            async move {
                match m.pointer("/params/name").and_then(Value::as_str) {
                    Some("slow") => hours_pass().await,
                    Some("hang") => std::future::pending().await,
                    Some("dies") => {
                        let body = futures_util::stream::iter([
                            Ok(": working\n\n".to_string()),
                            Err(std::io::Error::other("gone")),
                        ]);
                        let head = [("content-type", "text/event-stream")];
                        return (head, axum::body::Body::from_stream(body)).into_response();
                    }
                    _ => {}
                }
                match m["method"].as_str() {
                    Some("initialize") => axum::Json(handshake(&m)).into_response(),
                    _ if m.get("id").is_none() => axum::http::StatusCode::ACCEPTED.into_response(),
                    _ => axum::Json(json!({"jsonrpc":"2.0","id":m["id"],"result":{"content":[]}}))
                        .into_response(),
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, seen)
    }

    #[tokio::test]
    async fn an_http_call_has_no_limit_and_ends_with_its_connection() {
        let (url, seen) = http_server().await;
        let c = std::sync::Arc::new(McpClient::new(Transport::Http {
            url,
            headers: BTreeMap::new(),
        }));
        let slow = c.call_tool("slow", &json!({})).await;
        assert!(slow.is_ok(), "{:?}", slow.err());
        let calls = |name: &str| {
            let seen = seen.lock().unwrap();
            let named = seen.iter().filter(|m| m["params"]["name"] == name);
            named.count()
        };
        assert!(c.call_tool("dies", &json!({})).await.is_err());
        assert_eq!(calls("dies"), 1, "it may have run: never sent again");
        let call = tokio::spawn({
            let c = c.clone();
            async move { c.call_tool("hang", &json!({})).await }
        });
        while calls("hang") == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        call.abort();
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let seen = seen.lock().unwrap();
            let hang = seen.iter().find(|m| m["params"]["name"] == "hang").unwrap();
            let told = |m: &&Value| {
                m["method"] == "notifications/cancelled" && m["params"]["requestId"] == hang["id"]
            };
            if seen.iter().any(|m| told(&m)) {
                return;
            }
        }
        panic!("the server was not told");
    }

    #[tokio::test]
    async fn ping_method_not_found_preserves_parked_stdio_session_for_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("spawns");
        let c = stdio_client_with(&[
            ("SPAWNS", log.display().to_string()),
            ("PING_REJECT", "1".into()),
        ]);
        c.list_tools().await.unwrap();
        assert_eq!(spawns(&log), 1);
        let err = c.ping().await.unwrap_err();
        assert!(
            err.contains("-32601"),
            "expected method-not-found error: {err}"
        );
        assert!(
            c.has_live_session(),
            "complete JSON-RPC error reply must keep the healthy stdio session parked"
        );
        // Fallback tools/list must reuse the same parked process (no respawn).
        c.list_tools().await.unwrap();
        assert_eq!(
            spawns(&log),
            1,
            "fallback must reuse the existing stdio process"
        );
    }

    #[test]
    fn stderr_tail_redacts_longer_secret_before_shorter_prefix() {
        let mut env: BTreeMap<String, String> = BTreeMap::new();
        env.insert("API_ENV".into(), "prod".into());
        env.insert("API_TOKEN".into(), "prod-9f8e7d6c".into());
        let mut secrets: Vec<String> = env.values().filter(|v| v.len() >= 4).cloned().collect();
        secrets.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        let (_tx, drained) = tokio::sync::watch::channel(true);
        let tail = StderrTail {
            buf: std::sync::Arc::new(std::sync::Mutex::new(
                b"auth failed token=prod-9f8e7d6c env=prod"
                    .iter()
                    .copied()
                    .collect(),
            )),
            drained,
            secrets: std::sync::Arc::new(secrets),
        };
        assert_eq!(
            tail.render().as_deref(),
            Some("auth failed token=[redacted] env=[redacted]")
        );
    }

    #[test]
    fn sse_parser_handles_split_multiline_crlf_chunks_without_data_loss() {
        let mut parser = SseParser::default();
        let mut out = Vec::new();
        parser.feed(b"data: {\"a\":", &mut out);
        assert!(out.is_empty());
        parser.feed(b"1}\r\n\r\ndata: {\"b\":2}\n\ndata: {\"c\":3}", &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], serde_json::json!({"a": 1}));
        assert_eq!(out[1], serde_json::json!({"b": 2}));
        parser.finish(&mut out);
        assert_eq!(out.len(), 3);
        assert_eq!(out[2], serde_json::json!({"c": 3}));
    }
}
