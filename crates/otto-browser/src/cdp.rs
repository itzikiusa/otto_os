//! Minimal CDP-over-WebSocket client for lightpanda, plus the
//! [`BrowserEngine`] that drives it. Only the handful of Chrome DevTools
//! Protocol calls `LightpandaEngine` needs (`Target.createTarget`,
//! `Target.attachToTarget`, `Page.enable`/`navigate`, `Page.loadEventFired`,
//! `Runtime.evaluate`, `Target.closeTarget`) — not a general CDP client, add
//! methods only when a real caller needs them.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

use crate::diagnostics::FailedResource;
use crate::engine::{
    BrowserEngine, EngineError, MatchedNode, Page, PageRenderMeta, PAGE_BYTE_CAP, PAGE_TIMEOUT_SECS,
};
use crate::live::types::safe_segment;

/// Identity boundary for browser contexts, cookies, snapshots, and storage
/// (OT-23.02): every authenticated or workspace-scoped browser operation is
/// partitioned strictly by `(workspace_id, user_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BrowserIdentityScope {
    pub workspace_id: String,
    pub user_id: String,
}

impl BrowserIdentityScope {
    pub fn new(workspace_id: impl Into<String>, user_id: impl Into<String>) -> Self {
        Self {
            workspace_id: workspace_id.into(),
            user_id: user_id.into(),
        }
    }

    /// Canonical, delimiter-safe cache/storage partition key. Uses ASCII unit
    /// separator (`\x1f`) plus sanitized segments so no workspace or user id
    /// can collide with another scope.
    pub fn scope_key(&self) -> String {
        format!(
            "ws:{}\x1fuser:{}",
            safe_segment(&self.workspace_id),
            safe_segment(&self.user_id)
        )
    }

    pub fn matches(&self, workspace_id: &str, user_id: &str) -> bool {
        self.workspace_id == workspace_id && self.user_id == user_id
    }
}

const MAX_RECORDED_FAILURES: usize = 64;

/// One `Document` response seen during a navigation, tagged with CDP
/// `frameId` and `loaderId` so child iframe documents never overwrite the main
/// frame's pre-render baseline or HTTP status (OT-23.05).
struct DocResponseCandidate {
    req_id: String,
    frame_id: Option<String>,
    loader_id: Option<String>,
    status: Option<u16>,
    url: String,
}

/// Per-navigation network observations collected during a single CDP load
/// (OT-23.05 pre-render baseline, OT-23.11 failed subresources, OT-23.17 HTTP status).
#[derive(Default)]
struct NavTelemetry {
    requests: HashMap<String, (String, String, Option<String>, Option<String>)>,
    main_frame_id: Option<String>,
    main_loader_id: Option<String>,
    doc_responses: Vec<DocResponseCandidate>,
    doc_request_id: Option<String>,
    http_status: Option<u16>,
    failed_resources: Vec<FailedResource>,
}

impl NavTelemetry {
    fn set_nav_target(&mut self, frame_id: Option<String>, loader_id: Option<String>) {
        if frame_id.is_some() {
            self.main_frame_id = frame_id;
        }
        if loader_id.is_some() {
            self.main_loader_id = loader_id;
        }
        self.recompute_main_doc();
    }

    fn record_frame_navigated(&mut self, params: &Value) {
        let Some(frame) = params.get("frame") else {
            return;
        };
        // Only top-level frames lack `parentId`.
        let is_child = frame
            .get("parentId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if is_child {
            return;
        }
        if let Some(fid) = frame
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.main_frame_id = Some(fid.to_string());
        }
        if let Some(lid) = frame
            .get("loaderId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.main_loader_id = Some(lid.to_string());
        }
        self.recompute_main_doc();
    }

    fn record_request(&mut self, params: &Value) {
        let Some(req_id) = params.get("requestId").and_then(Value::as_str) else {
            return;
        };
        let url = params
            .pointer("/request/url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let rtype = params
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("other")
            .to_ascii_lowercase();
        let frame_id = params
            .get("frameId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let loader_id = params
            .get("loaderId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if rtype == "document" {
            if self.main_frame_id.is_none() && frame_id.is_some() {
                self.main_frame_id = frame_id.clone();
            }
            if self.main_loader_id.is_none() && loader_id.is_some() {
                self.main_loader_id = loader_id.clone();
            }
        }
        if self.requests.len() < 512 {
            self.requests
                .insert(req_id.to_string(), (url, rtype, frame_id, loader_id));
        }
    }

    fn record_response(&mut self, params: &Value) {
        let req_id = params
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let recorded = self.requests.get(req_id);
        let rtype = params
            .get("type")
            .and_then(Value::as_str)
            .or_else(|| recorded.map(|(_, t, _, _)| t.as_str()))
            .unwrap_or("other")
            .to_ascii_lowercase();
        let status = params
            .pointer("/response/status")
            .and_then(Value::as_u64)
            .and_then(|s| u16::try_from(s).ok());
        let url = params
            .pointer("/response/url")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| recorded.map(|(u, _, _, _)| u.clone()))
            .unwrap_or_default();
        let frame_id = params
            .get("frameId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| recorded.and_then(|(_, _, f, _)| f.clone()));
        let loader_id = params
            .get("loaderId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| recorded.and_then(|(_, _, _, l)| l.clone()));

        if rtype == "document" && !req_id.is_empty() {
            if self.main_frame_id.is_none() && frame_id.is_some() {
                self.main_frame_id = frame_id.clone();
            }
            if self.main_loader_id.is_none() && loader_id.is_some() {
                self.main_loader_id = loader_id.clone();
            }
            self.doc_responses.push(DocResponseCandidate {
                req_id: req_id.to_string(),
                frame_id,
                loader_id,
                status,
                url: url.clone(),
            });
            self.recompute_main_doc();
        }

        if let Some(code) = status.filter(|&c| c >= 400) {
            if self.failed_resources.len() < MAX_RECORDED_FAILURES && !url.is_empty() {
                let status_text = params
                    .pointer("/response/statusText")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let reason = if status_text.is_empty() {
                    format!("HTTP {code}")
                } else {
                    format!("HTTP {code} {status_text}")
                };
                self.failed_resources.push(FailedResource {
                    source_url: String::new(),
                    url,
                    resource_type: rtype,
                    status: Some(code),
                    reason,
                });
            }
        }
    }

    fn recompute_main_doc(&mut self) {
        self.recompute_main_doc_for_url(None);
    }

    /// Select ONLY the main frame/loader's document response (taking the final
    /// hop on the main frame if it redirected, and ignoring child iframe
    /// documents even when they finish last — OT-23.05).
    fn recompute_main_doc_for_url(&mut self, final_url: Option<&str>) {
        let mut chosen: Option<&DocResponseCandidate> = None;

        if self.main_frame_id.is_some() || self.main_loader_id.is_some() {
            for cand in &self.doc_responses {
                let frame_ok = match (&self.main_frame_id, &cand.frame_id) {
                    (Some(mf), Some(cf)) => mf == cf,
                    (Some(_), None) => true,
                    (None, _) => true,
                };
                let loader_ok = match (&self.main_loader_id, &cand.loader_id) {
                    (Some(ml), Some(cl)) => ml == cl,
                    (Some(_), None) => true,
                    (None, _) => true,
                };
                if frame_ok && loader_ok {
                    chosen = Some(cand);
                }
            }
        }

        if chosen.is_none() {
            if let Some(target_url) = final_url.filter(|u| !u.is_empty()) {
                chosen = self
                    .doc_responses
                    .iter()
                    .rev()
                    .find(|c| c.url == target_url);
            }
        }

        if chosen.is_none() {
            // Minimal engines without frameId/loaderId: keep the first non-3xx
            // main document response rather than letting a late iframe overwrite it.
            chosen = self
                .doc_responses
                .iter()
                .find(|c| c.status.is_none_or(|s| !(300..400).contains(&s)))
                .or_else(|| self.doc_responses.first());
        }

        if let Some(c) = chosen {
            self.doc_request_id = Some(c.req_id.clone());
            self.http_status = c.status;
        }
    }

    fn record_loading_failed(&mut self, params: &Value) {
        if self.failed_resources.len() >= MAX_RECORDED_FAILURES {
            return;
        }
        let req_id = params
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (url, recorded_type) = self
            .requests
            .get(req_id)
            .map(|(u, t, _, _)| (u.clone(), t.clone()))
            .unwrap_or_else(|| (String::new(), "other".to_string()));
        let rtype = params
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .unwrap_or(recorded_type);
        let error_text = params
            .get("errorText")
            .and_then(Value::as_str)
            .unwrap_or("Network load failed")
            .trim()
            .to_string();
        if !url.is_empty() {
            self.failed_resources.push(FailedResource {
                source_url: String::new(),
                url,
                resource_type: rtype,
                status: None,
                reason: error_text,
            });
        }
    }

    fn into_meta(mut self, final_url: &str, pre_render_markdown: Option<String>) -> PageRenderMeta {
        for r in &mut self.failed_resources {
            r.source_url = final_url.to_string();
        }
        PageRenderMeta {
            pre_render_markdown,
            failed_resources: self.failed_resources,
            http_status: self.http_status,
            cookie_expires_at_epoch_secs: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CdpError {
    #[error("websocket connect failed: {0}")]
    Connect(String),
    #[error("websocket closed")]
    Closed,
    #[error("cdp protocol error: {0}")]
    Protocol(String),
    #[error("timed out waiting for {0}")]
    Timeout(String),
    /// A top-level document request (navigation or redirect hop) was refused
    /// by the SSRF guard. Carries the refused host, never the full URL.
    #[error("navigation to {0} blocked (SSRF guard)")]
    Blocked(String),
    /// The rendered DOM exceeded the page byte cap before WS serialization.
    #[error("page exceeded {0} byte cap")]
    TooLarge(usize),
}

/// Capacity of the bounded CDP event channel per `CdpClient`. Large enough to
/// buffer normal navigation + interception traffic without stalling replies,
/// while bounding daemon memory if an engine floods events.
const CDP_EVENTS_CAP: usize = 1024;

/// RAII cleanup guard ensuring Lightpanda targets and browser contexts are
/// closed/disposed even if the driving future times out or is cancelled mid-await.
struct CdpCleanupGuard {
    client: Arc<CdpClient>,
    ctx_id: Option<String>,
    target_id: Option<String>,
    armed: bool,
}

impl CdpCleanupGuard {
    fn new(client: Arc<CdpClient>) -> Self {
        Self {
            client,
            ctx_id: None,
            target_id: None,
            armed: true,
        }
    }

    fn set_ctx(&mut self, id: String) {
        self.ctx_id = Some(id);
    }

    fn set_target(&mut self, id: String) {
        self.target_id = Some(id);
    }

    async fn cleanup(mut self) {
        // The independent cleanup task retains both IDs if the page timeout
        // or request cancellation drops the caller while teardown is running.
        self.armed = false;
        let client = self.client.clone();
        let target_id = self.target_id.take();
        let ctx_id = self.ctx_id.take();
        let _ = tokio::spawn(cleanup_resources(client, target_id, ctx_id)).await;
    }
}

impl Drop for CdpCleanupGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let client = self.client.clone();
        let target_id = self.target_id.take();
        let ctx_id = self.ctx_id.take();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(cleanup_resources(client, target_id, ctx_id));
        }
    }
}

async fn cleanup_resources(
    client: Arc<CdpClient>,
    target_id: Option<String>,
    ctx_id: Option<String>,
) {
    let limit = Duration::from_secs(2);
    if let Some(tid) = target_id {
        let _ = tokio::time::timeout(limit, client.close_target(&tid)).await;
    }
    if let Some(cid) = ctx_id {
        let _ = tokio::time::timeout(limit, client.dispose_browser_context(&cid)).await;
    }
    client.close().await;
}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

/// Removes a call's `pending` entry when the call ends — however it ends: a
/// reply (the reader already took it: a no-op), a timeout, a send failure,
/// or the caller's future being DROPPED mid-wait (page request aborted, route
/// future cancelled), which used to leak the entry for the connection's life.
struct PendingGuard {
    pending: PendingMap,
    id: u64,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        let id = self.id;
        match self.pending.try_lock() {
            Ok(mut map) => {
                map.remove(&id);
            }
            // Contended (the reader is delivering): remove it off-thread.
            Err(_) => {
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    let pending = self.pending.clone();
                    rt.spawn(async move {
                        pending.lock().await.remove(&id);
                    });
                }
            }
        }
    }
}

/// One WebSocket connection to a lightpanda CDP endpoint, with a background
/// reader task that demuxes command replies (by `id`) from events.
///
/// Owns the reader/writer task handles and aborts both on drop (or via the
/// explicit [`CdpClient::close`]) — without that, each connection would leak
/// its WebSocket task pair, since dropping just the `out` sender doesn't
/// tear down the reader half sharing the split socket.
pub struct CdpClient {
    next_id: AtomicU64,
    pending: PendingMap,
    out: mpsc::Sender<Message>,
    /// Raw CDP events (`method`, `params`), single-consumer — bounded so a
    /// noisy page cannot grow daemon memory without limit.
    events: Mutex<mpsc::Receiver<(String, Value)>>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl CdpClient {
    /// `PAGE_TIMEOUT_SECS`-bounded so a sidecar that accepts the TCP
    /// connection but never completes the WS upgrade can't hang forever.
    pub async fn connect(ws_url: &str) -> Result<Self, CdpError> {
        let (ws, _) = tokio::time::timeout(
            Duration::from_secs(PAGE_TIMEOUT_SECS),
            tokio_tungstenite::connect_async(ws_url),
        )
        .await
        .map_err(|_| CdpError::Timeout("websocket handshake".into()))?
        .map_err(|e| CdpError::Connect(e.to_string()))?;
        let (mut write, mut read) = ws.split();

        let (out_tx, mut out_rx) = mpsc::channel::<Message>(64);
        let writer = tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                if write.send(msg).await.is_err() {
                    break;
                }
            }
        });

        let (events_tx, events_rx) = mpsc::channel::<(String, Value)>(CDP_EVENTS_CAP);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let pending_reader = pending.clone();
        let reader = tokio::spawn(async move {
            while let Some(Ok(msg)) = read.next().await {
                let Message::Text(text) = msg else { continue };
                let Ok(mut v) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(id) = v.get("id").and_then(Value::as_u64) {
                    if let Some(tx) = pending_reader.lock().await.remove(&id) {
                        let _ = tx.send(v);
                    }
                } else if let Some(method) = v.get("method").and_then(Value::as_str) {
                    let method = method.to_string();
                    // Consume navigation, interception, and network diagnostic events.
                    if matches!(
                        method.as_str(),
                        "Fetch.requestPaused"
                            | "Page.loadEventFired"
                            | "Network.requestWillBeSent"
                            | "Network.responseReceived"
                            | "Network.loadingFailed"
                    ) && events_tx.try_send((method, v["params"].take())).is_err()
                    {
                        break;
                    }
                }
            }
            pending_reader.lock().await.clear();
        });

        Ok(Self {
            next_id: AtomicU64::new(1),
            pending,
            out: out_tx,
            events: Mutex::new(events_rx),
            reader,
            writer,
        })
    }

    /// Best-effort graceful shutdown: send a WS close frame, then abort both
    /// background tasks. Safe to call more than once, and safe to skip —
    /// `Drop` aborts both tasks unconditionally as a safety net either way.
    pub async fn close(&self) {
        let _ = self.out.try_send(Message::Close(None));
        self.reader.abort();
        self.writer.abort();
    }

    async fn call(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, CdpError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let _entry = PendingGuard {
            pending: self.pending.clone(),
            id,
        };

        let mut frame = json!({"id": id, "method": method, "params": params});
        if let Some(sid) = session_id {
            frame["sessionId"] = json!(sid);
        }
        if self.reader.is_finished()
            || self
                .out
                .try_send(Message::Text(frame.to_string().into()))
                .is_err()
        {
            return Err(CdpError::Closed); // `_entry` drops the pending entry
        }

        let resp = match tokio::time::timeout(Duration::from_secs(PAGE_TIMEOUT_SECS), rx).await {
            Ok(r) => r.map_err(|_| CdpError::Closed)?,
            // No reply will ever be awaited for this id: `_entry` drops its
            // sender, or every timed-out call would leak a `pending` entry.
            Err(_) => return Err(CdpError::Timeout(method.to_string())),
        };
        if let Some(err) = resp.get("error") {
            return Err(CdpError::Protocol(err.to_string()));
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }

    pub async fn create_target(&self, url: &str) -> Result<String, CdpError> {
        self.create_target_in(url, None).await
    }

    /// `Target.createTarget`, inside `browser_context_id` when given.
    pub async fn create_target_in(
        &self,
        url: &str,
        browser_context_id: Option<&str>,
    ) -> Result<String, CdpError> {
        let mut params = json!({"url": url});
        if let Some(ctx) = browser_context_id {
            params["browserContextId"] = json!(ctx);
        }
        let result = self.call("Target.createTarget", params, None).await?;
        result
            .get("targetId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| CdpError::Protocol("Target.createTarget: no targetId".into()))
    }

    pub async fn attach_to_target(&self, target_id: &str) -> Result<String, CdpError> {
        let result = self
            .call(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
                None,
            )
            .await?;
        result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| CdpError::Protocol("Target.attachToTarget: no sessionId".into()))
    }

    pub async fn enable_page(&self, session_id: &str) -> Result<(), CdpError> {
        self.call("Page.enable", json!({}), Some(session_id))
            .await?;
        Ok(())
    }

    /// Best-effort `Network.enable` for collecting same-navigation HTTP status,
    /// pre-render document HTML, and subresource failures (OT-23.05/11/17).
    pub async fn enable_network(&self, session_id: &str) -> Result<(), CdpError> {
        self.call("Network.enable", json!({}), Some(session_id))
            .await?;
        Ok(())
    }

    /// Best-effort `Network.getResponseBody` for the document's pre-JS initial
    /// HTML payload (OT-23.05). Returns `None` if unsupported or base64-only.
    pub async fn get_response_body(&self, session_id: &str, request_id: &str) -> Option<String> {
        let val = self
            .call(
                "Network.getResponseBody",
                json!({"requestId": request_id}),
                Some(session_id),
            )
            .await
            .ok()?;
        if val
            .get("base64Encoded")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return None;
        }
        let body = val.get("body").and_then(Value::as_str)?;
        if body.len() > PAGE_BYTE_CAP {
            return None;
        }
        Some(body.to_string())
    }

    pub async fn navigate(&self, session_id: &str, url: &str) -> Result<(), CdpError> {
        let _ = self.navigate_with_ids(session_id, url).await?;
        Ok(())
    }

    /// Navigate `session_id` to `url` and return the main `(frameId, loaderId)`
    /// reported by `Page.navigate` so document telemetry ignores child iframes.
    async fn navigate_with_ids(
        &self,
        session_id: &str,
        url: &str,
    ) -> Result<(Option<String>, Option<String>), CdpError> {
        let val = self
            .call("Page.navigate", json!({"url": url}), Some(session_id))
            .await?;
        let frame_id = val
            .get("frameId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let loader_id = val
            .get("loaderId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Ok((frame_id, loader_id))
    }

    /// Turn on CDP request interception (`Fetch.enable`, request stage, every
    /// URL) for `session_id`: from here on every network request the page
    /// makes — the navigation, each redirect hop, subresources, XHR/fetch —
    /// is PAUSED until [`Self::pump_until_load`] answers it. Errors when the
    /// engine does not implement the `Fetch` domain.
    pub async fn enable_request_interception(&self, session_id: &str) -> Result<(), CdpError> {
        self.call(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]}),
            Some(session_id),
        )
        .await?;
        Ok(())
    }

    /// Drain events until `Page.loadEventFired` arrives, or `timeout` elapses,
    /// answering every `Fetch.requestPaused` event while waiting and recording
    /// same-navigation network telemetry (document request id, HTTP status,
    /// subresource failures) for OT-23.05 / OT-23.11 / OT-23.17.
    pub async fn pump_until_load(
        &self,
        session_id: &str,
        timeout: Duration,
        guard: bool,
    ) -> Result<(), CdpError> {
        let _ = self
            .pump_until_load_with_telemetry(session_id, timeout, guard)
            .await?;
        Ok(())
    }

    async fn pump_until_load_with_telemetry(
        &self,
        session_id: &str,
        timeout: Duration,
        guard: bool,
    ) -> Result<NavTelemetry, CdpError> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut events = self.events.lock().await;
        // Per-navigation verdict cache keyed by scheme://host:port, so a page
        // with 100 subresources on one CDN costs one DNS vetting, not 100.
        let mut verdicts: HashMap<String, bool> = HashMap::new();
        let mut telemetry = NavTelemetry::default();
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(CdpError::Timeout("Page.loadEventFired".into()));
            }
            match tokio::time::timeout(remaining, events.recv()).await {
                Ok(Some((method, _))) if method == "Page.loadEventFired" => return Ok(telemetry),
                Ok(Some((method, params))) if method == "Fetch.requestPaused" => {
                    self.answer_paused(session_id, &params, guard, &mut verdicts)
                        .await?;
                }
                Ok(Some((method, params))) if method == "Page.frameNavigated" => {
                    telemetry.record_frame_navigated(&params);
                }
                Ok(Some((method, params))) if method == "Network.requestWillBeSent" => {
                    telemetry.record_request(&params);
                }
                Ok(Some((method, params))) if method == "Network.responseReceived" => {
                    telemetry.record_response(&params);
                }
                Ok(Some((method, params))) if method == "Network.loadingFailed" => {
                    telemetry.record_loading_failed(&params);
                }
                Ok(Some(_)) => continue,
                Ok(None) => return Err(CdpError::Closed),
                Err(_) => return Err(CdpError::Timeout("Page.loadEventFired".into())),
            }
        }
    }

    async fn answer_paused(
        &self,
        session_id: &str,
        params: &Value,
        guard: bool,
        verdicts: &mut HashMap<String, bool>,
    ) -> Result<(), CdpError> {
        let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
            return Ok(());
        };
        let url = params
            .pointer("/request/url")
            .and_then(Value::as_str)
            .unwrap_or("");
        let allowed = if !guard {
            true
        } else {
            let key = origin_key(url);
            match verdicts.get(&key) {
                Some(v) => *v,
                None => {
                    let v = request_allowed(url).await;
                    verdicts.insert(key, v);
                    v
                }
            }
        };
        if allowed {
            self.call(
                "Fetch.continueRequest",
                json!({"requestId": request_id}),
                Some(session_id),
            )
            .await?;
            return Ok(());
        }
        let _ = self
            .call(
                "Fetch.failRequest",
                json!({"requestId": request_id, "errorReason": "BlockedByClient"}),
                Some(session_id),
            )
            .await;
        // A refused document (navigation / redirect hop) ends the page. An
        // engine that omits `resourceType` is treated the same (fail closed).
        if params
            .get("resourceType")
            .and_then(Value::as_str)
            .is_none_or(|t| t == "Document")
        {
            return Err(CdpError::Blocked(host_for_error(url)));
        }
        Ok(())
    }

    pub async fn evaluate_outer_html(&self, session_id: &str) -> Result<String, CdpError> {
        // Enforce PAGE_BYTE_CAP in JS BEFORE serializing the entire DOM over
        // CDP WebSocket so an adversarial multi-hundred-MB DOM cannot OOM the
        // daemon before the Rust length check runs.
        let expr = format!(
            "(() => {{\
                const el = document.documentElement;\
                if (!el) return '';\
                const h = el.outerHTML;\
                if (h.length > {cap}) return {{ __otto_too_large: true }};\
                if (h.length > {third} && typeof TextEncoder !== 'undefined' && new TextEncoder().encode(h).length > {cap}) {{\
                    return {{ __otto_too_large: true }};\
                }}\
                return h;\
            }})()",
            cap = PAGE_BYTE_CAP,
            third = PAGE_BYTE_CAP / 3
        );
        let val = self.evaluate(session_id, &expr).await?;
        if val
            .get("__otto_too_large")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err(CdpError::TooLarge(PAGE_BYTE_CAP));
        }
        val.as_str()
            .map(str::to_string)
            .ok_or_else(|| CdpError::Protocol("Runtime.evaluate: no string value".into()))
    }

    /// Run `expression` in the page and return its JSON-encoded result
    /// (`Runtime.evaluate` with `returnByValue: true`). Generalizes
    /// `evaluate_outer_html` for callers that need something other than a
    /// bare string (e.g. a boolean login-success check).
    pub async fn evaluate(&self, session_id: &str, expression: &str) -> Result<Value, CdpError> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true}),
                Some(session_id),
            )
            .await?;
        if let Some(details) = result.get("exceptionDetails") {
            return Err(CdpError::Protocol(format!(
                "Runtime.evaluate threw: {details}"
            )));
        }
        Ok(result
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// A fresh, isolated browser context (own cookie jar / storage).
    pub async fn create_browser_context(&self) -> Result<String, CdpError> {
        let result = self
            .call("Target.createBrowserContext", json!({}), None)
            .await?;
        result
            .get("browserContextId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                CdpError::Protocol("Target.createBrowserContext: no browserContextId".into())
            })
    }

    pub async fn dispose_browser_context(&self, id: &str) -> Result<(), CdpError> {
        self.call(
            "Target.disposeBrowserContext",
            json!({"browserContextId": id}),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn close_target(&self, target_id: &str) -> Result<(), CdpError> {
        self.call("Target.closeTarget", json!({"targetId": target_id}), None)
            .await?;
        Ok(())
    }
}

impl Drop for CdpClient {
    fn drop(&mut self) {
        // Safety net if `close()` wasn't called (e.g. an early `?` return) —
        // stops the reader/writer tasks so a connection never outlives the
        // client that owns it.
        self.reader.abort();
        self.writer.abort();
    }
}

/// Error for a failed fill-and-submit evaluation. The page's
/// `exceptionDetails` (a throwing `value` setter or input handler) can carry
/// the value just assigned — the PASSWORD — so the details never travel on:
/// this error reaches the agent and the daemon log. Transport failures keep
/// their (credential-free) mapping.
fn login_fill_error(e: CdpError) -> EngineError {
    match e {
        CdpError::Protocol(_) => {
            EngineError::Nav("the login page's script failed while filling the form".into())
        }
        other => cdp_err(other),
    }
}

fn cdp_err(e: CdpError) -> EngineError {
    match e {
        CdpError::Connect(msg) => EngineError::Unavailable(msg),
        CdpError::Closed => EngineError::Unavailable("cdp websocket closed".into()),
        CdpError::Protocol(msg) => EngineError::Nav(msg),
        CdpError::Timeout(_) => EngineError::Timeout(PAGE_TIMEOUT_SECS),
        e @ CdpError::Blocked(_) => EngineError::Nav(e.to_string()),
        CdpError::TooLarge(cap) => EngineError::TooLarge(cap),
    }
}

/// SSRF verdict for one request the page makes (navigation, redirect hop,
/// subresource, XHR). Non-network schemes (`data:`/`blob:`/`about:`) pass;
/// everything else must satisfy `otto_netguard::check_url` — http(s)/ws(s)
/// only, and no loopback / private / link-local / metadata address.
pub(crate) async fn request_allowed(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if matches!(parsed.scheme(), "data" | "blob" | "about") {
        return true;
    }
    if !otto_netguard::check_url_literal(&parsed) {
        return false;
    }
    otto_netguard::check_url(url).await.is_ok()
}

/// Cache key for [`request_allowed`] verdicts: `scheme://host:port`.
fn origin_key(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(u) => format!(
            "{}://{}:{}",
            u.scheme(),
            u.host_str().unwrap_or(""),
            u.port_or_known_default().unwrap_or(0)
        ),
        Err(_) => url.to_string(),
    }
}

/// Host of a refused URL for an error message (never the path/query, which
/// may carry tokens).
fn host_for_error(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "an unparseable url".into())
}

/// Drives a lightpanda sidecar over CDP: navigate, wait for load, snapshot
/// the DOM. Runs JS, so pages it returns are never `degraded`.
///
/// SSRF: the route layer netguard-checks the URL it hands us, but the engine
/// then follows redirects and loads subresources/XHR on its own. A guarded
/// engine ([`Self::new`]) therefore intercepts EVERY request the page makes
/// (`Fetch.enable`) and vets it through `otto-netguard` before letting it go,
/// and re-checks the settled `location.href`. An engine build that cannot
/// intercept is refused (reported `Unavailable`, so [`crate::BrowserService`]
/// degrades to the guarded plain fetch) rather than browsing unguarded.
/// Residual: lightpanda resolves hostnames itself, so a request is vetted on
/// our resolution of the name, not pinned to it.
pub struct LightpandaEngine {
    cdp_url: String,
    /// Vet every request through the SSRF guard. Only fixtures pointing the
    /// engine at a loopback test server turn this off ([`Self::new_unguarded`]).
    guard: bool,
    /// Latched when the engine rejected `Fetch.enable`: every later call is
    /// refused up front instead of re-probing per page.
    interception_unsupported: AtomicBool,
}

impl LightpandaEngine {
    /// A guarded engine — what the daemon uses.
    pub fn new(cdp_url: String) -> Self {
        Self {
            cdp_url,
            guard: true,
            interception_unsupported: AtomicBool::new(false),
        }
    }

    /// An engine WITHOUT request interception / SSRF vetting. For tests that
    /// drive a real sidecar against a loopback fixture server only — never
    /// for user-supplied URLs.
    pub fn new_unguarded(cdp_url: String) -> Self {
        Self {
            cdp_url,
            guard: false,
            interception_unsupported: AtomicBool::new(false),
        }
    }

    /// `false` once this (guarded) engine found it cannot intercept requests.
    pub fn interception_ok(&self) -> bool {
        !(self.guard && self.interception_unsupported.load(Ordering::Relaxed))
    }

    /// Guarded navigation: enable interception (when guarding), then run
    /// `Page.navigate` CONCURRENTLY with the event pump — with interception on,
    /// the navigation request itself is paused until the pump continues it, so
    /// awaiting `navigate` first could stall. Finally re-vet the settled
    /// `location.href` (belt and braces for engines that don't pause redirect
    /// hops).
    async fn navigate_guarded(
        &self,
        client: &CdpClient,
        session_id: &str,
        url: &str,
    ) -> Result<String, EngineError> {
        let (href, _) = self
            .navigate_guarded_with_telemetry(client, session_id, url)
            .await?;
        Ok(href)
    }

    async fn navigate_guarded_with_telemetry(
        &self,
        client: &CdpClient,
        session_id: &str,
        url: &str,
    ) -> Result<(String, NavTelemetry), EngineError> {
        if self.guard {
            if !self.interception_ok() {
                return Err(unsupported_interception());
            }
            match client.enable_request_interception(session_id).await {
                Ok(()) => {}
                // The engine answered and said no: it lacks the Fetch domain.
                // Latch, so later pages skip straight to the plain fetch.
                Err(CdpError::Protocol(_)) => {
                    self.interception_unsupported.store(true, Ordering::Relaxed);
                    tracing::warn!(
                        "browser: lightpanda does not support CDP request interception \
                         (Fetch.enable); refusing JS browsing and using the guarded plain fetch"
                    );
                    return Err(unsupported_interception());
                }
                Err(e) => return Err(cdp_err(e)),
            }
        }
        let nav = client.navigate_with_ids(session_id, url);
        let load = client.pump_until_load_with_telemetry(
            session_id,
            Duration::from_secs(PAGE_TIMEOUT_SECS),
            self.guard,
        );
        tokio::pin!(nav);
        tokio::pin!(load);
        let (mut telemetry, (nav_frame_id, nav_loader_id)) = tokio::select! {
            r = &mut load => {
                let t = r.map_err(cdp_err)?;
                let ids = nav.await.map_err(cdp_err)?;
                (t, ids)
            }
            r = &mut nav => {
                let ids = r.map_err(cdp_err)?;
                let t = load.await.map_err(cdp_err)?;
                (t, ids)
            }
        };
        telemetry.set_nav_target(nav_frame_id, nav_loader_id);
        let href = client
            .evaluate(session_id, "location.href")
            .await
            .map_err(cdp_err)?;
        let href = href.as_str().unwrap_or(url);
        if self.guard && !request_allowed(href).await {
            return Err(cdp_err(CdpError::Blocked(host_for_error(href))));
        }
        telemetry.recompute_main_doc_for_url(Some(href));
        Ok((href.to_string(), telemetry))
    }

    /// Navigate and snapshot `url` inside a STRICTLY isolated CDP browser
    /// context bound to `scope = (workspace_id, user_id)`. Unlike the
    /// legacy unscoped `fetch_page`, this fails closed if the engine cannot
    /// create an isolated context so cookies/storage can never leak across
    /// workspace or user boundaries.
    pub async fn fetch_page_scoped(
        &self,
        scope: &BrowserIdentityScope,
        url: &str,
    ) -> Result<Page, EngineError> {
        let (page, _) = self.fetch_page_scoped_with_meta(scope, url).await?;
        Ok(page)
    }

    /// Scoped CDP fetch returning both the settled [`Page`] and same-navigation
    /// [`PageRenderMeta`] (pre-render baseline, failed resources, HTTP status).
    pub async fn fetch_page_scoped_with_meta(
        &self,
        scope: &BrowserIdentityScope,
        url: &str,
    ) -> Result<(Page, PageRenderMeta), EngineError> {
        let (final_url, html, meta) = tokio::time::timeout(
            Duration::from_secs(PAGE_TIMEOUT_SECS),
            self.navigate_and_snapshot_scoped_inner(scope, url),
        )
        .await
        .unwrap_or(Err(EngineError::Timeout(PAGE_TIMEOUT_SECS)))?;
        let page = crate::build_page(&final_url, html, false, self.name()).await?;
        Ok((page, meta))
    }

    async fn navigate_and_snapshot_scoped_inner(
        &self,
        scope: &BrowserIdentityScope,
        url: &str,
    ) -> Result<(String, String, PageRenderMeta), EngineError> {
        let client = Arc::new(CdpClient::connect(&self.cdp_url).await.map_err(cdp_err)?);
        let mut guard = CdpCleanupGuard::new(client.clone());
        let ctx = match client.create_browser_context().await {
            Ok(id) => {
                guard.set_ctx(id.clone());
                id
            }
            Err(e) => {
                guard.cleanup().await;
                return Err(EngineError::Unavailable(format!(
                    "browser engine cannot create an isolated context for scope {}: {e}",
                    scope.scope_key()
                )));
            }
        };
        let result = self
            .drive_in_with_meta(&client, url, Some(&ctx), &mut guard)
            .await;
        guard.cleanup().await;
        let (final_url, html, meta) = result?;
        if html.len() > PAGE_BYTE_CAP {
            return Err(EngineError::TooLarge(PAGE_BYTE_CAP));
        }
        Ok((final_url, html, meta))
    }

    /// Scoped sign-in bound to `(workspace_id, user_id)`. Enforces an isolated
    /// browser context (never the default context) and disposes it immediately
    /// after completing the login check.
    pub async fn login_scoped(
        &self,
        scope: &BrowserIdentityScope,
        url: &str,
        username: &str,
        password: &str,
    ) -> Result<bool, EngineError> {
        let _scope_key = scope.scope_key();
        self.login_flow(url, username, password).await
    }

    /// Caller must netguard-check `url` first — see crate docs.
    ///
    /// The ENTIRE navigate-and-snapshot flow is bounded by one
    /// `PAGE_TIMEOUT_SECS` timeout — matching `PAGE_TIMEOUT_SECS`'s contract
    /// as the wall-clock budget for a single `fetch_page`/`query` call,
    /// rather than letting each of the ~6 CDP round trips inside it spend up
    /// to `PAGE_TIMEOUT_SECS` on its own.
    async fn navigate_and_snapshot(&self, url: &str) -> Result<(String, String), EngineError> {
        tokio::time::timeout(
            Duration::from_secs(PAGE_TIMEOUT_SECS),
            self.navigate_and_snapshot_inner(url),
        )
        .await
        .unwrap_or(Err(EngineError::Timeout(PAGE_TIMEOUT_SECS)))
    }

    async fn navigate_and_snapshot_inner(
        &self,
        url: &str,
    ) -> Result<(String, String), EngineError> {
        let client = Arc::new(CdpClient::connect(&self.cdp_url).await.map_err(cdp_err)?);
        let mut guard = CdpCleanupGuard::new(client.clone());
        let html = self.drive(&client, url, &mut guard).await;
        // Deterministic cleanup on normal return; if this future is dropped on
        // timeout or cancellation, `CdpCleanupGuard::drop` disposes target + ctx.
        guard.cleanup().await;
        let (url, html) = html?;
        if html.len() > PAGE_BYTE_CAP {
            return Err(EngineError::TooLarge(PAGE_BYTE_CAP));
        }
        Ok((url, html))
    }

    /// Every page load runs in its OWN browser context, disposed afterwards:
    /// before this, `createTarget` never passed a `browserContextId`, so
    /// cookies a page (or a `login()`) set landed in the sidecar's shared
    /// default context — potentially visible to another workspace's/user's
    /// later fetches. Reads fall back to the connection's default context
    /// when the engine refuses `Target.createBrowserContext` (logged);
    /// `login()` never does (see [`Self::login_flow_inner`]).
    async fn drive(
        &self,
        client: &CdpClient,
        url: &str,
        guard: &mut CdpCleanupGuard,
    ) -> Result<(String, String), EngineError> {
        let ctx = match client.create_browser_context().await {
            Ok(id) => {
                guard.set_ctx(id.clone());
                Some(id)
            }
            Err(CdpError::Protocol(e)) => {
                tracing::warn!(
                    "browser: lightpanda refused Target.createBrowserContext ({e}); \
                     reading in the connection's default context"
                );
                None
            }
            Err(e) => return Err(cdp_err(e)),
        };
        self.drive_in(client, url, ctx.as_deref(), guard).await
    }

    async fn drive_in(
        &self,
        client: &CdpClient,
        url: &str,
        ctx: Option<&str>,
        guard: &mut CdpCleanupGuard,
    ) -> Result<(String, String), EngineError> {
        let (final_url, html, _) = self.drive_in_with_meta(client, url, ctx, guard).await?;
        Ok((final_url, html))
    }

    async fn drive_in_with_meta(
        &self,
        client: &CdpClient,
        url: &str,
        ctx: Option<&str>,
        guard: &mut CdpCleanupGuard,
    ) -> Result<(String, String, PageRenderMeta), EngineError> {
        let target_id = client
            .create_target_in("about:blank", ctx)
            .await
            .map_err(cdp_err)?;
        guard.set_target(target_id.clone());
        let session_id = client.attach_to_target(&target_id).await.map_err(cdp_err)?;
        client.enable_page(&session_id).await.map_err(cdp_err)?;
        // Best-effort network observation for pre-render baseline, HTTP status,
        // and failed subresource collection (OT-23.05, OT-23.11, OT-23.17).
        let _ = client.enable_network(&session_id).await;
        let (final_url, telemetry) = self
            .navigate_guarded_with_telemetry(client, &session_id, url)
            .await?;
        let html = client
            .evaluate_outer_html(&session_id)
            .await
            .map_err(cdp_err)?;
        let pre_render_markdown = match telemetry.doc_request_id.as_deref() {
            Some(req_id) => client
                .get_response_body(&session_id, req_id)
                .await
                .map(|raw_html| crate::extract::page_markdown(&raw_html, &final_url)),
            None => None,
        };
        let meta = telemetry.into_meta(&final_url, pre_render_markdown);
        Ok((final_url, html, meta))
    }

    /// Caller must netguard-check `url` first — see crate docs.
    ///
    /// Bounded by one `PAGE_TIMEOUT_SECS` timeout, same contract as
    /// [`Self::navigate_and_snapshot`]. `username`/`password` are only ever
    /// interpolated into the fill-and-submit JS expression run in the
    /// target page's own context — never logged, never returned in an
    /// `EngineError`.
    async fn login_flow(
        &self,
        url: &str,
        username: &str,
        password: &str,
    ) -> Result<bool, EngineError> {
        tokio::time::timeout(
            Duration::from_secs(PAGE_TIMEOUT_SECS),
            self.login_flow_inner(url, username, password),
        )
        .await
        .unwrap_or(Err(EngineError::Timeout(PAGE_TIMEOUT_SECS)))
    }

    async fn login_flow_inner(
        &self,
        url: &str,
        username: &str,
        password: &str,
    ) -> Result<bool, EngineError> {
        let client = Arc::new(CdpClient::connect(&self.cdp_url).await.map_err(cdp_err)?);
        let mut guard = CdpCleanupGuard::new(client.clone());
        // A credential is only ever typed into a throwaway, isolated context —
        // never the sidecar's shared default one (whose cookies another
        // workspace's fetch could later see). No isolation → no login.
        let ctx = match client.create_browser_context().await {
            Ok(id) => {
                guard.set_ctx(id.clone());
                id
            }
            Err(e) => {
                guard.cleanup().await;
                return Err(EngineError::Unavailable(format!(
                    "lightpanda cannot create an isolated browser context for sign-in: {e}"
                )));
            }
        };
        let result = self
            .drive_login(&client, url, username, password, &ctx, &mut guard)
            .await;
        guard.cleanup().await;
        result
    }

    async fn drive_login(
        &self,
        client: &CdpClient,
        url: &str,
        username: &str,
        password: &str,
        ctx: &str,
        guard: &mut CdpCleanupGuard,
    ) -> Result<bool, EngineError> {
        let target_id = client
            .create_target_in("about:blank", Some(ctx))
            .await
            .map_err(cdp_err)?;
        guard.set_target(target_id.clone());
        let session_id = client.attach_to_target(&target_id).await.map_err(cdp_err)?;
        client.enable_page(&session_id).await.map_err(cdp_err)?;
        self.navigate_guarded(client, &session_id, url).await?;

        // The credential belongs to the REQUESTED site: the fill script
        // refuses (before touching any field) when the page settled on
        // another site — an open redirect, a lapsed domain or a takeover must
        // not receive the password — or when the form would post it off-site
        // or downgrade it to plain http.
        let Some(expected) = LoginOrigin::of(url) else {
            return Err(EngineError::Nav("login url has no host".into()));
        };

        // `serde_json::to_string` on a `&str` produces a properly-escaped
        // JSON string literal, which is also a valid JS string literal — the
        // one safe way to splice an arbitrary username/password into a JS
        // expression string without risking injection into the surrounding
        // script (see `fill_and_submit_expr`'s doc comment).
        let outcome = client
            .evaluate(
                &session_id,
                &fill_and_submit_expr(username, password, &expected),
            )
            .await
            .map_err(login_fill_error)?;
        let refusal = match outcome.as_str() {
            Some("no-password-field") => Some("no password field found on login page"),
            Some("wrong-origin") => Some(
                "login page is served from a different site than the credential's domain; \
                 refusing to fill credentials",
            ),
            Some("wrong-form-action") => Some(
                "login form would submit to a different site (or over plain http); \
                 refusing to fill credentials",
            ),
            _ => None,
        };
        if let Some(message) = refusal {
            return Err(EngineError::Nav(message.into()));
        }

        // Best-effort settle: a classic form submit fires a real navigation
        // (Page.loadEventFired); a JS/SPA login (fetch/XHR, no navigation)
        // never will, so a timeout here is expected, not an error — it just
        // means "check the DOM as it stands now" instead of "reload happened".
        // The pump keeps answering intercepted requests (the submit POST and
        // whatever it loads); a refused document hop is a hard error.
        if let Err(e @ CdpError::Blocked(_)) = client
            .pump_until_load(&session_id, Duration::from_secs(5), self.guard)
            .await
        {
            return Err(cdp_err(e));
        }

        let still_present = client
            .evaluate(
                &session_id,
                "!!document.querySelector('input[type=\"password\"]')",
            )
            .await
            .map_err(cdp_err)?;
        Ok(!still_present.as_bool().unwrap_or(true))
    }
}

fn unsupported_interception() -> EngineError {
    EngineError::Unavailable(
        "lightpanda cannot intercept requests (CDP Fetch domain), so its redirects and \
         subresources can't be SSRF-checked"
            .into(),
    )
}

/// The site a stored browser credential may be typed into, derived from the
/// login URL the route built (`https://{domain}/`).
struct LoginOrigin {
    /// Lower-cased host, trailing dot stripped.
    host: String,
    /// The login URL was https — the page and the form must stay https.
    require_https: bool,
}

impl LoginOrigin {
    fn of(url: &str) -> Option<Self> {
        let parsed = reqwest::Url::parse(url).ok()?;
        let host = parsed
            .host_str()?
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        Some(Self {
            host,
            require_https: parsed.scheme() == "https",
        })
    }

    /// Rust mirror of the in-page `okSite` check in [`fill_and_submit_expr`]
    /// (kept in lockstep; unit-tested here since the JS can't be).
    #[cfg(test)]
    fn allows(&self, protocol: &str, host: &str) -> bool {
        let h = host.trim_end_matches('.').to_ascii_lowercase();
        if self.require_https && protocol != "https:" {
            return false;
        }
        h == self.host
            || (h.len() > self.host.len() + 1 && h.ends_with(&format!(".{}", self.host)))
            || self.host == format!("www.{h}")
    }
}

/// Builds the JS expression `drive_login` evaluates in the target page to
/// fill and submit a login form. `username`/`password` are embedded via
/// `serde_json::to_string` (JSON string-literal escaping, which is also
/// valid JS string-literal escaping for the characters that matter here —
/// quotes, backslashes, control characters) rather than any hand-rolled
/// escaping, so a credential containing `"`, `\`, or a newline can't break
/// out of the string literal into surrounding script.
///
/// Before touching any field it checks, in the page, that the document it
/// settled on belongs to `expected` (same host, a subdomain of it, or the bare
/// domain of a `www.` login host — the same rule as [`LoginOrigin::allows`])
/// and, for an https login, is still https; and that the enclosing form's
/// `action` satisfies the same rule. Returns `'wrong-origin'` /
/// `'wrong-form-action'` instead of filling when it doesn't.
fn fill_and_submit_expr(username: &str, password: &str, expected: &LoginOrigin) -> String {
    let user_js = serde_json::to_string(username).unwrap_or_else(|_| "\"\"".to_string());
    let pass_js = serde_json::to_string(password).unwrap_or_else(|_| "\"\"".to_string());
    let host_js = serde_json::to_string(&expected.host).unwrap_or_else(|_| "\"\"".to_string());
    let https_js = if expected.require_https {
        "true"
    } else {
        "false"
    };
    format!(
        "(function(){{\
           var EXP = {host_js};\
           var REQ_HTTPS = {https_js};\
           var okSite = function(proto, h) {{\
             h = String(h || '').toLowerCase();\
             if (h.charAt(h.length - 1) === '.') h = h.slice(0, -1);\
             if (REQ_HTTPS && proto !== 'https:') return false;\
             return h === EXP || \
                    (h.length > EXP.length + 1 && h.slice(-(EXP.length + 1)) === '.' + EXP) || \
                    ('www.' + h) === EXP;\
           }};\
           if (!okSite(location.protocol, location.hostname)) return 'wrong-origin';\
           var pwd = document.querySelector('input[type=\"password\"]');\
           if (!pwd) return 'no-password-field';\
           var owner = pwd.closest('form');\
           if (owner) {{\
             var act;\
             try {{ act = new URL(owner.getAttribute('action') || location.href, location.href); }}\
             catch (e) {{ return 'wrong-form-action'; }}\
             if (!okSite(act.protocol, act.hostname)) return 'wrong-form-action';\
           }}\
           var user = document.querySelector('input[type=\"email\"]') || \
                      document.querySelector('input[autocomplete=\"username\"]') || \
                      document.querySelector('input[type=\"text\"]');\
           if (user) {{\
             user.focus();\
             user.value = {user_js};\
             user.dispatchEvent(new Event('input', {{bubbles: true}}));\
             user.dispatchEvent(new Event('change', {{bubbles: true}}));\
           }}\
           pwd.focus();\
           pwd.value = {pass_js};\
           pwd.dispatchEvent(new Event('input', {{bubbles: true}}));\
           pwd.dispatchEvent(new Event('change', {{bubbles: true}}));\
           var form = pwd.closest('form');\
           if (form) {{\
             if (typeof form.requestSubmit === 'function') form.requestSubmit();\
             else form.submit();\
           }} else {{\
             var btn = document.querySelector('button[type=\"submit\"]') || \
                       document.querySelector('input[type=\"submit\"]');\
             if (btn) btn.click();\
           }}\
           return 'submitted';\
         }})()"
    )
}

#[async_trait::async_trait]
impl BrowserEngine for LightpandaEngine {
    /// Caller must netguard-check `url` first — see crate docs.
    async fn fetch_page(&self, url: &str) -> Result<Page, EngineError> {
        let (url, html) = self.navigate_and_snapshot(url).await?;
        crate::build_page(&url, html, false, self.name()).await
    }

    /// Identity-scoped fetch: enforces an isolated CDP browser context and
    /// refuses to fall back to the shared default context (OT-23.02).
    async fn fetch_page_scoped(
        &self,
        scope: &BrowserIdentityScope,
        url: &str,
    ) -> Result<Page, EngineError> {
        LightpandaEngine::fetch_page_scoped(self, scope, url).await
    }

    /// Identity-scoped fetch with same-navigation render telemetry
    /// (OT-23.02, OT-23.05, OT-23.11, OT-23.17).
    async fn fetch_page_scoped_with_meta(
        &self,
        scope: &BrowserIdentityScope,
        url: &str,
    ) -> Result<(Page, PageRenderMeta), EngineError> {
        LightpandaEngine::fetch_page_scoped_with_meta(self, scope, url).await
    }

    /// Caller must netguard-check `url` first — see crate docs.
    async fn query(&self, url: &str, selector: &str) -> Result<Vec<MatchedNode>, EngineError> {
        let (_, html) = self.navigate_and_snapshot(url).await?;
        crate::select_capped_blocking(html, selector).await
    }

    /// Caller must netguard-check `url` first — see crate docs.
    async fn login(&self, url: &str, username: &str, password: &str) -> Result<bool, EngineError> {
        self.login_flow(url, username, password).await
    }

    fn name(&self) -> &'static str {
        "lightpanda"
    }

    fn is_usable(&self) -> bool {
        self.interception_ok()
    }
}

#[cfg(test)]
mod pending_guard_tests {
    use super::*;

    /// S5-21: a call future dropped mid-wait leaves no `pending` entry.
    #[tokio::test]
    async fn a_dropped_call_leaves_no_pending_entry() {
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let p = pending.clone();
        let call = async move {
            let (tx, rx) = oneshot::channel::<Value>();
            p.lock().await.insert(7, tx);
            let _entry = PendingGuard {
                pending: p.clone(),
                id: 7,
            };
            let _ = rx.await; // never answered
        };
        let _ = tokio::time::timeout(Duration::from_millis(50), call).await;
        assert!(pending.lock().await.is_empty(), "entry removed on drop");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_fill_errors_never_carry_page_exception_details() {
        let details = CdpError::Protocol(
            "Runtime.evaluate threw: {\"exception\":{\"description\":\"hunter2-sentinel\"}}".into(),
        );
        let err = login_fill_error(details).to_string();
        assert!(!err.contains("hunter2-sentinel"), "{err}");
        assert!(err.contains("login page"), "{err}");
        // Transport failures keep their (credential-free) classification.
        assert!(matches!(
            login_fill_error(CdpError::Closed),
            EngineError::Unavailable(_)
        ));
    }

    #[test]
    fn login_origin_binds_to_the_credential_site() {
        let o = LoginOrigin::of("https://Example.com./").unwrap();
        assert_eq!(o.host, "example.com");
        assert!(o.allows("https:", "example.com"));
        assert!(o.allows("https:", "login.example.com"));
        assert!(o.allows("https:", "EXAMPLE.COM."));
        // Off-site redirects (open redirect, lapsed domain, look-alikes).
        assert!(!o.allows("https:", "evil.com"));
        assert!(!o.allows("https:", "example.com.evil.com"));
        assert!(!o.allows("https:", "notexample.com"));
        // Downgrade to plain http.
        assert!(!o.allows("http:", "example.com"));
        // A www. login host may settle on its bare domain, not vice versa.
        let w = LoginOrigin::of("https://www.example.com/").unwrap();
        assert!(w.allows("https:", "example.com"));
        assert!(!o.allows("https:", "com"));
        // An http login (fixtures only) doesn't demand https.
        let h = LoginOrigin::of("http://127.0.0.1:8080/login").unwrap();
        assert!(h.allows("http:", "127.0.0.1"));
        assert!(!h.allows("http:", "127.0.0.2"));
    }

    #[test]
    fn fill_script_embeds_the_expected_site_before_any_field() {
        let o = LoginOrigin::of("https://example.com/").unwrap();
        let js = fill_and_submit_expr("u", "p\"w", &o);
        let origin_check = js.find("'wrong-origin'").unwrap();
        let fill = js.find("pwd.value").unwrap();
        assert!(origin_check < fill, "origin must be checked before filling");
        assert!(js.contains("var EXP = \"example.com\""));
        assert!(js.contains("var REQ_HTTPS = true"));
        assert!(js.contains("'wrong-form-action'"));
        // Credentials stay JSON-escaped.
        assert!(js.contains("\"p\\\"w\""));
    }

    #[tokio::test]
    async fn request_vetting_blocks_internal_targets() {
        assert!(!request_allowed("http://127.0.0.1:7700/api/v1/sessions").await);
        assert!(!request_allowed("http://169.254.169.254/latest/meta-data/").await);
        assert!(!request_allowed("http://[::1]/").await);
        assert!(!request_allowed("file:///etc/passwd").await);
        assert!(!request_allowed("not a url").await);
        assert!(request_allowed("data:text/plain,hi").await);
        assert!(request_allowed("about:blank").await);
        assert!(request_allowed("https://8.8.8.8/").await);
    }

    #[test]
    fn engine_usability_latches_only_for_guarded_engines() {
        let guarded = LightpandaEngine::new("ws://127.0.0.1:1".into());
        assert!(guarded.is_usable());
        guarded
            .interception_unsupported
            .store(true, Ordering::Relaxed);
        assert!(!guarded.is_usable());
        let fixture = LightpandaEngine::new_unguarded("ws://127.0.0.1:1".into());
        fixture
            .interception_unsupported
            .store(true, Ordering::Relaxed);
        assert!(fixture.is_usable());
    }

    /// A scripted lightpanda stand-in on a loopback WebSocket: answers the
    /// handful of CDP calls the engine makes and records every method (and
    /// the `createTarget` params), so the per-call context isolation is
    /// asserted without a real sidecar.
    async fn fake_lightpanda(
        support_contexts: bool,
    ) -> (String, Arc<std::sync::Mutex<Vec<(String, Value)>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let log: Arc<std::sync::Mutex<Vec<(String, Value)>>> = Arc::default();
        let log2 = log.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let log = log2.clone();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    while let Some(Ok(Message::Text(t))) = ws.next().await {
                        let v: Value = serde_json::from_str(&t).unwrap();
                        let method = v["method"].as_str().unwrap_or("").to_string();
                        log.lock()
                            .unwrap()
                            .push((method.clone(), v["params"].clone()));
                        let id = v["id"].clone();
                        let reply = match method.as_str() {
                            "Target.createBrowserContext" if !support_contexts => json!({
                                "id": id, "error": {"code": -32601, "message": "unsupported"}
                            }),
                            "Target.createBrowserContext" => {
                                json!({"id": id, "result": {"browserContextId": "CTX1"}})
                            }
                            "Target.createTarget" => {
                                json!({"id": id, "result": {"targetId": "T1"}})
                            }
                            "Target.attachToTarget" => {
                                json!({"id": id, "result": {"sessionId": "S1"}})
                            }
                            "Runtime.evaluate" => {
                                let expr = v["params"]["expression"].as_str().unwrap_or("");
                                let value = if expr == "location.href" {
                                    json!("https://8.8.8.8/")
                                } else {
                                    json!(
                                        "<html><head><title>ok</title></head><body>hi</body></html>"
                                    )
                                };
                                json!({"id": id, "result": {"result": {"value": value}}})
                            }
                            _ => json!({"id": id, "result": {}}),
                        };
                        ws.send(Message::Text(reply.to_string().into()))
                            .await
                            .unwrap();
                        if method == "Page.navigate" {
                            let ev = json!({"method": "Page.loadEventFired", "sessionId": "S1", "params": {}});
                            ws.send(Message::Text(ev.to_string().into())).await.unwrap();
                        }
                    }
                });
            }
        });
        (format!("ws://127.0.0.1:{port}"), log)
    }

    #[tokio::test]
    async fn every_fetch_runs_in_its_own_disposed_browser_context() {
        let (url, log) = fake_lightpanda(true).await;
        let engine = LightpandaEngine::new(url);
        let page = engine.fetch_page("https://8.8.8.8/").await.unwrap();
        assert_eq!(page.title, "ok");
        let log = log.lock().unwrap().clone();
        let pos = |m: &str| log.iter().position(|(x, _)| x == m);
        let created = pos("Target.createBrowserContext").expect("context created");
        let target = pos("Target.createTarget").expect("target created");
        assert!(created < target);
        assert_eq!(log[target].1["browserContextId"], "CTX1");
        let disposed = log
            .iter()
            .find(|(m, _)| m == "Target.disposeBrowserContext")
            .expect("context disposed");
        assert_eq!(disposed.1["browserContextId"], "CTX1");
    }

    #[tokio::test]
    async fn reads_fall_back_but_login_refuses_without_context_isolation() {
        let (url, log) = fake_lightpanda(false).await;
        let engine = LightpandaEngine::new(url.clone());
        // A read still works in the connection's default context.
        assert!(engine.fetch_page("https://8.8.8.8/").await.is_ok());
        let target = log
            .lock()
            .unwrap()
            .iter()
            .find(|(m, _)| m == "Target.createTarget")
            .cloned()
            .unwrap();
        assert!(target.1.get("browserContextId").is_none());
        // A credential is never typed into a shared context.
        let engine = LightpandaEngine::new(url);
        let err = engine
            .login("https://8.8.8.8/", "user", "secret")
            .await
            .unwrap_err();
        assert!(matches!(err, EngineError::Unavailable(_)));
        assert!(!err.to_string().contains("secret"));
    }

    #[tokio::test]
    async fn cancel_mid_navigation_disposes_target_and_context_via_drop_guard() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let log: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let log2 = log.clone();
        let nav_seen = Arc::new(tokio::sync::Notify::new());
        let nav_seen2 = nav_seen.clone();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(Message::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(&t).unwrap();
                let method = v["method"].as_str().unwrap_or("").to_string();
                log2.lock().unwrap().push(method.clone());
                let id = v["id"].clone();
                if method == "Page.navigate" {
                    nav_seen2.notify_one();
                    // Stall forever without replying so the caller cancels mid-await.
                    continue;
                }
                let reply = match method.as_str() {
                    "Target.createBrowserContext" => {
                        json!({"id": id, "result": {"browserContextId": "CTX_CANCEL"}})
                    }
                    "Target.createTarget" => json!({"id": id, "result": {"targetId": "T_CANCEL"}}),
                    "Target.attachToTarget" => {
                        json!({"id": id, "result": {"sessionId": "S_CANCEL"}})
                    }
                    _ => json!({"id": id, "result": {}}),
                };
                if ws
                    .send(Message::Text(reply.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        let engine = LightpandaEngine::new(format!("ws://127.0.0.1:{port}"));
        {
            let fut = engine.navigate_and_snapshot_inner("https://8.8.8.8/");
            tokio::pin!(fut);
            tokio::select! {
                _ = &mut fut => panic!("navigate should stall"),
                _ = nav_seen.notified() => {}
            }
            // Leaving this block drops `fut` and triggers `CdpCleanupGuard::drop`.
        }
        for _ in 0..40 {
            let methods = log.lock().unwrap().clone();
            if methods.iter().any(|m| m == "Target.closeTarget")
                && methods.iter().any(|m| m == "Target.disposeBrowserContext")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let methods = log.lock().unwrap().clone();
        panic!("expected drop guard to close target and dispose context, got {methods:?}");
    }

    #[tokio::test]
    async fn evaluate_outer_html_rejects_oversized_sentinel_before_ws_transfer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(Message::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(&t).unwrap();
                let method = v["method"].as_str().unwrap_or("");
                let id = v["id"].clone();
                let reply = match method {
                    "Target.createBrowserContext" => {
                        json!({"id": id, "result": {"browserContextId": "CTX1"}})
                    }
                    "Target.createTarget" => json!({"id": id, "result": {"targetId": "T1"}}),
                    "Target.attachToTarget" => json!({"id": id, "result": {"sessionId": "S1"}}),
                    "Runtime.evaluate" => {
                        let expr = v["params"]["expression"].as_str().unwrap_or("");
                        let value = if expr == "location.href" {
                            json!("https://8.8.8.8/")
                        } else {
                            json!({"__otto_too_large": true})
                        };
                        json!({"id": id, "result": {"result": {"value": value}}})
                    }
                    _ => json!({"id": id, "result": {}}),
                };
                if ws
                    .send(Message::Text(reply.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
                if method == "Page.navigate" {
                    let ev =
                        json!({"method": "Page.loadEventFired", "sessionId": "S1", "params": {}});
                    let _ = ws.send(Message::Text(ev.to_string().into())).await;
                }
            }
        });

        let engine = LightpandaEngine::new(format!("ws://127.0.0.1:{port}"));
        let err = engine.fetch_page("https://8.8.8.8/").await.unwrap_err();
        assert!(
            matches!(err, EngineError::TooLarge(PAGE_BYTE_CAP)),
            "{err:?}"
        );
    }

    #[test]
    fn identity_scope_keys_partition_workspaces_and_users() {
        let a1 = BrowserIdentityScope::new("ws-1", "alice");
        let b1 = BrowserIdentityScope::new("ws-1", "bob");
        let a2 = BrowserIdentityScope::new("ws-2", "alice");
        assert_ne!(a1.scope_key(), b1.scope_key());
        assert_ne!(a1.scope_key(), a2.scope_key());
        assert_ne!(b1.scope_key(), a2.scope_key());
        assert!(a1.matches("ws-1", "alice"));
        assert!(!a1.matches("ws-1", "bob"));
        assert!(!a1.matches("ws-2", "alice"));
    }

    #[tokio::test]
    async fn scoped_fetch_requires_isolated_context_and_disposes_per_identity() {
        // Without context isolation, scoped fetch fails closed (never falls back to shared default).
        let (url_no_ctx, _log) = fake_lightpanda(false).await;
        let engine_no_ctx = LightpandaEngine::new(url_no_ctx);
        let scope_a = BrowserIdentityScope::new("ws-1", "alice");
        let err = engine_no_ctx
            .fetch_page_scoped(&scope_a, "https://8.8.8.8/")
            .await
            .unwrap_err();
        assert!(matches!(err, EngineError::Unavailable(_)), "{err:?}");

        // With context isolation, two identities each create and dispose their own browser context.
        let (url_ctx, log) = fake_lightpanda(true).await;
        let engine = LightpandaEngine::new(url_ctx);
        let scope_b = BrowserIdentityScope::new("ws-2", "bob");
        assert!(engine
            .fetch_page_scoped(&scope_a, "https://8.8.8.8/")
            .await
            .is_ok());
        assert!(engine
            .fetch_page_scoped(&scope_b, "https://8.8.8.8/")
            .await
            .is_ok());
        let events = log.lock().unwrap().clone();
        let created = events
            .iter()
            .filter(|(m, _)| m == "Target.createBrowserContext")
            .count();
        let disposed = events
            .iter()
            .filter(|(m, _)| m == "Target.disposeBrowserContext")
            .count();
        assert_eq!(created, 2);
        assert_eq!(disposed, 2);
    }

    #[tokio::test]
    async fn service_identity_reads_queries_and_refresh_degrade_to_stateless_when_cdp_refuses_isolation(
    ) {
        let (url_no_ctx, log) = fake_lightpanda(false).await;
        let engine = LightpandaEngine::new(url_no_ctx);
        let fallback = crate::FallbackEngine::from_static(
            "<html><head><title>Stateless</title></head><body><p id=\"sla\">99.95%</p></body></html>",
        );
        let svc = crate::BrowserService::with_engines(Arc::new(engine), fallback);

        let (pa, _prova) = svc
            .page_for_identity("ws-1", "alice", "https://8.8.8.8/app", false)
            .await
            .unwrap();
        assert_eq!(pa.engine, "fallback");
        assert!(pa.degraded);

        let (pb, _provb) = svc
            .page_for_identity("ws-1", "bob", "https://8.8.8.8/app", false)
            .await
            .unwrap();
        assert_eq!(pb.engine, "fallback");

        // Explicit one-off refresh (`preserve_cache: true`) also uses isolated path.
        let (pref, _provr, from_cache) = svc
            .page_for_identity_detailed("ws-1", "alice", "https://8.8.8.8/app", true, true)
            .await
            .unwrap();
        assert!(!from_cache);
        assert_eq!(pref.engine, "fallback");

        // Selector query for identity also routes through isolated path.
        let matches = svc
            .query_for_identity("ws-1", "bob", "https://8.8.8.8/app", "#sla", true)
            .await
            .unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].text, "99.95%");

        // Crucial OT-23.02 invariant: Target.createTarget was NEVER called on the
        // default browser context for any of alice's or bob's reads/queries/refreshes.
        let events = log.lock().unwrap().clone();
        assert!(
            events
                .iter()
                .any(|(m, _)| m == "Target.createBrowserContext"),
            "must attempt isolated browser context first"
        );
        assert!(
            !events.iter().any(|(m, _)| m == "Target.createTarget"),
            "must never open a target in the shared default context when isolation is refused: {events:?}"
        );
    }

    #[tokio::test]
    async fn scoped_cdp_fetch_captures_prerender_baseline_failed_resources_and_isolates_second_page(
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let mut current_url = String::new();
                    while let Some(Ok(Message::Text(t))) = ws.next().await {
                        let v: Value = serde_json::from_str(&t).unwrap();
                        let method = v["method"].as_str().unwrap_or("").to_string();
                        let id = v["id"].clone();
                        let reply = match method.as_str() {
                            "Target.createBrowserContext" => {
                                json!({"id": id, "result": {"browserContextId": "CTX_NET"}})
                            }
                            "Target.createTarget" => {
                                json!({"id": id, "result": {"targetId": "T_NET"}})
                            }
                            "Target.attachToTarget" => {
                                json!({"id": id, "result": {"sessionId": "S_NET"}})
                            }
                            "Page.navigate" => {
                                current_url = v["params"]["url"].as_str().unwrap_or("").to_string();
                                json!({"id": id, "result": {}})
                            }
                            "Runtime.evaluate" => {
                                let expr = v["params"]["expression"].as_str().unwrap_or("");
                                let value = if expr == "location.href" {
                                    json!(current_url)
                                } else if current_url.ends_with("/alpha") {
                                    json!("<html><head><title>Alpha</title></head><body><div id=\"sla\">SLA: 99.95%</div></body></html>")
                                } else {
                                    json!("<html><head><title>Beta</title></head><body><p>Clean Beta</p></body></html>")
                                };
                                json!({"id": id, "result": {"result": {"value": value}}})
                            }
                            "Network.getResponseBody" => {
                                let body = if current_url.ends_with("/alpha") {
                                    "<html><head><title>Alpha</title></head><body><div id=\"sla\">Loading SLA placeholder...</div></body></html>"
                                } else {
                                    "<html><head><title>Beta</title></head><body><p>Clean Beta</p></body></html>"
                                };
                                json!({"id": id, "result": {"body": body, "base64Encoded": false}})
                            }
                            _ => json!({"id": id, "result": {}}),
                        };
                        ws.send(Message::Text(reply.to_string().into()))
                            .await
                            .unwrap();
                        if method == "Page.navigate" {
                            // Emit document responseReceived + failures on /alpha only.
                            let doc_resp = json!({
                                "method": "Network.responseReceived",
                                "sessionId": "S_NET",
                                "params": {
                                    "requestId": "req-doc",
                                    "type": "Document",
                                    "response": {"url": current_url, "status": 200, "statusText": "OK"}
                                }
                            });
                            ws.send(Message::Text(doc_resp.to_string().into()))
                                .await
                                .unwrap();
                            if current_url.ends_with("/alpha") {
                                let img_404 = json!({
                                    "method": "Network.responseReceived",
                                    "sessionId": "S_NET",
                                    "params": {
                                        "requestId": "req-img",
                                        "type": "Image",
                                        "response": {
                                            "url": "https://8.8.8.8/missing.png",
                                            "status": 404,
                                            "statusText": "Not Found"
                                        }
                                    }
                                });
                                let xhr_req = json!({
                                    "method": "Network.requestWillBeSent",
                                    "sessionId": "S_NET",
                                    "params": {
                                        "requestId": "req-api",
                                        "type": "Fetch",
                                        "request": {"url": "https://8.8.8.8/api/metrics"}
                                    }
                                });
                                let xhr_fail = json!({
                                    "method": "Network.loadingFailed",
                                    "sessionId": "S_NET",
                                    "params": {
                                        "requestId": "req-api",
                                        "type": "Fetch",
                                        "errorText": "net::ERR_CONNECTION_REFUSED"
                                    }
                                });
                                ws.send(Message::Text(img_404.to_string().into()))
                                    .await
                                    .unwrap();
                                ws.send(Message::Text(xhr_req.to_string().into()))
                                    .await
                                    .unwrap();
                                ws.send(Message::Text(xhr_fail.to_string().into()))
                                    .await
                                    .unwrap();
                            }
                            let load_ev = json!({"method": "Page.loadEventFired", "sessionId": "S_NET", "params": {}});
                            ws.send(Message::Text(load_ev.to_string().into()))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
        });

        let engine = LightpandaEngine::new(format!("ws://127.0.0.1:{port}"));
        let svc = crate::BrowserService::with_engines(
            Arc::new(engine),
            crate::FallbackEngine::from_static(""),
        );

        let (page_a, _pa, _cached_a, meta_a) = svc
            .page_for_identity_with_meta("ws-1", "alice", "https://8.8.8.8/alpha", false, false)
            .await
            .unwrap();
        assert_eq!(meta_a.http_status, Some(200));
        let diag_a = crate::build_page_diagnostics(
            "https://8.8.8.8/alpha",
            &page_a.url,
            &page_a.html,
            &page_a.markdown,
            page_a.degraded,
            meta_a.pre_render_markdown.as_deref(),
            &meta_a.failed_resources,
        );
        assert!(diag_a.js_render_diff.baseline_available);
        assert!(diag_a.js_render_diff.changed);
        assert!(diag_a
            .js_render_diff
            .sample_additions
            .iter()
            .any(|l| l.contains("99.95%")));
        assert!(diag_a
            .js_render_diff
            .sample_removals
            .iter()
            .any(|l| l.contains("Loading SLA placeholder")));
        assert!(diag_a.partial_load.partial);
        assert_eq!(diag_a.partial_load.failed_count, 2);
        assert!(diag_a
            .partial_load
            .resources
            .iter()
            .all(|r| r.source_url == "https://8.8.8.8/alpha"));

        // Second page must not inherit Alpha's failures.
        let (page_b, _pb, _cached_b, meta_b) = svc
            .page_for_identity_with_meta("ws-1", "alice", "https://8.8.8.8/beta", false, false)
            .await
            .unwrap();
        let diag_b = crate::build_page_diagnostics(
            "https://8.8.8.8/beta",
            &page_b.url,
            &page_b.html,
            &page_b.markdown,
            page_b.degraded,
            meta_b.pre_render_markdown.as_deref(),
            &meta_b.failed_resources,
        );
        assert!(!diag_b.partial_load.partial);
        assert_eq!(diag_b.partial_load.failed_count, 0);
        assert!(!diag_b.js_render_diff.changed);
        assert!(diag_b.js_render_diff.baseline_available);
    }

    #[tokio::test]
    async fn ot23_05_child_iframe_document_finishing_last_does_not_overwrite_main_baseline_or_status(
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    while let Some(Ok(Message::Text(raw))) = ws.next().await {
                        let req: Value = serde_json::from_str(&raw).unwrap();
                        let id = req["id"].as_u64().unwrap();
                        let method = req["method"].as_str().unwrap();
                        let result = match method {
                            "Target.createBrowserContext" => json!({"browserContextId": "C_IFR"}),
                            "Target.createTarget" => json!({"targetId": "T_IFR"}),
                            "Target.attachToTarget" => json!({"sessionId": "S_IFR"}),
                            "Page.navigate" => json!({
                                "frameId": "frame-main",
                                "loaderId": "loader-main"
                            }),
                            "Network.getResponseBody" => {
                                let req_id = req["params"]["requestId"].as_str().unwrap_or("");
                                if req_id == "req-main-doc" {
                                    json!({
                                        "body": "<html><body><main><h1>Static Article</h1><p>Parent body text stays unchanged.</p></main></body></html>",
                                        "base64Encoded": false
                                    })
                                } else {
                                    json!({
                                        "body": "<html><body><div>Completely different child iframe ad</div></body></html>",
                                        "base64Encoded": false
                                    })
                                }
                            }
                            "Runtime.evaluate" => {
                                let expr = req["params"]["expression"].as_str().unwrap_or("");
                                if expr == "location.href" {
                                    json!({"result": {"value": "https://8.8.8.8/static-with-iframe"}})
                                } else {
                                    json!({"result": {"value": "<html><body><main><h1>Static Article</h1><p>Parent body text stays unchanged.</p></main></body></html>"}})
                                }
                            }
                            _ => json!({}),
                        };
                        let reply = json!({"id": id, "result": result});
                        ws.send(Message::Text(reply.to_string().into()))
                            .await
                            .unwrap();
                        if method == "Page.navigate" {
                            // Main document responds first (200 OK).
                            let main_resp = json!({
                                "method": "Network.responseReceived",
                                "sessionId": "S_IFR",
                                "params": {
                                    "requestId": "req-main-doc",
                                    "frameId": "frame-main",
                                    "loaderId": "loader-main",
                                    "type": "Document",
                                    "response": {
                                        "url": "https://8.8.8.8/static-with-iframe",
                                        "status": 200
                                    }
                                }
                            });
                            // Child iframe document responds AFTER parent with different frame/loader and 401!
                            let child_resp = json!({
                                "method": "Network.responseReceived",
                                "sessionId": "S_IFR",
                                "params": {
                                    "requestId": "req-child-iframe",
                                    "frameId": "frame-child-1",
                                    "loaderId": "loader-child-1",
                                    "type": "Document",
                                    "response": {
                                        "url": "https://8.8.8.8/embed/widget",
                                        "status": 401,
                                        "statusText": "Unauthorized"
                                    }
                                }
                            });
                            let load_ev = json!({"method": "Page.loadEventFired", "sessionId": "S_IFR", "params": {}});
                            ws.send(Message::Text(main_resp.to_string().into()))
                                .await
                                .unwrap();
                            ws.send(Message::Text(child_resp.to_string().into()))
                                .await
                                .unwrap();
                            ws.send(Message::Text(load_ev.to_string().into()))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
        });

        let engine = LightpandaEngine::new(format!("ws://127.0.0.1:{port}"));
        let svc = crate::BrowserService::with_engines(
            Arc::new(engine),
            crate::FallbackEngine::from_static(""),
        );
        let (page, _prov, _cached, meta) = svc
            .page_for_identity_with_meta(
                "ws-1",
                "alice",
                "https://8.8.8.8/static-with-iframe",
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(
            meta.http_status,
            Some(200),
            "child iframe 401 must not overwrite main document 200 status"
        );
        let diag = crate::build_page_diagnostics(
            "https://8.8.8.8/static-with-iframe",
            &page.url,
            &page.html,
            &page.markdown,
            page.degraded,
            meta.pre_render_markdown.as_deref(),
            &meta.failed_resources,
        );
        assert!(diag.js_render_diff.baseline_available);
        assert!(
            !diag.js_render_diff.changed,
            "static parent document must not be misattributed to JS when child iframe finishes last"
        );
    }
}
